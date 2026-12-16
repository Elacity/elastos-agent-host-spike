use super::super::{
    chain_provider_bridge_config_without_protected_network, chain_provider_protected_startup_config,
};
use super::proxy;
use super::ManagedStartup;
use anyhow::{ensure, Context, Result};
use elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1;
use elastos_runtime::provider::{
    bridge::ProviderResponse, CapsuleProvider, ProviderBridge, ProviderRegistry,
};
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable};
use elastos_server::binaries::AdmittedProvider;
use elastos_server::managed::ChainOpen;
use elastos_server::protected_content_config::ensure_default_chain_provider_config;
use elastos_server::protected_content_runtime::{
    derive_protected_content_runtime_issuer, provisioned_chain_issuer,
};
use std::{sync::Arc, time::Duration};

struct ChainConfig {
    binary: CheckedExecutable,
    generic: BridgeProviderConfig,
    protected: Option<BridgeProviderConfig>,
}

impl ManagedStartup {
    fn local_chain_issuer(&self) -> Result<RuntimeOperationIssuerKeyV1> {
        let key = elastos_identity::load_existing_device_key(&self.root)?;
        let issuer = derive_protected_content_runtime_issuer(&key)?;
        ensure!(
            issuer.as_bytes() == elastos_identity::decode_did_key(&self.did)?.as_bytes(),
            "installed identity changed"
        );
        Ok(issuer)
    }

    fn chain_config(&self) -> Result<Option<ChainConfig>> {
        let path = self.root.join("bin/chain-provider");
        if !path.try_exists()? {
            return Ok(None);
        }
        let Some(helper) = AdmittedProvider::admit_path(&self.root, "chain-provider", &path)?
        else {
            return Ok(None);
        };
        let binary = helper
            .checked_executable(&self.root)
            .map_err(anyhow::Error::msg)?;
        let custody = provisioned_chain_issuer(&self.root);
        // Falsifier: restore the legacy fallback inside Runtime selection.
        #[cfg(test)]
        let custody = if std::env::var_os("ELASTOS_TEST_RESTORE_CHAIN_FALLBACK").is_some() {
            Ok(custody.unwrap_or(None))
        } else {
            custody
        };
        let issuer = match custody.context("Chain custody issuer is unavailable")? {
            Some(owner) => owner,
            None => self.local_chain_issuer()?,
        };
        if ensure_default_chain_provider_config(&self.root).is_err() {
            tracing::warn!("Default protected-content Chain configuration could not be installed");
        }
        Ok(Some(ChainConfig {
            binary,
            protected: chain_provider_protected_startup_config(&self.root, &issuer),
            generic: chain_provider_bridge_config_without_protected_network(&issuer),
        }))
    }

    pub(in crate::server_infra) async fn serve_chain(
        self,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        let mut stream = self.endpoint.chain_stream()?;
        let hello =
            tokio::time::timeout(Duration::from_secs(10), proxy::line(&mut stream)).await??;
        let ChainOpen::Chain { home } = serde_json::from_slice(&hello)?;
        ensure!(home == self.endpoint.peer, "wrong Chain peer");
        let Some(config) = self.chain_config()? else {
            return proxy::send(stream.get_mut(), (self.runtime, false)).await;
        };
        #[cfg(test)]
        if std::env::var_os("ELASTOS_TEST_RESTORE_HOME_CHAIN").is_some() {
            return proxy::send(stream.get_mut(), ()).await;
        }
        let bridge = super::super::spawn_allow_listed_provider(
            "chain-provider",
            &config.binary,
            &self.root,
            config.generic,
        )
        .await?;
        self.publish_chain(registry, stream, bridge, config.protected)
            .await
    }

