use std::fs;

use serde::{Deserialize, Serialize};

use elastos_runtime::provider::{BridgeProviderConfig, ProviderBridge};
use elastos_server::sources::default_data_dir;

use crate::WebspaceCommand;

#[derive(Debug, Deserialize, Serialize)]
struct WebSpaceHandle {
    moniker: String,
    handle_uri: String,
    namespace_uri: Option<String>,
    target_uri: Option<String>,
    resolver_state: String,
    resolver: String,
    cache_policy: String,
    sync_policy: String,
    readonly: bool,
    kind: String,
    traversable: bool,
    object_id: String,
    head_id: String,
    cache_state: String,
    sync_state: String,
    description: String,
    forked_from: Option<String>,
    next_step: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct DirEntry {
    name: String,
    is_file: bool,
    is_dir: bool,
    size: u64,
    #[serde(default)]
    resolver: Option<String>,
    #[serde(default)]
    cache_policy: Option<String>,
    #[serde(default)]
    sync_policy: Option<String>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    head_id: Option<String>,
    #[serde(default)]
    cache_state: Option<String>,
    #[serde(default)]
    sync_state: Option<String>,
    #[serde(default)]
    target_uri: Option<String>,
    #[serde(default)]
    readonly: Option<bool>,
}

#[derive(Debug, Deserialize, Serialize)]
struct WebSpaceMount {
    moniker: String,
    target_uri: String,
    namespace_uri: Option<String>,
    resolver: String,
    readonly: bool,
    cache_policy: String,
    sync_policy: String,
    description: String,
    #[serde(default)]
    forked_from: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct WebSpaceMounts {
    schema: String,
    mounts: Vec<WebSpaceHandle>,
    user_mounts: Vec<WebSpaceMount>,
}

#[derive(Debug, Deserialize, Serialize)]
struct WebSpaceAdapterTable {
    schema: String,
    builtin: serde_json::Value,
    adapters: Vec<serde_json::Value>,
    configured_adapter_count: usize,
    connected_adapter_count: usize,
    #[serde(default)]
    checked_adapter_count: usize,
    note: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct WebSpaceIndexInput {
    path: String,
    kind: String,
    #[serde(default)]
    target_uri: Option<String>,
    #[serde(default)]
    resolver_state: Option<String>,
    #[serde(default)]
    readonly: Option<bool>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct WebSpaceHead {
    handle_uri: String,
    target_uri: Option<String>,
    moniker: String,
    resolver: String,
    object_id: String,
    head_id: String,
    revision: String,
    readonly: bool,
    cache_policy: String,
    sync_policy: String,
    cache_state: String,
    sync_state: String,
    forked_from: Option<String>,
    created_at: u64,
    updated_at: u64,
    last_cached_at: Option<u64>,
    last_synced_at: Option<u64>,
    dirty: bool,
    status: String,
}

struct WebSpaceBridge {
    bridge: ProviderBridge,
}

impl WebSpaceBridge {
    async fn resolve(&self, target: &str) -> anyhow::Result<WebSpaceHandle> {
        let mut request = serde_json::json!({
            "op": "resolve",
        });
        if is_handle_path(target) {
            request["path"] = serde_json::Value::String(rooted_webspace_path(target));
        } else {
            request["moniker"] = serde_json::Value::String(target.to_string());
        }
        let resp = self
            .bridge
            .send_raw(&request)
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider resolve error: {}", e))?;
        parse_webspace_handle_response(resp, "resolve")
    }

    async fn list(&self, path: Option<&str>) -> anyhow::Result<Vec<DirEntry>> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "list",
                "path": path.map(rooted_webspace_path).unwrap_or_else(|| "localhost://WebSpaces".to_string()),
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider list error: {}", e))?;
        parse_webspace_list_response(resp, "list")
    }

    async fn mounts(&self) -> anyhow::Result<WebSpaceMounts> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "mounts",
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider mounts error: {}", e))?;
        parse_webspace_mounts_response(resp, "mounts")
    }

