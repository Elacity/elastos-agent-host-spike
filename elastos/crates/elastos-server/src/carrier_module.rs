//! The Runtime owns the selected Carrier, including startup and shutdown.
use crate::{bundle_admission as admission, config_file, runtime::Runtime, stage_cmd::Stage};
use anyhow::{ensure, Context};
use elastos_runtime::provider::{
    CheckedExecutable, Provider, ProviderBridge, ProviderCarrierInvoker, ProviderCarrierRoute,
    ProviderError, ProviderInvocation, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    ops::AsyncFnOnce,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

fn unavailable(error: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("Carrier module: {error}"))
}

pub fn configured(data: &Path) -> anyhow::Result<Option<String>> {
    Ok(config_file::read(data)?
        .remove("carrier_module")
        .map(toml::Value::try_into)
        .transpose()?)
}

// Use Home's trust set even when the gateway has no Runtime. Read the config
// without creating a default file on a refused owner command.
async fn admission_runtime(data: &Path) -> anyhow::Result<(Runtime, tempfile::TempDir)> {
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(config_file::read(data)?).try_into()?;
    // Admission needs a Runtime, but uses only the signed bundle store.
    let scratch = tempfile::tempdir()?;
    let storage = elastos_storage::providers::LocalFSProvider::new(scratch.path()).await?;
    let runtime = Runtime::with_providers_and_component(Arc::new(storage), vec![], None);
    runtime
        .configure_home_capsule_admission(data, &config.trusted_keys.unwrap_or_default(), false)
        .await?;
    Ok((runtime, scratch))
}

async fn admit(
    runtime: &Runtime,
    data: &Path,
    cid: &str,
) -> anyhow::Result<(CheckedExecutable, elastos_common::ProviderAuthority)> {
    let cid = cid.parse()?;
    let budget = admission::BUNDLE_WALK_BUDGET;
    let (slot, walked) = admission::walk_provider_slot(data, &cid, budget)?;
    let signature = admission::bundle_signature_path(data, &cid);
    let (_, provider) = runtime
        .admit_staged_bundle(&signature, &walked.bundle, &walked.report, budget, data)
        .await?;
    let provider = provider.context("expected a native Carrier provider")?;
    ensure!(
        provider.surface.provider_scheme()? == "carrier",
        "expected elastos://carrier"
    );
    let authority = provider
        .surface
        .authority
        .context("missing Carrier authority")?;
    let entry = provider.manifest.entrypoint;
    let bytes = walked
        .bundle
        .entry(&entry)
        .context("missing Carrier entrypoint")?;
    let pin = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
    let executable = CheckedExecutable::pinned(&slot.join(entry), &pin)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data);
    Ok((executable, authority))
}

#[derive(clap::Subcommand)]
pub enum CarrierCommand {
    /// Stage a signed Carrier folder with its adjacent <folder>.sig.json file.
    Install { dir: PathBuf },
    /// Select a staged Carrier for the next start.
    Use { cid: String },
}

pub async fn select(data: &Path, command: CarrierCommand) -> Result<String, ProviderError> {
    async {
        anyhow::ensure!(
            cfg!(unix),
            "Carrier modules require Unix. Keep the built-in Carrier on this system."
        );
        let (runtime, _scratch) = admission_runtime(data).await?;
        let cid = match command {
            CarrierCommand::Install { dir } => {
                let sig = crate::publisher_key::default_signature_path(&dir)?;
                Stage::Carrier
                    .stage_bundle(&runtime, data, &dir, &sig)
                    .await?
                    .cid
            }
            CarrierCommand::Use { cid } => cid,
        };
        let _lock = crate::provider_install::lock_lifecycle(data).await?;
        admit(&runtime, data, &cid).await?;
        config_file::update(data, |table| {
            table.insert("carrier_module".into(), toml::Value::String(cid.clone()));
            Ok(())
        })?;
        Ok::<_, anyhow::Error>(cid)
    }
    .await
    .map_err(unavailable)
}