    async fn publish_chain(
        self,
        registry: &ProviderRegistry,
        mut stream: tokio::io::BufReader<tokio::net::UnixStream>,
        bridge: Arc<ProviderBridge>,
        protected: Option<BridgeProviderConfig>,
    ) -> Result<()> {
        let home = self.endpoint.peer;
        let register = async {
            if let Some(config) = protected {
                let response = super::super::apply_following_chain_init(&bridge, config).await?;
                if matches!(response, ProviderResponse::Error { .. }) {
                    tracing::warn!("Chain rejected protected Init. Generic calls remain active.");
                }
            }
            let provider = Arc::new(CapsuleProvider::with_scheme(bridge.clone(), "chain"));
            registry.register_sub_provider("chain", provider).await?;
            anyhow::Ok(())
        }
        .await;
        if let Err(error) = register {
            let _ = bridge.shutdown().await;
            return Err(error);
        }
        let result = tokio::select! {
            result = proxy::relay_chain(&mut stream, home, self.runtime, registry) => result,
            Some(()) = bridge.chain_stopped() => Err(anyhow::anyhow!("Chain helper exited")),
        };
        // A failed protocol shutdown still reaps the child. Settle the
        // registry entry with the bridge's idempotent shutdown in that case.
        let stopped = bridge.shutdown().await;
        registry.unregister_sub_provider("chain").await?;
        stopped?;
        result
    }

    #[cfg(all(test, feature = "product-bundle"))]
    pub(in crate::server_infra) const CHAIN_PROBE: Option<fn(Self) -> Result<()>> =
        Some(Self::serve_chain_config);

    #[cfg(all(test, feature = "product-bundle"))]
    fn serve_chain_config(self) -> Result<()> {
        self.verify_request()?;
        let config = self.chain_config()?.context("missing Chain fixture")?;
        assert_eq!(config.binary.path(), self.root.join("bin/chain-provider"));
        let protected = config.protected.expect("fixture has a protected network");
        assert!(config
            .generic
            .extra
            .get("protected_content_network")
            .is_none());
        assert_eq!(
            config.generic.extra["protected_content_runtime_issuer"],
            protected.extra["protected_content_runtime_issuer"]
        );
        self.reply()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{admit, chain_fixture::install};
    use elastos_server::protected_content_runtime::inactive_custody_state_root;
    use std::fs;
    use std::os::unix::{fs::symlink, net::UnixStream};

    #[cfg(all(test, not(feature = "product-bundle")))]
    #[test]
    fn only_absent_custody_permits_local_issuer_without_product_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let did = install(root);
        let (runtime, _home) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, runtime).unwrap();
        let config = startup.chain_config().unwrap().unwrap();
        let local = elastos_identity::decode_did_key(&did).unwrap();
        let expected = format!("0x{}", hex::encode(local.as_bytes()));
        assert_eq!(config.binary.path(), root.join("bin/chain-provider"));
        assert_eq!(
            config.generic.extra["protected_content_runtime_issuer"],
            expected
        );
        assert_eq!(
            config.protected.unwrap().extra["protected_content_runtime_issuer"],
            expected
        );