    async fn adapters(&self) -> anyhow::Result<WebSpaceAdapterTable> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "adapters",
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider adapters error: {}", e))?;
        serde_json::from_value(parse_webspace_value_response(resp, "adapters")?).map_err(|e| {
            anyhow::anyhow!(
                say!("cli.invalid_webspace_provider_adapters_response"),
                value = e
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn register_adapter(
        &self,
        resolver: String,
        label: Option<String>,
        endpoint_uri: Option<String>,
        provider: Option<String>,
        state: Option<String>,
        capabilities: Vec<String>,
        mutable_default: bool,
        description: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "register_adapter",
                "resolver": resolver,
                "label": label,
                "endpoint_uri": endpoint_uri,
                "provider": provider,
                "state": state,
                "capabilities": capabilities,
                "readonly_default": !mutable_default,
                "description": description,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider register_adapter error: {}", e))?;
        parse_webspace_value_response(resp, "register_adapter")
    }

    async fn unregister_adapter(&self, resolver: String) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "unregister_adapter",
                "resolver": resolver,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider unregister_adapter error: {}", e))?;
        parse_webspace_value_response(resp, "unregister_adapter")
    }

    async fn check_adapter(
        &self,
        resolver: String,
        result: Option<String>,
        state: Option<String>,
        error_code: Option<String>,
        capabilities: Vec<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "check_adapter",
                "resolver": resolver,
                "result": result,
                "state": state,
                "error_code": error_code,
                "capabilities": capabilities,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider check_adapter error: {}", e))?;
        parse_webspace_value_response(resp, "check_adapter")
    }

    async fn health(&self, moniker: Option<String>) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "health",
                "moniker": moniker,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider health error: {}", e))?;
        parse_webspace_value_response(resp, "health")
    }

    #[allow(clippy::too_many_arguments)]
    async fn mount(
        &self,
        moniker: String,
        target_uri: String,
        namespace_uri: Option<String>,
        resolver: Option<String>,
        description: Option<String>,
        mutable: bool,
        cache_policy: Option<String>,
        sync_policy: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "mount",
                "moniker": moniker,
                "target_uri": target_uri,
                "namespace_uri": namespace_uri,
                "resolver": resolver,
                "description": description,
                "readonly": !mutable,
                "cache_policy": cache_policy,
                "sync_policy": sync_policy,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider mount error: {}", e))?;
        parse_webspace_value_response(resp, "mount")
    }

    async fn unmount(&self, moniker: String) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "unmount",
                "moniker": moniker,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider unmount error: {}", e))?;
        parse_webspace_value_response(resp, "unmount")
    }

    async fn index(
        &self,
        moniker: String,
        entries: Vec<WebSpaceIndexInput>,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "index",
                "moniker": moniker,
                "entries": entries,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider index error: {}", e))?;
        parse_webspace_value_response(resp, "index")
    }

    async fn refresh(
        &self,
        target: String,
        entries: Option<Vec<WebSpaceIndexInput>>,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "refresh",
                "path": rooted_webspace_path(&target),
                "entries": entries,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider refresh error: {}", e))?;
        parse_webspace_value_response(resp, "refresh")
    }

    async fn head(&self, target: &str) -> anyhow::Result<WebSpaceHead> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "head",
                "path": rooted_webspace_path(target),
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider head error: {}", e))?;
        serde_json::from_value(parse_webspace_value_response(resp, "head")?).map_err(|e| {
            anyhow::anyhow!(
                say!("cli.invalid_webspace_provider_head_response_value"),
                value = e
            )
        })
    }

    async fn cache(&self, target: &str) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "cache",
                "path": rooted_webspace_path(target),
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider cache error: {}", e))?;
        parse_webspace_value_response(resp, "cache")
    }

