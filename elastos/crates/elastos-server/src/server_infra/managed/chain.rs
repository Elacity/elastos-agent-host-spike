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
    helper: AdmittedProvider,
    binary: CheckedExecutable,
    generic: BridgeProviderConfig,
    protected: Option<BridgeProviderConfig>,
}

impl ChainConfig {
    fn local_chain_issuer(
        root: &std::path::Path,
        did: &str,
    ) -> Result<RuntimeOperationIssuerKeyV1> {
        let key = elastos_identity::load_existing_device_key(root)?;
        let issuer = derive_protected_content_runtime_issuer(&key)?;
        ensure!(
            issuer.as_bytes() == elastos_identity::decode_did_key(did)?.as_bytes(),
            "installed identity changed"
        );
        Ok(issuer)
    }

    fn load(root: &std::path::Path, did: &str) -> Result<Option<ChainConfig>> {
        let path = root.join("bin/chain-provider");
        if !path.try_exists()? {
            return Ok(None);
        }
        let Some(helper) = AdmittedProvider::admit_path(root, "chain-provider", &path)? else {
            return Ok(None);
        };
        let binary = helper
            .checked_executable(root)
            .map_err(anyhow::Error::msg)?;
        let custody = provisioned_chain_issuer(root);
        // Falsifier: restore the legacy fallback inside Runtime selection.
        #[cfg(test)]
        let custody = if std::env::var_os("ELASTOS_TEST_RESTORE_CHAIN_FALLBACK").is_some() {
            Ok(custody.unwrap_or(None))
        } else {
            custody
        };
        let issuer = match custody.context("Chain custody issuer is unavailable")? {
            Some(owner) => owner,
            None => Self::local_chain_issuer(root, did)?,
        };
        if ensure_default_chain_provider_config(root).is_err() {
            tracing::warn!("Default protected-content Chain configuration could not be installed");
        }
        Ok(Some(ChainConfig {
            helper,
            binary,
            protected: chain_provider_protected_startup_config(root, &issuer),
            generic: chain_provider_bridge_config_without_protected_network(&issuer),
        }))
    }
}

impl ManagedStartup {
    #[cfg(test)]
    fn chain_config(&self) -> Result<Option<ChainConfig>> {
        ChainConfig::load(&self.root, &self.did)
    }

    pub(in crate::server_infra) async fn serve_chain(
        self,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        let expected = self.endpoint.peer;
        let mut stream = self.endpoint.chain_stream()?;
        let hello =
            tokio::time::timeout(Duration::from_secs(10), proxy::line(&mut stream)).await??;
        let ChainOpen::Chain { home } = serde_json::from_slice(&hello)?;
        ensure!(home == expected, "wrong Chain peer");
        let root = self.root.clone();
        let did = self.did.clone();
        let Some(config) =
            tokio::task::spawn_blocking(move || ChainConfig::load(&root, &did)).await??
        else {
            return proxy::send(stream.get_mut(), (self.runtime, false)).await;
        };
        #[cfg(all(test, feature = "product-bundle"))]
        if std::env::var_os("ELASTOS_TEST_RESTORE_HOME_CHAIN").is_some() {
            return proxy::send(stream.get_mut(), ()).await;
        }
        let bridge =
            Self::launch_chain(&config.helper, &config.binary, &self.root, config.generic).await?;
        Self::publish_chain(
            home,
            self.runtime,
            registry,
            stream,
            bridge,
            config.protected,
        )
        .await
    }

