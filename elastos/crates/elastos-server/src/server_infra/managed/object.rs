//! Library's helper on a managed install. It opens an existing recovery key,
//! so Runtime starts it. Home sends it the helper's own operations and never
//! starts, configures or stops it.
use super::{proxy, ManagedStartup};
use crate::server_infra::{object, spawn_allow_listed_provider};
use anyhow::{ensure, Result};
use elastos_runtime::provider::{
    is_bridge_transport_failure, CapsuleProvider, ProviderBridge, ProviderError, ProviderRegistry,
};
use elastos_server::managed::{ObjectCall, ObjectOpen, Peer};
use elastos_server::{binaries, library::fill_fenced_library_fields};
use std::{path::Path, sync::Arc, time::Duration};

const PROVIDER: &str = "object-provider";

async fn start(root: &Path, did: &str) -> Result<Option<Arc<ProviderBridge>>> {
    let Some(path) =
        binaries::resolve_verified_native_provider_binary_with_data_dir(root, PROVIDER)?
    else {
        return Ok(None);
    };
    let helper = binaries::checked_native_provider_with_data_dir(root, &path);
    let config = object::object_config_for_did(root, did)?;
    Ok(Some(
        spawn_allow_listed_provider(PROVIDER, &helper, root, config).await?,
    ))
}

impl ManagedStartup {
    /// `ready` is false while the folders or the recovery key are not usable.
    /// Home then keeps Library off.
    pub(in crate::server_infra) async fn serve_object(
        self,
        ready: bool,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        let expected = self.endpoint.peer;
        let mut stream = self.endpoint.chain_stream()?;
        let hello =
            tokio::time::timeout(Duration::from_secs(10), proxy::line(&mut stream)).await??;
        let ObjectOpen::Object { home } = serde_json::from_slice(&hello)?;
        ensure!(home == expected, "wrong Library peer");
        let (root, did) = (self.root.clone(), self.did.clone());
        // Checking and copying the helper blocks, so it gets its own thread.
        let runtime = tokio::runtime::Handle::current();
        let started = tokio::task::spawn_blocking(move || {
            runtime.block_on(async {
                if ready {
                    start(&root, &did).await
                } else {
                    Ok(None)
                }
            })
        })
        .await?;
        let bridge = match started {
            Ok(Some(bridge)) => bridge,
            absent => {
                proxy::send(stream.get_mut(), (self.runtime, false)).await?;
                return absent.map(drop);
            }
        };
        let claim = Arc::new(CapsuleProvider::with_scheme(bridge.clone(), "object"));
        let result = match registry.register_sub_provider("object", claim).await {
            Ok(()) => tokio::select! {
                result = relay(&mut stream, home, self.runtime, &self.root, registry) => result,
                Some(_) = bridge.exited() => Err(anyhow::anyhow!("Library's helper exited")),
            },
            Err(error) => Err(error.into()),
        };
        let stopped = bridge.shutdown().await;
        let _ = registry.unregister_sub_provider("object").await;
        stopped?;
        result
    }
}

async fn relay(
    stream: &mut tokio::io::BufReader<tokio::net::UnixStream>,
    home: Peer,
    runtime: Peer,
    root: &Path,
    registry: &ProviderRegistry,
) -> Result<()> {
    use tokio::io::AsyncBufReadExt;
    proxy::send(stream.get_mut(), (runtime, true)).await?;
    loop {
        let frame = proxy::line(stream).await?;
        let (sender, call): (Peer, ObjectCall) = serde_json::from_slice(&frame)?;
        ensure!(sender == home, "wrong Library caller");
        let request = serde_json::to_value(call)?;
        let result = tokio::select! {
            result = registry.send_raw("object", &request) => result,
            _ = stream.fill_buf() => anyhow::bail!("lost channel or overlapping Library calls"),
        };
        let reply = match result {
            Ok(mut reply) => {
                // The fenced helper cannot read the list of viewers.
                fill_fenced_library_fields(root, &mut reply);
                reply
            }
            // A failed call on a live helper gets one answer.
            Err(error)
                if !matches!(&error, ProviderError::NoProvider(_))
                    && !is_bridge_transport_failure(&error) =>
            {
                tracing::warn!("a Library call failed: {error}");
                serde_json::json!({"status":"error", "code":"library_call_failed",
                    "message":"Library could not finish this. Try again."})
            }
            Err(error) => return Err(error.into()),
        };
        proxy::send(stream.get_mut(), (runtime, reply)).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::{
        managed::Endpoint,
        managed_tests::{admit, HOME, LIMIT, RUNTIME},
    };
    use serde_json::json;
    use std::os::unix::net::UnixStream;

    #[test]
    fn home_sends_only_the_helpers_own_operations() {
        let call = |request| serde_json::from_value::<ObjectCall>(request).is_ok();
        assert!(call(json!({"op":"list", "principal_id":"p"})));
        for refused in [
            json!({"op":"init", "config":{"base_path":"/"}}),
            json!({"op":"shutdown"}),
            json!({"op":"open_viewer"}),
            json!({"op":"unknown"}),
            json!({"op":7}),
            json!({}),
            json!("list"),
        ] {
            assert!(!call(refused.clone()), "{refused}");
        }
    }

    // Without a usable recovery key Runtime starts no helper, and Home says so.
    #[tokio::test]
    async fn library_stays_off_when_runtime_is_not_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let (stream, peer) = UnixStream::pair().unwrap();
        let startup = admit(dir.path(), &did, stream).unwrap();
        let home = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let (ours, theirs) = (ProviderRegistry::new(), ProviderRegistry::new());
        let (served, followed) = tokio::time::timeout(LIMIT, async {
            tokio::join!(
                startup.serve_object(false, &ours),
                home.follow_object(HOME, &theirs)
            )
        })
        .await
        .unwrap();
        served.unwrap();
        followed.unwrap();
        for registry in [ours, theirs] {
            assert!(registry.sub_provider_schemes().await.is_empty());
        }
    }
}