#[cfg(unix)]
async fn launch(
    runtime: Option<&Runtime>,
    data: &Path,
    cid: &str,
) -> anyhow::Result<Arc<ProviderBridge>> {
    let owned;
    let runtime = if let Some(runtime) = runtime {
        runtime
    } else {
        owned = admission_runtime(data).await?;
        &owned.0
    };
    let _lock = crate::provider_install::lock_lifecycle(data).await?;
    let (executable, authority) = admit(runtime, data, cid).await?;
    let root = data.join(format!("carrier-{cid}"));
    let config = elastos_runtime::provider::BridgeProviderConfig {
        base_path: root.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let child = elastos_runtime::provider::bridge::ModuleCarrierBridge::start(
        &authority,
        &executable.require_private_copy(),
        &root,
        config,
    )
    .await?;
    Ok(child.into_bridge())
}

#[cfg(not(unix))]
async fn launch(_: Option<&Runtime>, _: &Path, _: &str) -> anyhow::Result<Arc<ProviderBridge>> {
    anyhow::bail!("confined Carrier startup requires Unix")
}

pub async fn start(
    data: &Path,
    registry: &Arc<ProviderRegistry>,
    device_key: &[u8; 32],
    runtime: Option<&Runtime>,
    builtin: impl Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let module = async |cid: String| launch(runtime, data, &cid).await;
    start_with(data, registry, device_key, module, builtin).await
}

async fn start_with(
    data: &Path,
    registry: &Arc<ProviderRegistry>,
    device_key: &[u8; 32],
    module: impl AsyncFnOnce(String) -> anyhow::Result<Arc<ProviderBridge>>,
    builtin: impl Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let Some(cid) = configured(data).map_err(unavailable)? else {
        return builtin.await;
    };
    // Each signed bundle gets its own stable peer identity. Only the derived
    // seed crosses the bridge. Home keeps the device and DID keys.
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<Sha256>::new(Some(b"elastos/carrier-module/peer/v1"), device_key)
        .expand(cid.as_bytes(), seed.as_mut())
        .map_err(|_| unavailable("cannot derive Carrier identity"))?;
    let bridge = module(cid).await.map_err(unavailable)?;
    let reply = bridge
        .send_raw(&json!({"op":"init_node", "secret_key":hex::encode(&seed[..])}))
        .await
        .map_err(unavailable)?;
    if reply["status"] != "ok" || reply["data"]["node_id"].as_str().is_none_or(str::is_empty) {
        return Err(unavailable("init_node failed").into());
    }
    let exit = bridge.clone_exit_watch().await;
    let invoker = Arc::new(ModuleCarrierInvoker(bridge));
    registry
        .register_sub_provider("peer", invoker.clone())
        .await
        .map_err(unavailable)?;
    registry
        .register_runtime_provider_target(
            "collaboration.link.status",
            Arc::new(crate::collaboration_product::CommunityStatusProvider::CarrierModule),
        )
        .await
        .map_err(unavailable)?;
    registry.set_carrier_invoker(invoker.clone()).await;
    if let Some(exit) = exit {
        tokio::spawn(watch_exit(
            exit,
            Arc::downgrade(registry),
            Arc::downgrade(&invoker),
        ));
    }
    tracing::warn!("Community and Chat are off. The Carrier module chooses its own listener and ignores carrier_bind_addr.");
    Ok(())
}

async fn watch_exit(
    mut exit: tokio::sync::watch::Receiver<Option<i32>>,
    registry: Weak<ProviderRegistry>,
    invoker: Weak<ModuleCarrierInvoker>,
) {
    if exit.wait_for(Option::is_some).await.is_err() {
        return;
    }
    if let (Some(registry), Some(invoker)) = (registry.upgrade(), invoker.upgrade()) {
        registry.withdraw_exited_carrier(invoker).await;
    }
}

struct ModuleCarrierInvoker(Arc<ProviderBridge>);

#[async_trait::async_trait]
impl Provider for ModuleCarrierInvoker {
    fn schemes(&self) -> Vec<&'static str> {
        vec!["peer"]
    }
    fn name(&self) -> &'static str {
        "carrier-module"
    }
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::InvalidUri(
            "use send_raw for peer operations".into(),
        ))
    }
    async fn shutdown(&self) -> Result<(), ProviderError> {
        self.0.shutdown().await.map_err(unavailable)
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        // Runtime owns init, init_node and shutdown.
        match request["op"].as_str().unwrap_or_default() {
            "get_ticket" | "connect" | "gossip_join" | "gossip_leave" | "gossip_send"
            | "gossip_recv" | "list_peers" | "list_topics" => {
                self.0.send_raw(request).await.map_err(unavailable)
            }
            _ => Err(ProviderError::PermissionDenied(
                "unsupported peer operation".into(),
            )),
        }
    }
}