    async fn cache_status(&self, target: &str) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "cache_status",
                "path": rooted_webspace_path(target),
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider cache_status error: {}", e))?;
        parse_webspace_value_response(resp, "cache_status")
    }

    async fn sync(&self, target: &str) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "sync",
                "path": rooted_webspace_path(target),
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider sync error: {}", e))?;
        parse_webspace_value_response(resp, "sync")
    }

    async fn sync_status(&self, target: &str) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "sync_status",
                "path": rooted_webspace_path(target),
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider sync_status error: {}", e))?;
        parse_webspace_value_response(resp, "sync_status")
    }

    #[allow(clippy::too_many_arguments)]
    async fn fork(
        &self,
        source: String,
        moniker: String,
        target_uri: Option<String>,
        resolver: Option<String>,
        description: Option<String>,
        readonly: bool,
        cache_policy: Option<String>,
        sync_policy: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let resp = self
            .bridge
            .send_raw(&serde_json::json!({
                "op": "fork",
                "source_uri": rooted_webspace_path(&source),
                "moniker": moniker,
                "target_uri": target_uri,
                "resolver": resolver,
                "description": description,
                "readonly": readonly,
                "cache_policy": cache_policy,
                "sync_policy": sync_policy,
                "token": "",
            }))
            .await
            .map_err(|e| anyhow::anyhow!("webspace-provider fork error: {}", e))?;
        parse_webspace_value_response(resp, "fork")
    }

    async fn shutdown(&self) -> anyhow::Result<()> {
        self.bridge
            .send_raw(&serde_json::json!({ "op": "shutdown" }))
            .await
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("webspace-provider shutdown failed: {}", e))
    }
}

