use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use elastos_identity::DidSigner;
use elastos_runtime::capability::CapabilityManager;
use elastos_runtime::provider::{Provider, ProviderRegistry};

use super::{collaboration_startup, library, local_apps};

/// Carrier must wait for the publication check. Community then uses that
/// same Carrier. Accept a future so the gateway test can supply local gossip.
pub(crate) async fn setup_home_services<Signer: Into<DidSigner>>(
    data_dir: &Path,
    configuration: collaboration_startup::CollaborationStartupConfiguration,
    start_carrier: impl Future<Output = anyhow::Result<(Signer, Option<Arc<dyn Provider>>)>>,
    provider_registry: Arc<ProviderRegistry>,
    capability_manager: Option<Arc<CapabilityManager>>,
) -> anyhow::Result<Option<collaboration_startup::CollaborationRuntimeService>> {
    // Peers are served only CIDs an active publication lists: bring that
    // index in line with the publish records before Carrier answers anyone.
    // The reconcile loads auth state, which creates ElastOS/System/Auth.
    if local_apps::refusal_leaves_elastos_unmade(data_dir) {
        tracing::info!(
            "published CID reconcile stays stopped while a refused prepare left ElastOS unmade"
        );
    } else {
        let index_dir = data_dir.to_path_buf();
        if let Err(e) =
            tokio::task::spawn_blocking(move || library::reconcile_published_cids(&index_dir)).await
        {
            tracing::warn!("Published CID index reconcile failed: {}", e);
        }
        #[cfg(unix)]
        library::release_leftover_copies(data_dir, &provider_registry);
    }

    let (signing_key, carrier) = start_carrier.await?;
    tracing::info!("collaboration startup: entering configured collaboration setup");
    collaboration_startup::start_collaboration_runtime_service(
        data_dir,
        signing_key,
        configuration,
        carrier,
        provider_registry,
        capability_manager,
    )
    .await
}