    async fn publish_chain(
        home: super::Peer,
        runtime: super::Peer,
        registry: &ProviderRegistry,
        mut stream: tokio::io::BufReader<tokio::net::UnixStream>,
        bridge: Arc<ProviderBridge>,
        protected: Option<BridgeProviderConfig>,
    ) -> Result<()> {
        let register = async {
            if let Some(config) = protected {
                let response = bridge.accept_following_init(config).await?;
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
            result = proxy::relay_chain(&mut stream, home, runtime, registry) => result,
            Some(()) = bridge.chain_stopped() => Err(anyhow::anyhow!("Chain helper exited")),
        };
        // A failed protocol shutdown still reaps the child. Settle the
        // registry entry with the bridge's idempotent shutdown in that case.
        // Managed Chain keeps a single owner, so name removal matches this
        // registration until concurrent lifecycle needs a token.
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

    /// Start the admitted chain helper on its path allow-list.
    pub(in crate::server_infra) async fn launch_chain(
        helper: &AdmittedProvider,
        binary: &CheckedExecutable,
        root: &std::path::Path,
        config: BridgeProviderConfig,
    ) -> Result<Arc<ProviderBridge>> {
        let confined = ProviderBridge::spawn_path_allow(
            "chain-provider",
            helper.authority(),
            binary,
            root,
            config,
        )
        .await?;
        Ok(Arc::clone(confined.bridge()))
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
        exercise_resolver(true).await;
    }

    #[cfg(feature = "product-bundle")]
    #[tokio::test]
    async fn chain_failed_restart_withdraws_both_registrations() {
        exercise_resolver(false).await;
    }

    #[cfg(feature = "product-bundle")]
    async fn exercise_resolver(replacement_available: bool) {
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
        let bridge =
            ManagedStartup::launch_chain(&config.helper, &config.binary, &root, config.generic)
                .await
                .unwrap();
        let serve = async {
            let mut stream = startup.endpoint.chain_stream().unwrap();
            let ChainOpen::Chain { home } =
                serde_json::from_slice(&proxy::line(&mut stream).await.unwrap()).unwrap();
            assert_eq!(home, HOME);
            ManagedStartup::publish_chain(
                home,
                startup.runtime,
                &runtime,
                stream,
                bridge.clone(),
                config.protected,
            )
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
            if !replacement_available {
                // Only the replacement needs to open the admitted executable again.
                fs::rename(root.join("bin/chain-provider"), root.join("aside")).unwrap();
                let previous = root.join("resolv.conf");
                fs::write(&previous, "nameserver 127.0.0.1").unwrap();
                bridge.remember_resolver_for_test(&previous);
                let error = home
                    .send_raw("chain", &json!({"op":"networks"}))
                    .await
                    .unwrap_err();
                assert!(
                    matches!(
                        error,
                        elastos_runtime::provider::ProviderError::Unavailable(_)
                    ),
                    "expected the Chain relay to disconnect, got {error:?}"
                );
                assert_eq!(starts(), 1);
                return;
            }
            let receipt = json!({"op":"resolve_protected_content_mint_receipt","network":"base",
                "hash":"0x1234","creator":"a","ledger":"b","token_uri":"ipfs://token","op_type_code":1});
            let change = async {
                while !root.join("chain-provider/reading").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let previous = root.join("resolv.conf");
                fs::write(&previous, "nameserver 127.0.0.1").unwrap();
                bridge.remember_resolver_for_test(&previous);
                // An independent Runtime caller notices the change first.
                runtime
                    .send_raw("chain", &json!({"op":"networks"}))
                    .await
                    .unwrap();
            };
            let (result, ()) = tokio::join!(home.send_raw("chain", &receipt), change);
            assert!(
                matches!(result, Err(elastos_runtime::provider::ProviderError::Provider(code)) if code == "chain_resolver_changed")
            );
            // Only an explicit poll may read the receipt on the replacement.
            assert_eq!(
                home.send_raw("chain", &receipt).await.unwrap()["data"]["minted"],
                true
            );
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
        if replacement_available {
            assert!(root.join("chain-provider/stopped").exists());
        }
    }

    #[tokio::test]
    async fn chain_resolver_off_withdraws_registration() {
        use elastos_runtime::provider::{
            Provider, ProviderError, ResourceRequest, ResourceResponse,
        };

        // Drive the relay alone so the exit watcher cannot mask a stale registration.
        struct ResolverOff;
        #[async_trait::async_trait]
        impl Provider for ResolverOff {
            fn name(&self) -> &'static str {
                "chain"
            }
            fn schemes(&self) -> Vec<&'static str> {
                vec!["chain"]
            }
            async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
                unreachable!()
            }
            async fn send_raw(&self, _: &Value) -> Result<Value, ProviderError> {
                Err(ProviderError::Provider("chain is off".into()))
            }
        }

        for missing in [false, true] {
            let runtime = ProviderRegistry::new();
            let home = ProviderRegistry::new();
            if !missing {
                runtime
                    .register_sub_provider("chain", Arc::new(ResolverOff))
                    .await
                    .unwrap();
            }
            let (stream, peer) = UnixStream::pair().unwrap();
            let client = Endpoint {
                peer: RUNTIME,
                stream: peer,
            };
            let serve = async {
                let mut wire = Endpoint { peer: HOME, stream }.chain_stream().unwrap();
                let _: ChainOpen =
                    serde_json::from_slice(&proxy::line(&mut wire).await.unwrap()).unwrap();
                proxy::relay_chain(&mut wire, HOME, RUNTIME, &runtime).await
            };
            let call = async {
                while home.sub_provider_schemes().await.is_empty() {
                    tokio::task::yield_now().await;
                }
                let error = home
                    .send_raw("chain", &json!({"op":"networks"}))
                    .await
                    .unwrap_err();
                assert!(
                    matches!(error, ProviderError::Unavailable(_)),
                    "expected disconnect, got {error:?}"
                );
            };
            let (served, followed, ()) = timeout(LIMIT, async {
                tokio::join!(serve, client.follow_chain(HOME, &home), call)
            })
            .await
            .unwrap();
            assert!(served.is_err() && followed.is_err());
            assert!(home.sub_provider_schemes().await.is_empty());
        }
    }