pub(crate) async fn run(cmd: WebspaceCommand) -> anyhow::Result<()> {
    let bridge = spawn_webspace_bridge().await?;

    let result = match cmd {
        // The program starts this family without the bridge.
        WebspaceCommand::Built(cmd) => crate::webspace_built_cmd::run(cmd).await,
        WebspaceCommand::Mounts { json } => {
            let mounts = bridge.mounts().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&mounts)?);
            } else {
                tell!("cli.webspace_mounts");
                for handle in mounts.mounts {
                    tell!(
                        "cli.moniker_target_uri_resolver_cache_cache",
                        moniker = handle.moniker,
                        target_uri = handle
                            .target_uri
                            .as_deref()
                            .unwrap_or(told!("cli.resolver_owned")),
                        resolver = handle.resolver,
                        cache_policy = handle.cache_policy,
                        sync_policy = handle.sync_policy
                    );
                }
                if mounts.user_mounts.is_empty() {
                    tell!("cli.persistent_custom_mounts_none");
                } else {
                    tell!(
                        "cli.persistent_custom_mounts_user_mounts",
                        user_mounts = mounts.user_mounts.len()
                    );
                }
            }
            Ok(())
        }
        WebspaceCommand::Adapters { json } => {
            let adapters = bridge.adapters().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&adapters)?);
            } else {
                tell!("cli.webspace_adapters");
                tell!(
                    "cli.builtin_state",
                    state = adapters
                        .builtin
                        .get("state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.connected"))
                );
                for adapter in &adapters.adapters {
                    println!(
                        "  - {} [{}]{}{}{}",
                        adapter
                            .get("resolver")
                            .and_then(|value| value.as_str())
                            .unwrap_or(told!("cli.unknown_2")),
                        adapter
                            .get("state")
                            .and_then(|value| value.as_str())
                            .unwrap_or(told!("cli.unknown")),
                        adapter
                            .get("health")
                            .and_then(|value| value.get("status"))
                            .and_then(|value| value.as_str())
                            .map(|health| format!(" health={health}"))
                            .unwrap_or_default(),
                        adapter
                            .get("provider")
                            .and_then(|value| value.as_str())
                            .map(|provider| format!(" provider={provider}"))
                            .unwrap_or_default(),
                        adapter
                            .get("endpoint_uri")
                            .and_then(|value| value.as_str())
                            .map(|endpoint| format!(" endpoint={endpoint}"))
                            .unwrap_or_default()
                    );
                }
                tell!(
                    "cli.configured_external_adapters_configured",
                    configured_adapter_count = adapters.configured_adapter_count,
                    connected_adapter_count = adapters.connected_adapter_count
                );
                tell!(
                    "cli.checked_external_adapters_checked_adapter",
                    checked_adapter_count = adapters.checked_adapter_count
                );
                if let Some(note) = adapters.note.as_deref() {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::RegisterAdapter(crate::RegisterAdapterArgs {
            resolver,
            label,
            endpoint_uri,
            provider,
            state,
            capabilities,
            mutable_default,
            description,
            json,
        }) => {
            let receipt = bridge
                .register_adapter(
                    resolver,
                    label,
                    endpoint_uri,
                    provider,
                    state,
                    capabilities,
                    mutable_default,
                    description,
                )
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                let adapter = receipt.get("adapter").unwrap_or(&serde_json::Value::Null);
                tell!(
                    "cli.registered_adapter_resolver_state",
                    resolver = adapter
                        .get("resolver")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2")),
                    state = adapter
                        .get("state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown"))
                );
                if let Some(endpoint) = adapter.get("endpoint_uri").and_then(|value| value.as_str())
                {
                    tell!("cli.endpoint_endpoint", endpoint = endpoint);
                }
            }
            Ok(())
        }
        WebspaceCommand::UnregisterAdapter { resolver, json } => {
            let receipt = bridge.unregister_adapter(resolver).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                let adapter = receipt.get("adapter").unwrap_or(&serde_json::Value::Null);
                tell!(
                    "cli.unregistered_adapter_resolver",
                    resolver = adapter
                        .get("resolver")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2"))
                );
            }
            Ok(())
        }
        WebspaceCommand::CheckAdapter(crate::CheckAdapterArgs {
            resolver,
            result,
            state,
            error_code,
            capabilities,
            json,
        }) => {
            let receipt = bridge
                .check_adapter(resolver, result, state, error_code, capabilities)
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                let adapter = receipt.get("adapter").unwrap_or(&serde_json::Value::Null);
                let health = adapter.get("health").unwrap_or(&serde_json::Value::Null);
                tell!(
                    "cli.checked_adapter_resolver_state_health_status",
                    resolver = adapter
                        .get("resolver")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2")),
                    state = adapter
                        .get("state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown")),
                    status = health
                        .get("status")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown"))
                );
                if let Some(next) = health.get("next").and_then(|value| value.as_str()) {
                    tell!("cli.next_next", next = next);
                }
                if let Some(note) = receipt.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::Health { moniker, json } => {
            let report = bridge.health(moniker).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                tell!(
                    "cli.webspace_health_state",
                    state = report
                        .get("state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown"))
                );
                tell!(
                    "cli.mounts_mount_count_dirty_heads_dirty_head",
                    mount_count = report
                        .get("mount_count")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    dirty_head_count = report
                        .get("dirty_head_count")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    live_adapter_count = report
                        .get("live_adapter_count")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0)
                );
                for mount in report
                    .get("mounts")
                    .and_then(|value| value.as_array())
                    .into_iter()
                    .flatten()
                {
                    tell!(
                        "cli.moniker_state_resolver_resolver_adapter",
                        moniker = mount
                            .get("moniker")
                            .and_then(|value| value.as_str())
                            .unwrap_or(told!("cli.unknown_2")),
                        state = mount
                            .get("state")
                            .and_then(|value| value.as_str())
                            .unwrap_or(told!("cli.unknown")),
                        resolver = mount
                            .get("resolver")
                            .and_then(|value| value.as_str())
                            .unwrap_or(told!("cli.unknown")),
                        adapter_state = mount
                            .get("adapter_state")
                            .and_then(|value| value.as_str())
                            .unwrap_or(told!("cli.unknown"))
                    );
                }
                if let Some(note) = report.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::Mount(crate::MountArgs {
            moniker,
            target_uri,
            namespace_uri,
            resolver,
            description,
            mutable,
            cache_policy,
            sync_policy,
            json,
        }) => {
            crate::webspace_built_cmd::check_name_is_free(&moniker)?;
            let receipt = bridge
                .mount(
                    moniker,
                    target_uri,
                    namespace_uri,
                    resolver,
                    description,
                    mutable,
                    cache_policy,
                    sync_policy,
                )
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                let mount = receipt.get("mount").unwrap_or(&serde_json::Value::Null);
                tell!(
                    "cli.mounted_moniker_target_uri",
                    moniker = mount
                        .get("moniker")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2")),
                    target_uri = mount
                        .get("target_uri")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2"))
                );
            }
            Ok(())
        }
        WebspaceCommand::Unmount { moniker, json } => {
            let receipt = bridge.unmount(moniker).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                let mount = receipt.get("mount").unwrap_or(&serde_json::Value::Null);
                tell!(
                    "cli.unmounted_moniker",
                    moniker = mount
                        .get("moniker")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2"))
                );
            }
            Ok(())
        }
        WebspaceCommand::Index {
            moniker,
            entries_json,
            json,
        } => {
            let bytes = fs::read(&entries_json).map_err(|err| {
                anyhow::anyhow!(
                    "failed to read WebSpace index file {}: {}",
                    entries_json.display(),
                    err
                )
            })?;
            let entries: Vec<WebSpaceIndexInput> =
                serde_json::from_slice(&bytes).map_err(|err| {
                    anyhow::anyhow!(
                        "invalid WebSpace index file {}: {}",
                        entries_json.display(),
                        err
                    )
                })?;
            let receipt = bridge.index(moniker, entries).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                tell!(
                    "cli.indexed_entry_count_entries_for_moniker",
                    entry_count = receipt
                        .get("entry_count")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    moniker = receipt
                        .get("moniker")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_2"))
                );
            }
            Ok(())
        }
        WebspaceCommand::Refresh {
            target,
            entries_json,
            json,
        } => {
            let entries = if let Some(entries_json) = entries_json {
                let bytes = fs::read(&entries_json).map_err(|err| {
                    anyhow::anyhow!(
                        "failed to read WebSpace index file {}: {}",
                        entries_json.display(),
                        err
                    )
                })?;
                Some(
                    serde_json::from_slice::<Vec<WebSpaceIndexInput>>(&bytes).map_err(|err| {
                        anyhow::anyhow!(
                            "invalid WebSpace index file {}: {}",
                            entries_json.display(),
                            err
                        )
                    })?,
                )
            } else {
                None
            };
            let receipt = bridge.refresh(target, entries).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                tell!(
                    "cli.refreshed_handle_uri",
                    handle_uri = receipt
                        .get("handle_uri")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_handle"))
                );
                if let Some(count) = receipt
                    .get("index_entry_count")
                    .and_then(|value| value.as_u64())
                {
                    tell!("cli.index_entries_count", count = count);
                }
                if let Some(note) = receipt.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::Resolve { target, json } => {
            let handle = bridge.resolve(&target).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&handle)?);
            } else {
                tell!("cli.webspace_moniker", moniker = handle.moniker);
                tell!("cli.handle_handle_uri", handle_uri = handle.handle_uri);
                tell!("cli.meta_handle", handle = meta_uri(&handle));
                tell!(
                    "cli.namespace_namespace_uri",
                    namespace_uri = handle
                        .namespace_uri
                        .as_deref()
                        .unwrap_or(told!("cli.not_mapped"))
                );
                tell!(
                    "cli.state_resolver_state",
                    resolver_state = handle.resolver_state
                );
                tell!("cli.resolver_resolver", resolver = handle.resolver);
                tell!("cli.cache_cache_policy", cache_policy = handle.cache_policy);
                tell!(
                    "cli.cachestate_cache_state",
                    cache_state = handle.cache_state
                );
                tell!("cli.sync_sync_policy", sync_policy = handle.sync_policy);
                tell!("cli.syncstate_sync_state", sync_state = handle.sync_state);
                tell!("cli.object_object_id", object_id = handle.object_id);
                tell!("cli.head_head_id", head_id = handle.head_id);
                tell!("cli.kind_kind", kind = handle.kind);
                tell!(
                    "cli.contract_traversable",
                    traversable = if handle.traversable {
                        told!("cli.resolver_owned_folder_handle")
                    } else {
                        told!("cli.typed_file_endpoint")
                    }
                );
                tell!(
                    "cli.target_target_uri",
                    target_uri = handle
                        .target_uri
                        .as_deref()
                        .unwrap_or(told!("cli.resolver_owned"))
                );
                tell!(
                    "cli.readonly_readonly",
                    readonly = if handle.readonly {
                        told!("cli.yes")
                    } else {
                        told!("cli.no")
                    }
                );
                tell!(
                    "cli.traverse_traversable",
                    traversable = if handle.traversable {
                        told!("cli.yes")
                    } else {
                        told!("cli.no")
                    }
                );
                tell!("cli.about_description", description = handle.description);
                if let Some(next_step) = handle.next_step.as_deref() {
                    tell!("cli.next_next_step", next_step = next_step);
                }
            }
            Ok(())
        }
        WebspaceCommand::Head { target, json } => {
            let head = bridge.head(&target).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&head)?);
            } else {
                tell!("cli.handle_handle_uri", handle_uri = head.handle_uri);
                tell!("cli.object_object_id", object_id = head.object_id);
                tell!("cli.head_head_id", head_id = head.head_id);
                tell!("cli.revision_revision", revision = head.revision);
                tell!("cli.resolver_resolver", resolver = head.resolver);
                tell!(
                    "cli.cache_cache_policy_cache_state",
                    cache_policy = head.cache_policy,
                    cache_state = head.cache_state
                );
                tell!(
                    "cli.sync_sync_policy_sync_state",
                    sync_policy = head.sync_policy,
                    sync_state = head.sync_state
                );
                tell!(
                    "cli.dirty_dirty",
                    dirty = if head.dirty {
                        told!("cli.yes")
                    } else {
                        told!("cli.no")
                    }
                );
                tell!("cli.status_status_2", status = head.status);
                if let Some(target_uri) = head.target_uri.as_deref() {
                    tell!("cli.target_target_uri", target_uri = target_uri);
                }
                if let Some(forked_from) = head.forked_from.as_deref() {
                    println!("ForkedFrom:{forked_from}");
                }
            }
            Ok(())
        }
        WebspaceCommand::Cache { target, json } => {
            let receipt = bridge.cache(&target).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                tell!(
                    "cli.cached_metadata_for_handle_uri",
                    handle_uri = receipt
                        .get("handle_uri")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_handle"))
                );
                if let Some(note) = receipt.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::CacheStatus { target, json } => {
            let status = bridge.cache_status(&target).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                tell!(
                    "cli.cache_policy_state",
                    policy = status
                        .get("policy")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown")),
                    state = status
                        .get("state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown"))
                );
                tell!(
                    "cli.content_cached_the_false",
                    the_false = status
                        .get("content_cached")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
                );
                if let Some(note) = status.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::Sync { target, json } => {
            let receipt = bridge.sync(&target).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                tell!(
                    "cli.synced_metadata_for_handle_uri",
                    handle_uri = receipt
                        .get("handle_uri")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_handle"))
                );
                if let Some(note) = receipt.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::SyncStatus { target, json } => {
            let status = bridge.sync_status(&target).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                tell!(
                    "cli.sync_policy_state",
                    policy = status
                        .get("policy")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown")),
                    state = status
                        .get("state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown"))
                );
                tell!(
                    "cli.dirty_the_false",
                    the_false = status
                        .get("dirty")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
                );
                if let Some(note) = status.get("note").and_then(|value| value.as_str()) {
                    tell!("cli.note_note_3", note = note);
                }
            }
            Ok(())
        }
        WebspaceCommand::Fork(crate::ForkArgs {
            source,
            moniker,
            target_uri,
            resolver,
            description,
            readonly,
            cache_policy,
            sync_policy,
            json,
        }) => {
            let receipt = bridge
                .fork(
                    source,
                    moniker,
                    target_uri,
                    resolver,
                    description,
                    readonly,
                    cache_policy,
                    sync_policy,
                )
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                let mount = receipt.get("mount").unwrap_or(&serde_json::Value::Null);
                let head = receipt.get("head").unwrap_or(&serde_json::Value::Null);
                tell!(
                    "cli.forked_forked_from_moniker",
                    forked_from = mount
                        .get("forked_from")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_source")),
                    moniker = mount
                        .get("moniker")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_mount"))
                );
                tell!(
                    "cli.head_head_id_sync_state",
                    head_id = head
                        .get("head_id")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown_head")),
                    sync_state = head
                        .get("sync_state")
                        .and_then(|value| value.as_str())
                        .unwrap_or(told!("cli.unknown"))
                );
                if let Some(next_step) = receipt.get("next_step").and_then(|value| value.as_str()) {
                    tell!("cli.next_next_step_2", next_step = next_step);
                }
            }
            Ok(())
        }
        WebspaceCommand::List { path, json } => {
            let entries = bridge.list(path.as_deref()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                tell!("cli.no_entries");
            } else {
                println!(
                    "{}:",
                    path.as_deref()
                        .map(rooted_webspace_path)
                        .unwrap_or_else(|| "localhost://WebSpaces".to_string())
                );
                for entry in entries {
                    let kind = if entry.is_dir {
                        "dir"
                    } else if entry.is_file {
                        "file"
                    } else {
                        "entry"
                    };
                    println!(
                        "  - [{}] {}{}{}",
                        kind,
                        entry.name,
                        entry
                            .target_uri
                            .as_deref()
                            .map(|target| format!(" -> {target}"))
                            .unwrap_or_default(),
                        entry
                            .cache_state
                            .as_deref()
                            .map(|state| format!(" [{state}]"))
                            .unwrap_or_default()
                    );
                }
            }
            Ok(())
        }
    };

    let _ = bridge.shutdown().await;
    result
}

