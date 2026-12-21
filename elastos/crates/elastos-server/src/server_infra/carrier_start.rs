//! Carrier startup shared by the CLI and managed Runtime.
use elastos_runtime::provider;
use std::{path::Path, sync::Arc};

/// Start the Carrier node and wire it as the registry's provider invoker, so
/// inbound `provider_invoke` frames dispatch into this registry and outbound
/// invocations can route over Carrier.
pub(super) async fn start_owned_carrier_plane(
    provider_registry: &Arc<provider::ProviderRegistry>,
    signing_key: &ed25519_dalek::SigningKey,
    did: &str,
    data_dir: &Path,
    bind_addr: Option<std::net::SocketAddr>,
    community_bootstrap_node_ids: &[String],
) -> anyhow::Result<(
    elastos_server::carrier::CarrierNode,
    Arc<dyn provider::ProviderCarrierInvoker>,
)> {
    let carrier_node = elastos_server::carrier::start_carrier_node_with_registry_bound(
        signing_key,
        did,
        data_dir.to_path_buf(),
        Some(Arc::downgrade(provider_registry)),
        bind_addr,
        community_bootstrap_node_ids,
    )
    .await?;
    let invoker: Arc<dyn provider::ProviderCarrierInvoker> = Arc::new(
        elastos_server::carrier::CarrierProviderInvoker::with_carrier_node_and_registry(
            &carrier_node,
            Arc::downgrade(provider_registry),
        ),
    );
    provider_registry.set_carrier_invoker(invoker.clone()).await;
    Ok((carrier_node, invoker))
}

pub(super) fn carrier_peer_attestation_exchange_config_from_env() -> Option<serde_json::Value> {
    if let Ok(raw) = std::env::var("ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_CONFIG") {
        match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(value) => return Some(value),
            Err(err) => {
                tracing::warn!(
                    "Ignoring invalid ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_CONFIG JSON: {}",
                    err
                );
                return None;
            }
        }
    }

    let url = std::env::var("ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_URL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())?;
    let mut config = serde_json::json!({ "url": url });
    if let Ok(value) = std::env::var("ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_AUTHORIZATION") {
        let value = value.trim();
        if !value.is_empty() {
            config["authorization"] = serde_json::Value::String(value.to_string());
        }
    }
    if let Ok(value) = std::env::var("ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_TIMEOUT_SECS") {
        if let Ok(timeout_secs) = value.trim().parse::<u64>() {
            config["timeout_secs"] = serde_json::Value::from(timeout_secs);
        }
    }
    Some(config)
}