        fs::create_dir(inactive_custody_state_root(root)).unwrap();
        let Err(error) = startup.chain_config() else {
            panic!("present custody requires product-bundle");
        };
        assert_eq!(
            error.root_cause().to_string(),
            "runtime_issuer_unavailable: provisioned custody state requires product-bundle"
        );
    }

    #[test]
    fn custody_inspection_failure_is_not_absence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let did = install(root);
        let (runtime, _home) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, runtime).unwrap();
        let custody = inactive_custody_state_root(root);
        let parent = custody.parent().unwrap();
        fs::rename(parent, root.join("original")).unwrap();
        symlink("missing", parent).unwrap();
        assert!(startup.chain_config().is_err());
        assert!(!root.join("protected-content/chain-provider.json").exists());

        let looping = root.join("loop");
        symlink("loop", &looping).unwrap();
        assert_ne!(
            fs::symlink_metadata(looping.join("protected-content"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(provisioned_chain_issuer(&looping).is_err());
    }

    #[test]
    fn absent_custody_requires_the_same_existing_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let did = install(root);
        let (runtime, _home) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, runtime).unwrap();
        let key = root.join("identity/device.key");
        fs::rename(&key, root.join("original")).unwrap();
        assert!(startup.chain_config().is_err());
        assert!(!key.exists());
        let (_, replacement) = elastos_identity::load_or_create_did(root).unwrap();
        assert_ne!(replacement, did);
        assert!(startup.chain_config().is_err());
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;
    use crate::server_infra::{
        managed::Endpoint,
        managed_tests::{admit, HOME, LIMIT, RUNTIME},
    };
    use elastos_server::managed::Peer;
    use serde_json::{json, Value};
    use std::os::unix::net::UnixStream;
    use tokio::io::{self, AsyncWriteExt, BufReader};
    use tokio::time::timeout;

    #[tokio::test]
    async fn chain_open_checks_peer_before_selecting_an_optional_helper() {
        let root = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
        let registry = ProviderRegistry::new();
        for home in [
            RUNTIME,
            Peer {
                generation: std::num::NonZeroU64::new(2).unwrap(),
                ..HOME
            },
            Peer {
                install: std::num::NonZeroU64::new(2).unwrap(),
                ..HOME
            },
            HOME,
        ] {
            let (stream, peer) = UnixStream::pair().unwrap();
            let startup = admit(root.path(), &did, stream).unwrap();
            let mut client = Endpoint {
                peer: RUNTIME,
                stream: peer,
            }
            .chain_stream()
            .unwrap();
            proxy::send(client.get_mut(), ChainOpen::Chain { home })
                .await
                .unwrap();
            let result = startup.serve_chain(&registry).await;
            if home == HOME {
                result.unwrap();
                let reply: (Peer, bool) =
                    serde_json::from_slice(&proxy::line(&mut client).await.unwrap()).unwrap();
                assert_eq!(reply, (RUNTIME, false));
            } else {
                assert_eq!(result.unwrap_err().to_string(), "wrong Chain peer");
            }
            assert!(registry.sub_provider_schemes().await.is_empty());
        }
    }

    #[cfg(feature = "product-bundle")]
    #[tokio::test]
    async fn chain_resolver_restart_keeps_registration() {
        use crate::server_infra::managed_tests::registration::{compile_probe, install_probe};
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let probe = root.join("probe");
        compile_probe(&probe);
        let did = install_probe(&root, &probe);
        let (stream, peer) = UnixStream::pair().unwrap();
        let startup = admit(&root, &did, stream).unwrap();
        let close = peer.try_clone().unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let home = ProviderRegistry::new();
        let runtime = ProviderRegistry::new();
        let config = startup.chain_config().unwrap().unwrap();
        let bridge = crate::server_infra::spawn_allow_listed_provider(
            "chain-provider",
            &config.binary,
            &root,
            config.generic,
        )
        .await
        .unwrap();
        let serve = async {
            let mut stream = startup.endpoint.chain_stream().unwrap();
            let ChainOpen::Chain { home } =
                serde_json::from_slice(&proxy::line(&mut stream).await.unwrap()).unwrap();
            assert_eq!(home, HOME);
            startup
                .publish_chain(&runtime, stream, bridge.clone(), config.protected)
                .await
        };
        let caller = async {
            while home.sub_provider_schemes().await.is_empty() {
                tokio::task::yield_now().await;
            }
            let query = || async {
                let reply = home
                    .send_raw("chain", &json!({"op":"networks"}))
                    .await
                    .unwrap();
                assert_eq!(reply["data"]["mode"], "accepted");
            };
            let starts = || {
                fs::read_to_string(root.join("chain-provider/child"))
                    .unwrap()
                    .lines()
                    .count()
            };
            query().await;
            assert_eq!(starts(), 1);
            let previous = root.join("resolv.conf");
            fs::write(&previous, "nameserver 127.0.0.1").unwrap();
            bridge.remember_resolver_for_test(&previous);
            query().await;
            assert_eq!(starts(), 2);
            assert_eq!(runtime.sub_provider_schemes().await, ["chain"]);
            assert_eq!(home.sub_provider_schemes().await, ["chain"]);
            query().await;
            assert_eq!(starts(), 2);
            close.shutdown(std::net::Shutdown::Both).unwrap();
        };
        let (served, followed, ()) = timeout(LIMIT, async {
            tokio::join!(serve, client.follow_chain(HOME, &home), caller)
        })
        .await
        .unwrap();
        assert!(served.is_err() && followed.is_err());
        assert!(runtime.sub_provider_schemes().await.is_empty());
        assert!(home.sub_provider_schemes().await.is_empty());
        assert!(root.join("chain-provider/stopped").exists());
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Generic,
        Reject,
        BrokenInit,
        BrokenCall,
        Journeys,
        Recover,
        Conflict,
    }

    async fn exercise(mode: Mode) {
        let root = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
        let (stream, peer) = UnixStream::pair().unwrap();
        let startup = admit(root.path(), &did, stream).unwrap();
        let close = peer.try_clone().unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let home = ProviderRegistry::new();
        let runtime = ProviderRegistry::new();
        let (provider, mut probe) = io::duplex(8192);
        let (input, output) = io::split(provider);
        let bridge = Arc::new(ProviderBridge::from_io(BufReader::new(input), output));
        let protected = (mode != Mode::Generic).then(|| BridgeProviderConfig {
            extra: json!({"protected_content_network":{"network":"test"}}),
            ..Default::default()
        });
        if mode == Mode::Conflict {
            let held =
                ProviderBridge::from_io(BufReader::new(&b"{\"status\":\"ok\"}\n"[..]), io::sink());
            let provider = CapsuleProvider::with_scheme(Arc::new(held), "chain");
            runtime
                .register_sub_provider("chain", Arc::new(provider))
                .await
                .unwrap();
        }
        let serve = async {
            let mut channel = startup.endpoint.chain_stream().unwrap();
            let ChainOpen::Chain { home } =
                serde_json::from_slice(&proxy::line(&mut channel).await.unwrap()).unwrap();
            assert_eq!(home, HOME);
            startup
                .publish_chain(&runtime, channel, bridge, protected)
                .await
        };
        let journeys = [
            json!({"op":"prepare_transaction","network":"test","from":"a","to":"b","value":"1","data":"0x"}),
            json!({"op":"broadcast_transaction","network":"test","signed_transaction":"0x01"}),
            json!({"op":"resolve_protected_content_purchase","seller":"a","chain_namespace":"eip155","network":"test","ledger":"b","token_id":"1"}),
            json!({"op":"resolve_protected_content_policy","encrypted_content":"a","content_access_id":"b","action":"stream"}),
            json!({"op":"classify_protected_content_item_finality","network":"test","content_access_id":"b"}),
            json!({"op":"classify_protected_content_item_finality","network":"test","ledger":"b","token_id":"1"}),
        ];
        let helper = async {
            let mut reader = BufReader::new(&mut probe);
            let read = |bytes: Vec<u8>| serde_json::from_slice::<Value>(&bytes).unwrap();
            if mode != Mode::Generic {
                let init = read(proxy::line(&mut reader).await.unwrap());
                assert_eq!(init["op"], "init");
                assert_eq!(
                    init["config"]["extra"]["protected_content_network"]["network"],
                    "test"
                );
                assert_eq!(
                    runtime.sub_provider_schemes().await.len(),
                    usize::from(mode == Mode::Conflict)
                );
                assert!(home.sub_provider_schemes().await.is_empty());
                match mode {
                    Mode::BrokenInit => reader.get_mut().write_all(b"broken\n").await.unwrap(),
                    Mode::Reject => proxy::send(
                        reader.get_mut(),
                        json!({"status":"error","code":"rejected","message":"unavailable"}),
                    )
                    .await
                    .unwrap(),
                    _ => proxy::send(reader.get_mut(), json!({"status":"ok"}))
                        .await
                        .unwrap(),
                }
            }
            if mode == Mode::Journeys {
                // One reply per journey, then the signed rights invocation.
                for _ in 0..=journeys.len() {
                    let request = read(proxy::line(&mut reader).await.unwrap());
                    proxy::send(reader.get_mut(), json!({"status":"ok","data":request}))
                        .await
                        .unwrap();
                }
            }
            if mode == Mode::Recover {
                assert_eq!(
                    read(proxy::line(&mut reader).await.unwrap())["op"],
                    "networks"
                );
                reader.get_mut().write_all(b"broken\n").await.unwrap();
            }
            if !matches!(mode, Mode::BrokenInit | Mode::Conflict) {
                assert_eq!(
                    read(proxy::line(&mut reader).await.unwrap()),
                    json!({"op":"status","network":"test"})
                );
                if mode == Mode::BrokenCall {
                    reader.get_mut().shutdown().await.unwrap();
                } else {
                    proxy::send(
                        reader.get_mut(),
                        json!({"status":"ok","data":{"network":"test"}}),
                    )
                    .await
                    .unwrap();
                }
            }
            assert_eq!(
                read(proxy::line(&mut reader).await.unwrap()),
                json!({"op":"shutdown"})
            );
            if mode != Mode::BrokenCall {
                proxy::send(reader.get_mut(), json!({"status":"ok"}))
                    .await
                    .unwrap();
            }
        };
        let caller = async {
            if matches!(mode, Mode::BrokenInit | Mode::Conflict) {
                return;
            }
            while home.sub_provider_schemes().await.is_empty() {
                tokio::task::yield_now().await;
            }
            for invalid in [
                json!({"op":"shutdown"}),
                json!({"op":"init","config":{}}),
                json!({"op":"networks","path":"private"}),
                json!({"op":"networks","_runtime_invocation":null}),
                json!({"op":"networks","_runtime_transfer":{}}),
                json!({"op":"networks","_runtime_invocation":{},"path":"private"}),
                json!({"op":"status","network":"test","config":{}}),
            ] {
                assert!(home.send_raw("chain", &invalid).await.is_err());
            }
            if mode == Mode::Journeys {
                use elastos_runtime::provider::{
                    ProviderInvocation, ProviderInvocationTransport, ProviderTransfer,
                };
                for request in &journeys {
                    let reply = home.send_raw("chain", request).await.unwrap();
                    assert_eq!(&reply["data"], request);
                }
                let op = elastos_protected_content_rights::CHAIN_RIGHTS_EVIDENCE_OP;
                let reply = home
                    .invoke_provider(ProviderInvocation {
                        source: "custody".into(),
                        target: "chain".into(),
                        op: op.into(),
                        request: json!({"op":op,"signed_runtime_release_operation":"signed"}),
                        transfer: ProviderTransfer::Json,
                        transport: ProviderInvocationTransport::Local,
                        range: None,
                        progress: None,
                    })
                    .await
                    .unwrap();
                let data = &reply["data"];
                assert_eq!(data["signed_runtime_release_operation"], "signed");
                let envelope = &data["_runtime_invocation"];
                assert_eq!(envelope["op"], op);
                assert_eq!(envelope["source"], "custody");
                assert_eq!(envelope["target"], "chain");
                assert_eq!(envelope["abi"]["transfer"], "json");
            }
            if mode == Mode::Recover {
                let reply = home
                    .send_raw("chain", &json!({"op":"networks"}))
                    .await
                    .unwrap();
                assert_eq!(reply["status"], "error");
                assert_eq!(reply["message"], "Chain operation failed.");
                assert_eq!(runtime.sub_provider_schemes().await, ["chain"]);
                assert_eq!(home.sub_provider_schemes().await, ["chain"]);
            }
            let call = home
                .send_raw("chain", &json!({"op":"status","network":"test"}))
                .await;
            if mode == Mode::BrokenCall {
                assert!(call.is_err());
            } else {
                assert_eq!(
                    call.unwrap(),
                    json!({"status":"ok","data":{"network":"test"}})
                );
                close.shutdown(std::net::Shutdown::Both).unwrap();
            }
        };
        let (served, published, (), ()) = timeout(LIMIT, async {
            tokio::join!(serve, client.follow_chain(HOME, &home), helper, caller)
        })
        .await
        .unwrap();
        assert!(served.is_err());
        assert!(published.is_err());
        assert!(home.sub_provider_schemes().await.is_empty());
        if mode == Mode::Conflict {
            assert_eq!(runtime.sub_provider_schemes().await, ["chain"]);
            runtime.unregister_sub_provider("chain").await.unwrap();
        }
        assert!(runtime.sub_provider_schemes().await.is_empty());
    }

    #[tokio::test]
    async fn chain_proxy_wallet_send_custody_buy_and_playback() {
        exercise(Mode::Journeys).await;
    }

    #[tokio::test]
    async fn chain_proxy_recovers_after_one_failed_call() {
        exercise(Mode::Recover).await;
    }

    #[tokio::test]
    async fn chain_proxy_generic_only() {
        exercise(Mode::Generic).await;
    }

    #[tokio::test]
    async fn chain_proxy_rejected_protected_init_keeps_generic_calls() {
        exercise(Mode::Reject).await;
    }

    #[tokio::test]
    async fn chain_proxy_broken_transport() {
        exercise(Mode::BrokenInit).await;
        exercise(Mode::BrokenCall).await;
    }

    #[tokio::test]
    async fn chain_proxy_preserves_existing_registration_on_conflict() {
        exercise(Mode::Conflict).await;
    }
}
