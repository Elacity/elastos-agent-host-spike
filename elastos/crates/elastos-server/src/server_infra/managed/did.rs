use super::super::did_start::{register_did_provider, spawn_did_provider};
use super::{proxy, ManagedStartup};
use anyhow::{ensure, Result};
use elastos_runtime::provider::{CapsuleProvider, ProviderBridge, ProviderRegistry};
use elastos_server::managed::{DidCall, DidOpen};
use std::sync::Arc;
use std::time::Duration;

impl ManagedStartup {
    pub(in crate::server_infra) async fn serve_did(
        self,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        let expected = self.endpoint.peer;
        let mut stream = self.endpoint.chain_stream()?;
        let hello =
            tokio::time::timeout(Duration::from_secs(10), proxy::line(&mut stream)).await??;
        let DidOpen::Did { home } = serde_json::from_slice(&hello)?;
        ensure!(home == expected, "wrong DID peer");
        let key = elastos_identity::load_existing_device_key(&self.root)?;
        ensure!(
            elastos_identity::derive_did(&key).1 == self.did,
            "installed identity changed"
        );
        let started = spawn_did_provider(&self.root, &key).await;
        drop(key);
        let Some(provider) = started? else {
            return proxy::send(stream.get_mut(), (self.runtime, false)).await;
        };
        let bridge = register_managed_did(registry, provider, &self.did).await?;
        let result = tokio::select! {
            result = proxy::relay::<DidCall>(&mut stream, home, self.runtime, registry) => result,
            Some(_) = bridge.exited() => Err(anyhow::anyhow!("DID helper exited")),
        };
        let stopped = bridge.shutdown().await;
        registry.unregister_sub_provider("did").await?;
        stopped?;
        result
    }
}