    async fn browser_off(queued: bool) {
        use elastos_runtime::provider::{dispatch::DispatchFence, ProviderError};
        let (stream, peer) = UnixStream::pair().unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let mut wire = Endpoint {
            peer: HOME,
            stream: peer,
        }
        .chain_stream()
        .unwrap();
        let home = ProviderRegistry::new();
        let fence = DispatchFence::new(|| Ok(()));
        let exercise = async {
            let _: ChainOpen =
                serde_json::from_slice(&proxy::line(&mut wire).await.unwrap()).unwrap();
            proxy::send(wire.get_mut(), (RUNTIME, true)).await.unwrap();
            while home.sub_provider_schemes().await.is_empty() {
                tokio::task::yield_now().await;
            }
            let request = json!({"op":"networks"});
            let slow = async {
                let first = home.send_raw("chain", &request);
                if queued {
                    first.await
                } else {
                    fence.scope(first).await
                }
            };
            tokio::pin!(slow);
            let frame = tokio::select! {
                result = &mut slow => panic!("answered before reply: {result:?}"),
                frame = proxy::line(&mut wire) => frame.unwrap(),
            };
            let (_, first): (Peer, Value) = serde_json::from_slice(&frame).unwrap();
            assert_eq!(first, request);
            let second = fence.scope(home.send_raw("chain", &request));
            tokio::pin!(second);
            if queued {
                // Poll through the empty one-slot queue while the first reply is withheld.
                assert!(futures_util::poll!(&mut second).is_pending());
            }
            timeout(Duration::from_secs(1), fence.revoke())
                .await
                .expect("Off waited for Chain");
            let ok = (RUNTIME, json!({"Ok":{"status":"ok","data":42}}));
            proxy::send(wire.get_mut(), &ok).await.unwrap();
            assert_eq!(slow.await.unwrap()["data"], 42);
            if queued {
                tokio::select! {
                    result = &mut second => assert!(matches!(result, Err(ProviderError::Provider(reason)) if reason.contains("stopped"))),
                    _ = proxy::line(&mut wire) => panic!("queued call sent after Off"),
                }
                // A fresh call confirms that the refused frame never reached Runtime.
                let status = json!({"op":"status","network":"test"});
                let answer = async {
                    let (_, call): (Peer, Value) =
                        serde_json::from_slice(&proxy::line(&mut wire).await.unwrap()).unwrap();
                    assert_eq!(call, status);
                    proxy::send(wire.get_mut(), ok).await.unwrap();
                };
                let (reply, ()) = tokio::join!(home.send_raw("chain", &status), answer);
                assert_eq!(reply.unwrap()["data"], 42);
            }
            drop(wire);
        };
        let (result, ()) = timeout(LIMIT, async {
            tokio::join!(client.follow_chain(HOME, &home), exercise)
        })
        .await
        .unwrap();
        assert!(result.is_err());
        assert!(home.sub_provider_schemes().await.is_empty());
    }

    #[tokio::test]
    async fn chain_proxy_off_does_not_wait_for_slow_reply() {
        browser_off(false).await;
    }

    #[tokio::test]
    async fn chain_proxy_off_refuses_queued_write() {
        browser_off(true).await;
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Generic,
        Reject,
        BrokenInit,
        BrokenCall,
        Journeys,
        Recover,
        Oversized,
        Conflict,
    }

