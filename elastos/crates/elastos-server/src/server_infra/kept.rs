//! The helpers of a Home whose key keeper has the keys. The keeper is this same
//! program; it starts the helpers here and gives each its key. Home registers them
//! and asks them through the keeper.

use super::*;
use elastos_server::key_keeper::{helper_of, Helper, HelperStarts};
use zeroize::Zeroizing;

/// What the keeper does with this program's own helpers.
pub(crate) struct Starts;

impl HelperStarts for Starts {
    fn prepare_local_apps(&self, data_dir: &Path) -> anyhow::Result<()> {
        crate::localhost_file_migration::prepare_localhost_files(data_dir)
    }

    fn other_local_apps_marker(&self, data_dir: &Path) -> bool {
        crate::localhost_file_migration::localhost_marker_mismatches(data_dir)
    }

    fn bring_up_local_apps(
        &self,
        data_dir: &Path,
        device_key: &[u8; 32],
    ) -> Result<provider::BridgeProviderConfig, String> {
        use crate::localhost_file_migration::{localhost_bringup, LocalhostBringup as Bringup};
        match localhost_bringup(data_dir, device_key) {
            Bringup::Start(config) => Ok(config),
            Bringup::Refuse(sentence) => Err(sentence),
        }
    }

    fn start(
        &self,
        helper: Helper,
        data_dir: PathBuf,
        device_key: Zeroizing<[u8; 32]>,
        config: Option<provider::BridgeProviderConfig>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<Arc<provider::ProviderBridge>>> + Send>,
    > {
        Box::pin(async move {
            let missing = || anyhow::anyhow!("the helper is not installed");
            Ok(match helper {
                Helper::Did => {
                    let (_, confined) = spawn_did_provider(&data_dir, &device_key)
                        .await?
                        .ok_or_else(missing)?;
                    Arc::clone(confined.bridge())
                }
                Helper::Wallet => {
                    let (_, confined) = spawn_wallet_provider(&data_dir)
                        .await?
                        .ok_or_else(missing)?;
                    Arc::clone(confined.bridge())
                }
                Helper::Files => {
                    let (_, did) = elastos_identity::derive_did(&device_key);
                    let config = object_provider_bridge_config(&data_dir, &did)?;
                    spawn_installed(&data_dir, "object-provider", config).await?
                }
                Helper::LocalApps => {
                    let config = config.context("the local app files are not ready")?;
                    spawn_installed(&data_dir, "localhost-provider", config).await?
                }
            })
        })
    }
}

async fn spawn_installed(
    data_dir: &Path,
    name: &str,
    config: provider::BridgeProviderConfig,
) -> anyhow::Result<Arc<provider::ProviderBridge>> {
    let installed = binaries::resolve_verified_native_provider_binary(name)?
        .ok_or_else(|| anyhow::anyhow!("the helper is not installed"))?;
    Ok(spawn_allow_listed_provider(name, &installed, data_dir, config).await?)
}

/// This helper, when the keeper of this Home starts it. `None`: this process starts
/// it itself, as always without a keeper.
pub(super) async fn helper(
    data_dir: &Path,
    helper: Helper,
) -> Option<anyhow::Result<Arc<provider::ProviderBridge>>> {
    let data_dir = data_dir.to_path_buf();
    let runtime = tokio::runtime::Handle::current();
    // A start takes a moment, and the bridge belongs to this runtime.
    tokio::task::spawn_blocking(move || {
        let _entered = runtime.enter();
        helper_of(&data_dir, helper)
    })
    .await
    .unwrap_or_else(|error| Some(Err(error.into())))
}

/// The name of this Home and what it signs for a chat.
pub(super) async fn start_did(data_dir: &Path, registry: &provider::ProviderRegistry) {
    let started = async {
        let bridge = helper(data_dir, Helper::Did).await.context("no keeper")??;
        let provider: Arc<dyn provider::Provider> =
            Arc::new(provider::CapsuleProvider::with_scheme(bridge, "did"));
        registry.register_sub_provider("did", provider).await?;
        // The same words as without a keeper: who reads Home's log finds each helper.
        tracing::info!("did-provider capsule from the key keeper");
        anyhow::Ok(())
    };
    if let Err(error) = started.await {
        tracing::warn!("Skipping did-provider: {error:#}");
    }
}

/// The Library's files. The keeper adds the person's key to each question.
pub(super) async fn start_files(data_dir: &Path, registry: &provider::ProviderRegistry) {
    let started = async {
        let bridge = helper(data_dir, Helper::Files)
            .await
            .context("no keeper")??;
        let provider = elastos_server::library::installed_object_provider(bridge, data_dir);
        registry.register_sub_provider("object", provider).await?;
        tracing::info!("object-provider capsule from the key keeper");
        anyhow::Ok(())
    };
    if let Err(error) = started.await {
        tracing::warn!("Failed to spawn object-provider: {error:#}");
    }
}

pub(super) async fn start_wallet(
    data_dir: &Path,
    bridge: Arc<provider::ProviderBridge>,
    registry: &provider::ProviderRegistry,
    status_timeout: Duration,
) -> anyhow::Result<()> {
    let provider: Arc<dyn provider::Provider> = Arc::new(provider::CapsuleProvider::with_scheme(
        Arc::clone(&bridge),
        "wallet",
    ));
    check_and_register_wallet_provider_v2(
        data_dir,
        registry,
        Arc::clone(&bridge),
        provider,
        status_timeout,
    )
    .await?;
    elastos_server::remember_wallet_bridge(data_dir, bridge);
    tracing::info!("wallet-provider v2 capsule from the key keeper");
    Ok(())
}