async fn register_managed_did(
    registry: &ProviderRegistry,
    provider: CapsuleProvider,
    expected: &str,
) -> Result<Arc<ProviderBridge>> {
    // Keep the route private while the helper reports its effective identity.
    let bridge = provider.bridge();
    let verify = async {
        let request = serde_json::to_value(DidCall::GetDid {})?;
        let reply =
            tokio::time::timeout(Duration::from_secs(10), bridge.send_raw(&request)).await??;
        ensure!(
            reply["status"] == "ok" && reply["data"]["did"] == expected,
            "DID helper identity mismatch"
        );
        Ok::<_, anyhow::Error>(())
    };
    if let Err(error) = verify.await {
        if let Err(stop) = bridge.shutdown().await {
            let message = format!("{error}; shutdown failed: {stop}");
            return Err(error.context(message));
        }
        return Err(error);
    }
    register_did_provider(registry, provider).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::{
        managed::Endpoint,
        managed_tests::{admit, HOME, LIMIT, RUNTIME},
        tests::did_fixture,
    };
    use elastos_runtime::provider::ProviderError;
    use elastos_server::{documents::DocumentsProvider, managed::Peer};
    use serde_json::{json, Value};
    use std::{fs, num::NonZeroU64, os::unix::net::UnixStream, path::Path};
    use tokio::{
        io::{self, BufReader},
        time::timeout,
    };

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
    async fn did_rejects_wrong_peer_and_changed_or_missing_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let registry = ProviderRegistry::new();
        for home in [
            RUNTIME,
            Peer {
                generation: NonZeroU64::new(2).unwrap(),
                ..HOME
            },
            Peer {
                install: NonZeroU64::new(2).unwrap(),
                ..HOME
            },
        ] {
            let (startup, client) = pair(root);
            let mut channel = client.chain_stream().unwrap();
            proxy::send(channel.get_mut(), DidOpen::Did { home })
                .await
                .unwrap();
            assert_eq!(
                startup.serve_did(&registry).await.unwrap_err().to_string(),
                "wrong DID peer"
            );
        }
        for replace in [false, true] {
            let (startup, client) = pair(root);
            let key = root.join("identity/device.key");
            fs::remove_file(&key).unwrap();
            if replace {
                elastos_identity::load_or_create_did(root).unwrap();
            }
            let mut channel = client.chain_stream().unwrap();
            proxy::send(channel.get_mut(), DidOpen::Did { home: HOME })
                .await
                .unwrap();
            let error = startup.serve_did(&registry).await.unwrap_err();
            if replace {
                assert_eq!(error.to_string(), "installed identity changed");
            }
            assert_eq!(key.exists(), replace);
        }
        assert!(!root.join("did").exists());
        assert!(registry.sub_provider_schemes().await.is_empty());
    }

    #[tokio::test]
    async fn did_missing_and_bad_executable_leave_both_registries_empty() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (_dir, root, binary) = did_fixture(&heavy);
        fs::rename(&binary, root.join("original")).unwrap();
        for bad in [false, true] {
            if bad {
                fs::copy(root.join("original"), &binary).unwrap();
                fs::write(&binary, b"changed executable").unwrap();
            }
            let (startup, client) = pair(&root);
            let runtime = ProviderRegistry::new();
            let home = ProviderRegistry::new();
            let (served, published) = timeout(LIMIT, async {
                tokio::join!(startup.serve_did(&runtime), client.follow_did(HOME, &home))
            })
            .await
            .unwrap();
            assert_eq!(served.is_err(), bad, "{served:?}");
            assert_eq!(published.is_err(), bad);
            assert!(runtime.sub_provider_schemes().await.is_empty());
            assert!(home.sub_provider_schemes().await.is_empty());
            assert!(!root.join("did").exists());
        }
    }

    #[tokio::test]
    async fn did_refuses_a_different_helper_identity() {
        let heavy = crate::test_support::enter_heavy_test().await;
        // The signed probe answers get_did with a fixed, unrelated DID.
        let (_dir, root, _) = did_fixture(&heavy);
        let (startup, client) = pair(&root);
        let runtime = ProviderRegistry::new();
        let home = ProviderRegistry::new();
        fs::create_dir(root.join("did")).unwrap();
        let (served, published) = timeout(LIMIT, async {
            tokio::join!(startup.serve_did(&runtime), client.follow_did(HOME, &home))
        })
        .await
        .unwrap();
        assert_eq!(
            served.unwrap_err().to_string(),
            "DID helper identity mismatch"
        );
        assert!(published.is_err());
        assert!(runtime.sub_provider_schemes().await.is_empty());
        assert!(home.sub_provider_schemes().await.is_empty());
        assert_reaped(&root);
    }

    #[tokio::test]
    async fn mismatched_did_helper_is_never_registered() {
        let error = mismatched_helper(json!({"status":"ok"})).await;
        assert_eq!(error.to_string(), "DID helper identity mismatch");
    }

    #[tokio::test]
    async fn did_verification_error_survives_shutdown_failure() {
        let error = mismatched_helper(json!({
            "status":"error", "code":"busy", "message":"stop refused"
        }))
        .await;
        let message = error.to_string();
        assert!(
            message.starts_with("DID helper identity mismatch"),
            "{message}"
        );
        assert!(
            message.contains("shutdown failed") && message.contains("stop refused"),
            "{message}"
        );
        assert_eq!(
            error.root_cause().to_string(),
            "DID helper identity mismatch"
        );
    }

    async fn mismatched_helper(shutdown_reply: Value) -> anyhow::Error {
        let registry = ProviderRegistry::new();
        let (io, probe) = io::duplex(8192);
        let (input, output) = io::split(io);
        let bridge = ProviderBridge::from_io(BufReader::new(input), output);
        let provider = CapsuleProvider::with_scheme(Arc::new(bridge), "did");
        let helper = async {
            let mut reader = BufReader::new(probe);
            let request: Value =
                serde_json::from_slice(&proxy::line(&mut reader).await.unwrap()).unwrap();
            assert_eq!(request, json!({"op":"get_did"}));
            // Inspect the live route while the reply is still pending.
            let route = registry
                .registration_for_uri("elastos://did/identity")
                .await;
            proxy::send(
                reader.get_mut(),
                json!({"status":"ok","data":{"did":"other"}}),
            )
            .await
            .unwrap();
            let stop: Value =
                serde_json::from_slice(&proxy::line(&mut reader).await.unwrap()).unwrap();
            assert_eq!(stop["op"], "shutdown");
            proxy::send(reader.get_mut(), shutdown_reply).await.unwrap();
            route
        };
        let (result, route) = timeout(LIMIT, async {
            tokio::join!(
                register_managed_did(&registry, provider, "expected"),
                helper
            )
        })
        .await
        .unwrap();
        assert!(
            route.is_none(),
            "Runtime exposed the helper before GetDid replied"
        );
        assert!(registry.sub_provider_schemes().await.is_empty());
        result.err().unwrap()
    }

    #[tokio::test]
    async fn did_registration_failure_reaps_only_the_new_child() {
        let heavy = crate::test_support::enter_heavy_test().await;
        let (_dir, root, _) = did_fixture(&heavy);
        let (startup, client) = pair(&root);
        let runtime = ProviderRegistry::new();
        let home = ProviderRegistry::new();
        let incumbent = Arc::new(DocumentsProvider::new(root.clone(), std::sync::Weak::new()));
        runtime
            .register_sub_provider("did", incumbent)
            .await
            .unwrap();
        fs::create_dir(root.join("did")).unwrap();
        fs::write(root.join("did/reply"), &startup.did).unwrap();
        let (served, published) = timeout(LIMIT, async {
            tokio::join!(startup.serve_did(&runtime), client.follow_did(HOME, &home))
        })
        .await
        .unwrap();
        let error = served.unwrap_err();
        assert!(error.to_string().contains("already registered"), "{error}");
        assert!(published.is_err());
        assert!(home.sub_provider_schemes().await.is_empty());
        assert_eq!(runtime.sub_provider_schemes().await, ["did"]);
        runtime.unregister_sub_provider("did").await.unwrap();
        assert_reaped(&root);
    }

    fn assert_reaped(root: &Path) {
        assert_eq!(fs::read(root.join("did/shutdown")).unwrap(), b"yes");
        let pid = fs::read_to_string(root.join("did/child.pid"))
            .unwrap()
            .parse::<libc::pid_t>()
            .unwrap();
        assert!(pid > 0);
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[tokio::test]
    async fn oversized_did_request_keeps_provider_registered() {
        let dir = tempfile::tempdir().unwrap();
        let (startup, client) = pair(dir.path());
        let home = ProviderRegistry::new();
        let mut stream = startup.endpoint.chain_stream().unwrap();
        let close = client.stream.try_clone().unwrap();
        let runtime = async {
            proxy::line(&mut stream).await.unwrap();
            proxy::send(stream.get_mut(), (RUNTIME, true))
                .await
                .unwrap();
            // The first request on the wire must be the valid one.
            let (sender, call): (Peer, Value) =
                serde_json::from_slice(&proxy::line(&mut stream).await.unwrap()).unwrap();
            assert_eq!(sender, HOME);
            assert_eq!(call, json!({"op":"get_did"}));
            proxy::send(
                stream.get_mut(),
                (RUNTIME, json!({"status":"ok","data":"fixture"})),
            )
            .await
            .unwrap();
        };
        let caller = async {
            while home.sub_provider_schemes().await.is_empty() {
                tokio::task::yield_now().await;
            }
            // Each NUL takes six bytes in JSON.
            let oversized =
                json!({"op":"resolve","did":"\0".repeat(proxy::FRAME as usize / 6 + 1)});
            let error = home.send_raw("did", &oversized).await.unwrap_err();
            assert!(
                matches!(&error, ProviderError::Provider(reason) if reason == "oversized provider frame"),
                "{error}"
            );
            assert_eq!(home.sub_provider_schemes().await, ["did"]);
            let reply = home
                .send_raw("did", &json!({"op":"get_did"}))
                .await
                .unwrap();
            assert_eq!(reply["data"], "fixture");
            close.shutdown(std::net::Shutdown::Both).unwrap();
        };
        let (followed, (), ()) = timeout(LIMIT, async {
            tokio::join!(client.follow_did(HOME, &home), runtime, caller)
        })
        .await
        .unwrap();
        assert!(followed.is_err());
        assert!(home.sub_provider_schemes().await.is_empty());
    }

    #[tokio::test]
    async fn did_proxy_only_relays_typed_operations() {
        let dir = tempfile::tempdir().unwrap();
        let (startup, client) = pair(dir.path());
        let home = ProviderRegistry::new();
        let runtime = ProviderRegistry::new();
        let (provider, probe) = io::duplex(8192);
        let (input, output) = io::split(provider);
        let bridge = ProviderBridge::from_io(BufReader::new(input), output);
        let claim = CapsuleProvider::with_scheme(Arc::new(bridge), "did");
        runtime
            .register_sub_provider("did", Arc::new(claim))
            .await
            .unwrap();
        let mut stream = startup.endpoint.chain_stream().unwrap();
        let serve = async {
            let DidOpen::Did { home } =
                serde_json::from_slice(&proxy::line(&mut stream).await.unwrap()).unwrap();
            assert_eq!(home, HOME);
            proxy::relay::<DidCall>(&mut stream, HOME, RUNTIME, &runtime).await
        };
        let valid = [
            json!({"op":"get_did"}),
            json!({"op":"resolve","did":"fixture"}),
            json!({"op":"get_nickname"}),
            json!({"op":"set_nickname","nickname":"Ada"}),
            json!({"op":"get_persona_did","name":"work"}),
            json!({"op":"sign_chat_message","sender_id":"ada","ts":1,"content":"hello"}),
            json!({"op":"verify","did":"a","data":"01","signature":"02"}),
            json!({"op":"verify_did_recovery","did":"a","principal_id":"p","localhost_root":"r",
                "protector_id":"v","data_key_id":"d","nonce":"n","issued_at":1,"expires_at":2,"signature":"s"}),
        ];
        let helper = async {
            let mut reader = BufReader::new(probe);
            for expected in &valid {
                let request: Value =
                    serde_json::from_slice(&proxy::line(&mut reader).await.unwrap()).unwrap();
                assert_eq!(&request, expected);
                proxy::send(
                    reader.get_mut(),
                    json!({"status":"ok","data":expected["op"]}),
                )
                .await
                .unwrap();
            }
            proxy::line(&mut reader).await.unwrap();
            proxy::send(
                reader.get_mut(),
                json!({"status":"error","code":"storage","message":"private path"}),
            )
            .await
            .unwrap();
        };
        let close = client.stream.try_clone().unwrap();
        let caller = async {
            while home.sub_provider_schemes().await.is_empty() {
                tokio::task::yield_now().await;
            }
            for rejected in [
                json!({"op":"init","config":{}}),
                json!({"op":"shutdown"}),
                json!({"op":"get_did","path":"private"}),
                json!({"op":"sign","data":"01"}),
                json!({"op":"set_nickname","nickname":"Ada","config":{}}),
                json!({"op":"resolve"}),
            ] {
                assert!(home.send_raw("did", &rejected).await.is_err());
            }
            for call in &valid {
                let reply = home.send_raw("did", call).await.unwrap();
                assert_eq!(reply["data"], call["op"]);
            }
            let error = home.send_raw("did", &valid[0]).await.unwrap();
            assert_eq!(error["code"], "storage");
            assert!(!error.to_string().contains("private path"));
            close.shutdown(std::net::Shutdown::Both).unwrap();
        };
        let (served, followed, (), ()) = timeout(LIMIT, async {
            tokio::join!(serve, client.follow_did(HOME, &home), helper, caller)
        })
        .await
        .unwrap();
        assert!(served.is_err() && followed.is_err());
        assert!(home.sub_provider_schemes().await.is_empty());
    }
}