#[async_trait::async_trait]
impl ProviderCarrierInvoker for ModuleCarrierInvoker {
    async fn invoke_carrier_provider(
        &self,
        _: &ProviderCarrierRoute,
        _: &ProviderInvocation,
        _: Value,
    ) -> Result<Value, ProviderError> {
        // Peer v1.1 has no remote provider RPC. A local op cannot stand in for one.
        Err(unavailable("peer v1.1 does not support provider_invoke"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use elastos_runtime::provider::CapsuleProvider;

    #[tokio::test]
    async fn carrier_module_registers_only_one_peer_and_keeps_community_off() -> anyhow::Result<()>
    {
        let isolated = tempfile::tempdir()?;
        check_module_start(isolated.path()).await?;
        let granted = crate::collaboration_startup::tests::home_with_conversation_grant();
        check_module_start(granted.path()).await
    }

    async fn check_module_start(data: &Path) -> anyhow::Result<()> {
        use crate::collaboration_startup as community;
        let configuration = community::load_and_accept_collaboration_startup_configuration(data)?;
        let device = elastos_identity::load_or_create_device_key(data)?;
        std::fs::write(data.join("config.toml"), r#"carrier_module = "selected""#)?;
        let registry = Arc::new(ProviderRegistry::new());
        let replies = br#"{"status":"ok","data":{"node_id":"stub"}}
{"status":"ok","data":{"ticket":"stub"}}
"#;
        let bridge = Arc::new(ProviderBridge::from_io(&replies[..], tokio::io::sink()));
        let peer = Arc::new(CapsuleProvider::with_scheme(bridge.clone(), "peer"));
        let mut called = false;
        let builtin = async {
            called = true;
            registry.register_sub_provider("peer", peer.clone()).await?;
            registry
                .register_sub_provider("availability", peer.clone())
                .await?;
            community::start_collaboration_runtime_service(
                data,
                elastos_identity::derive_did(&device).0,
                configuration,
                None,
                registry.clone(),
                None,
            )
            .await?;
            Ok(())
        };
        let module = async |cid: String| {
            assert_eq!(cid, "selected");
            Ok(bridge)
        };
        start_with(data, &registry, &device, module, builtin).await?;
        assert!(!called);
        assert_eq!(registry.sub_provider_schemes().await, ["peer"]);
        assert!(registry.carrier_invoker_registered().await);
        let err = registry
            .register_sub_provider("peer", peer)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already registered"));
        let status = registry
            .send_runtime_provider_target_raw("collaboration.link.status", &json!({"op":"status"}))
            .await?;
        assert_eq!(status["carrier_plane"], "module");
        let send = async |op: &str| registry.send_raw("peer", &json!({"op":op})).await;
        assert!(send("provider_invoke").await.is_err());
        assert_eq!(send("get_ticket").await?["data"]["ticket"], "stub");
        assert_eq!(status["collaboration_service"], false);
        let detail = status["detail"].as_str().unwrap();
        assert!(detail.contains("Community is off"));
        std::fs::write(data.join("config.toml"), "")?;
        start(
            data,
            &Arc::new(ProviderRegistry::new()),
            &device,
            None,
            async {
                called = true;
                Ok(())
            },
        )
        .await?;
        assert!(called);
        Ok(())
    }

    #[tokio::test]
    async fn carrier_module_identity_is_stable_per_home_and_bundle() -> anyhow::Result<()> {
        async fn init_key(data: &Path, cid: &str) -> anyhow::Result<Vec<u8>> {
            use tokio::io::AsyncBufReadExt;
            std::fs::write(
                data.join("config.toml"),
                format!("carrier_module = {cid:?}"),
            )?;
            let (child, writer) = tokio::io::duplex(512);
            let reply = &br#"{"status":"ok","data":{"node_id":"stub"}}
"#[..];
            let registry = Arc::new(ProviderRegistry::new());
            let module =
                async move |_: String| Ok(Arc::new(ProviderBridge::from_io(reply, writer)));
            let device = elastos_identity::load_or_create_device_key(data)?;
            start_with(data, &registry, &device, module, async {
                panic!("unexpected built-in")
            })
            .await?;
            let mut line = String::new();
            tokio::io::BufReader::new(child)
                .read_line(&mut line)
                .await?;
            let request: Value = serde_json::from_str(&line)?;
            assert_eq!(request["op"], "init_node");
            let key = hex::decode(request["secret_key"].as_str().unwrap())?;
            assert_eq!(key.len(), 32);
            Ok(key)
        }

        let home = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let key = init_key(home.path(), "first").await?;
        assert!(key == init_key(home.path(), "first").await?);
        assert!(key != init_key(home.path(), "second").await?);
        assert!(key != init_key(other.path(), "first").await?);
        let device = elastos_identity::load_or_create_device_key(home.path())?;
        assert!(key != *device);
        assert!(key != elastos_identity::derive_did(&device).0.to_bytes());
        Ok(())
    }

    #[tokio::test]
    async fn carrier_module_exit_withdraws_only_its_own_routes() -> anyhow::Result<()> {
        let registry = Arc::new(ProviderRegistry::new());
        let module = || {
            Arc::new(ModuleCarrierInvoker(Arc::new(ProviderBridge::from_io(
                tokio::io::empty(),
                tokio::io::sink(),
            ))))
        };
        let current = module();
        registry
            .register_sub_provider("peer", current.clone())
            .await?;
        registry.set_carrier_invoker(current.clone()).await;
        let (sender, exit) = tokio::sync::watch::channel(None);
        sender.send(Some(1))?;
        let old = module();
        watch_exit(
            exit.clone(),
            Arc::downgrade(&registry),
            Arc::downgrade(&old),
        )
        .await;
        assert_eq!(registry.sub_provider_schemes().await, ["peer"]);
        assert!(registry.carrier_invoker_registered().await);
        watch_exit(exit, Arc::downgrade(&registry), Arc::downgrade(&current)).await;
        assert!(registry.sub_provider_schemes().await.is_empty());
        assert!(!registry.carrier_invoker_registered().await);
        Ok(())
    }

    #[tokio::test]
    async fn carrier_module_shutdown_reaches_the_child() -> anyhow::Result<()> {
        use tokio::io::AsyncReadExt;
        let (mut child, writer) = tokio::io::duplex(512);
        let reply = &b"{\"status\":\"ok\"}\n"[..];
        let module = ModuleCarrierInvoker(Arc::new(ProviderBridge::from_io(reply, writer)));
        let registry = ProviderRegistry::new();
        registry
            .register_sub_provider("peer", Arc::new(module))
            .await?;
        registry.unregister_sub_provider("peer").await?;
        let mut sent = String::new();
        child.read_to_string(&mut sent).await?;
        assert_eq!(sent.trim(), r#"{"op":"shutdown"}"#);
        Ok(())
    }
}
