//! Chain provider init config shared by server startup and both managed test targets.
use std::path::Path;

use elastos_runtime::provider;

pub(super) fn chain_provider_bridge_config_without_protected_network(
    runtime_operation_issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) -> provider::BridgeProviderConfig {
    #[cfg(all(test, unix))]
    super::managed_tests::observe_chain_issuer(runtime_operation_issuer);
    provider::BridgeProviderConfig {
        extra: serde_json::json!({
            "protected_content_runtime_issuer": format!(
                "0x{}",
                hex::encode(runtime_operation_issuer.as_bytes())
            )
        }),
        ..Default::default()
    }
}

pub(super) fn chain_provider_bridge_config(
    data_dir: &Path,
    runtime_operation_issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) -> anyhow::Result<provider::BridgeProviderConfig> {
    let protected_content_config =
        elastos_server::protected_content_runtime::load_runtime_protected_content_chain_provider_config(
            data_dir,
        )?;
    let mut config =
        chain_provider_bridge_config_without_protected_network(runtime_operation_issuer);
    if let Some(protected_content_config) = protected_content_config {
        config.extra["protected_content_network"] =
            protected_content_config.protected_content_network().clone();
    }
    Ok(config)
}

pub(super) fn chain_provider_protected_startup_config(
    data_dir: &Path,
    runtime_operation_issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) -> Option<provider::BridgeProviderConfig> {
    match chain_provider_bridge_config(data_dir, runtime_operation_issuer) {
        Ok(config) if config.extra.get("protected_content_network").is_some() => Some(config),
        Ok(_) => None,
        Err(_) => {
            tracing::warn!(
                "Protected-content Chain configuration is invalid; protected operations remain unavailable"
            );
            None
        }
    }
}