async fn spawn_webspace_bridge() -> anyhow::Result<WebSpaceBridge> {
    let binary = resolve_webspace_provider_binary()?;
    let config = BridgeProviderConfig {
        base_path: default_data_dir().to_string_lossy().to_string(),
        read_only: false,
        ..BridgeProviderConfig::default()
    };
    let bridge = ProviderBridge::spawn_webspace(&binary, config)
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                say!("cli.failed_to_spawn_webspace_provider_value"),
                value = e
            )
        })?;
    Ok(WebSpaceBridge { bridge })
}

fn resolve_webspace_provider_binary() -> anyhow::Result<elastos_runtime::provider::CheckedExecutable>
{
    crate::resolve_verified_native_provider_binary("webspace-provider")?
        .ok_or_else(|| anyhow::anyhow!(say!("cli.webspace_provider_not_installed_run_first")))
}

fn parse_webspace_handle_response(
    resp: serde_json::Value,
    op: &str,
) -> anyhow::Result<WebSpaceHandle> {
    if let Some("error") = resp.get("status").and_then(|v| v.as_str()) {
        let code = resp
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown_error");
        let message = resp
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        anyhow::bail!("webspace-provider {} failed [{}]: {}", op, code, message);
    }

    serde_json::from_value(
        resp.get("data")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("webspace-provider {} response missing data", op))?,
    )
    .map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_webspace_provider_op_response_value"),
            op = op,
            value = e
        )
    })
}

