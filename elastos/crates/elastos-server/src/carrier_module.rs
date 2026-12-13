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
    sync::Arc,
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
async fn admission_runtime(data: &Path) -> anyhow::Result<Runtime> {
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(config_file::read(data)?).try_into()?;
    let storage = elastos_storage::providers::LocalFSProvider::new(data.join("storage")).await?;
    let runtime = Runtime::with_providers_and_component(Arc::new(storage), vec![], None);
    runtime
        .configure_home_capsule_admission(data, &config.trusted_keys.unwrap_or_default(), false)
        .await?;
    Ok(runtime)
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
        let runtime = admission_runtime(data).await?;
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
        &owned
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
    registry: &ProviderRegistry,
    runtime: Option<&Runtime>,
    builtin: impl Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let module = async |cid: String| launch(runtime, data, &cid).await;
    start_with(data, registry, module, builtin).await
}

async fn start_with(
    data: &Path,
    registry: &ProviderRegistry,
    module: impl AsyncFnOnce(String) -> anyhow::Result<Arc<ProviderBridge>>,
    builtin: impl Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    let Some(cid) = configured(data).map_err(unavailable)? else {
        return builtin.await;
    };
    let bridge = module(cid).await.map_err(unavailable)?;
    let reply = bridge
        .send_raw(&json!({"op":"init_node", "secret_key":""}))
        .await
        .map_err(unavailable)?;
    if reply["status"] != "ok" || reply["data"]["node_id"].as_str().is_none_or(str::is_empty) {
        return Err(unavailable("init_node failed").into());
    }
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
    registry.set_carrier_invoker(invoker).await;
    tracing::warn!("Community and Chat are off while the Carrier module is active.");
    Ok(())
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
    async fn carrier_module_stands_the_builtin_carrier_down() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        std::fs::write(data.join("config.toml"), r#"carrier_module = "selected""#)?;
        let registry = ProviderRegistry::new();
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
            Ok(())
        };
        let module = async |cid: String| {
            assert_eq!(cid, "selected");
            Ok(bridge)
        };
        start_with(data, &registry, module, builtin).await?;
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
        start(data, &ProviderRegistry::new(), None, async {
            called = true;
            Ok(())
        })
        .await?;
        assert!(called);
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