    /// Wire name of one `Request` variant in chain-provider `protocol.rs`.
    /// Serde snake_case, same conversion as `chain_call_covers_provider_protocol`.
    /// Product code writes the item-finality wire string only in the listing handler.
    fn protocol_request_op(variant: &str) -> String {
        let source = include_str!("../../../../../../capsules/chain-provider/src/protocol.rs");
        let file = syn::parse_file(source).expect("parse chain-provider protocol.rs");
        let request = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Enum(item) if item.ident == "Request" => Some(item),
                _ => None,
            })
            .expect("chain-provider Request enum");
        assert!(
            request.variants.iter().any(|item| item.ident == variant),
            "protocol has no {variant}"
        );
        let mut op = String::new();
        for c in variant.chars() {
            if c.is_ascii_uppercase() && !op.is_empty() {
                op.push('_');
            }
            op.push(c.to_ascii_lowercase());
        }
        op
    }

    fn item_finality_read(op: &str, subject: Value) -> Value {
        let mut request = subject;
        request["op"] = op.into();
        let call = serde_json::from_value::<elastos_server::managed::ChainCall>(request.clone())
            .expect("typed Chain carries the protocol item-finality read");
        assert_eq!(serde_json::to_value(call).unwrap(), request);
        request
    }

    fn provider_journeys() -> Vec<Value> {
        let item_finality = protocol_request_op("ClassifyProtectedContentItemFinality");
        vec![
            json!({"op":"prepare_transaction","network":"test","from":"a","to":"b","value":"1","data":"0x"}),
            json!({"op":"broadcast_transaction","network":"test","signed_transaction":"0x01"}),
            json!({"op":"resolve_protected_content_purchase","seller":"a","chain_namespace":"eip155","network":"test","ledger":"b","token_id":"1"}),
            json!({"op":"resolve_protected_content_policy","encrypted_content":"a","content_access_id":"b","action":"stream"}),
            item_finality_read(
                &item_finality,
                json!({"network":"test","content_access_id":"b"}),
            ),
            item_finality_read(
                &item_finality,
                json!({"network":"test","ledger":"b","token_id":"1"}),
            ),
        ]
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
            ManagedStartup::publish_chain(
                home,
                startup.runtime,
                &runtime,
                channel,
                bridge,
                protected,
            )
            .await
        };
        let journeys = provider_journeys();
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
                // The helper echoes the stdin frame. invoke_provider keeps the
                // Runtime envelope on that frame.
                assert_eq!(
                    envelope,
                    &json!({
                        "schema": "elastos.provider.invocation/v1",
                        "source": "custody",
                        "target": "chain",
                        "op": op,
                        "capability": format!("provider:custody->chain:{op}"),
                        "transport": "runtime-local-provider-plane",
                        "carrier": null,
                        "transfer": "json",
                        "range": null,
                        "progress": null,
                        "abi": {
                            "schema": "elastos.provider.transfer-abi/v1",
                            "transfer": "json",
                            "transport": "runtime-local-provider-plane",
                            "range_supported": false,
                            "progress_supported": false,
                            "progress_mode": "none",
                            "transport_native_stream": false,
                            "backpressure": "not_applicable",
                            "cancel_supported": false
                        }
                    })
                );
            }
            if mode == Mode::Oversized {
                use elastos_runtime::provider::ProviderError;
                // Each NUL encodes as six bytes. The helper expects only the valid status below.
                let oversized =
                    json!({"op":"status","network":"\0".repeat(proxy::FRAME as usize / 6 + 1)});
                let error = home.send_raw("chain", &oversized).await.unwrap_err();
                assert!(
                    matches!(&error, ProviderError::Provider(reason) if reason == "oversized provider frame"),
                    "{error}"
                );
                assert_eq!(home.sub_provider_schemes().await, ["chain"]);
                assert_eq!(runtime.sub_provider_schemes().await, ["chain"]);
            }
            if mode == Mode::Recover {
                let reply = home
                    .send_raw("chain", &json!({"op":"networks"}))
                    .await
                    .unwrap_err();
                assert!(
                    matches!(reply, elastos_runtime::provider::ProviderError::Provider(code) if code == "chain_call_failed")
                );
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
    async fn oversized_chain_request_keeps_provider_registered() {
        exercise(Mode::Oversized).await;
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