fn parse_webspace_list_response(
    resp: serde_json::Value,
    op: &str,
) -> anyhow::Result<Vec<DirEntry>> {
    if let Some("error") = resp.get("status").and_then(|v| v.as_str()) {
        let code = resp
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown_error");
        let message = resp
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        anyhow::bail!("webspace-provider {} failed [{}]: {}", op, code, message);
    }

    serde_json::from_value(
        resp.get("data")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("webspace-provider {} response missing data", op))?,
    )
    .map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_webspace_provider_op_response_value"),
            op = op,
            value = e
        )
    })
}

fn parse_webspace_mounts_response(
    resp: serde_json::Value,
    op: &str,
) -> anyhow::Result<WebSpaceMounts> {
    serde_json::from_value(parse_webspace_value_response(resp, op)?).map_err(|e| {
        anyhow::anyhow!(
            say!("cli.invalid_webspace_provider_op_response_value"),
            op = op,
            value = e
        )
    })
}

fn parse_webspace_value_response(
    resp: serde_json::Value,
    op: &str,
) -> anyhow::Result<serde_json::Value> {
    if let Some("error") = resp.get("status").and_then(|v| v.as_str()) {
        let code = resp
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown_error");
        let message = resp
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        anyhow::bail!("webspace-provider {} failed [{}]: {}", op, code, message);
    }

    resp.get("data")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("webspace-provider {} response missing data", op))
}

fn is_handle_path(target: &str) -> bool {
    target.starts_with("localhost://") || target.contains('/')
}

fn rooted_webspace_path(target: &str) -> String {
    if target.starts_with("localhost://") {
        target.to_string()
    } else {
        format!("localhost://WebSpaces/{}", target.trim_matches('/'))
    }
}

fn meta_uri(handle: &WebSpaceHandle) -> String {
    format!("{}/_meta.json", handle.handle_uri.trim_end_matches('/'))
}
