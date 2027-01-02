//! Pools that an earlier release found for an item this Home bought. This
//! Home only reads them to open that item: it neither joins nor uses them.

use super::*;
use elastos_protected_content_contracts::CustodyPoolIdentityV1;

const MAX_RESOLVED_POOLS: usize = 64;
const MAX_FILE_BYTES: usize =
    MAX_RESOLVED_POOLS * (base64_len(MAX_SIGNED_POOL_DESCRIPTOR_BYTES_V1) + 256);

#[derive(Serialize, Deserialize)]
struct ResolvedPool {
    pool: String,
    descriptor_b64: String,
    last_used: u64,
}

impl ResolvedPool {
    fn descriptor(&self) -> anyhow::Result<SignedPoolDescriptorAnyV1> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(&self.descriptor_b64)?;
        anyhow::ensure!(
            bytes.len() <= MAX_SIGNED_POOL_DESCRIPTOR_BYTES_V1,
            "resolved pool descriptor is too large"
        );
        let descriptor = SignedPoolDescriptorAnyV1::from_canonical_bytes(&bytes)?;
        anyhow::ensure!(
            descriptor.pool().to_did_key()? == self.pool,
            "resolved pool names another pool"
        );
        Ok(descriptor)
    }

    /// Whether the pool signed this entry, whatever the clock says: the check
    /// knows only times from which something counts, and all of them are over.
    fn is_signed(&self) -> bool {
        self.descriptor()
            .is_ok_and(|descriptor| descriptor.verify_for_release_continuity(u64::MAX).is_ok())
    }
}

fn resolved_pools_path(data_dir: &Path) -> PathBuf {
    protected_content_root(data_dir).join("custody-resolved-pools.json")
}

fn load(data_dir: &Path) -> anyhow::Result<Vec<ResolvedPool>> {
    let path = resolved_pools_path(data_dir);
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let bytes =
        crate::collaboration_config::read_owner_only_file(&path, MAX_FILE_BYTES, "resolved pools")?;
    let pools: Vec<ResolvedPool> = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(pools.len() <= MAX_RESOLVED_POOLS, "too many resolved pools");
    // A pool named twice is its last entry that the pool signed, for every
    // reader and the refresh. If it signed none of them, the last one stays.
    let mut kept: Vec<ResolvedPool> = Vec::with_capacity(pools.len());
    for entry in pools {
        if let Some(at) = kept.iter().position(|one| one.pool == entry.pool) {
            if kept[at].is_signed() && !entry.is_signed() {
                continue;
            }
            kept.remove(at);
        }
        kept.push(entry);
    }
    Ok(kept)
}

pub(crate) fn resolved_pool_descriptors(data_dir: &Path) -> Vec<SignedPoolDescriptorAnyV1> {
    load(data_dir)
        .unwrap_or_else(|error| {
            tracing::debug!(error = %format!("{error:#}"), "resolved pools unavailable");
            Vec::new()
        })
        .iter()
        .filter_map(|pool| pool.descriptor().ok())
        .collect()
}

/// The members a content fetch asks for `pool`: those of a pool this Home
/// uses, else the holders of a pool it found for an item.
pub(crate) fn pool_fetch_holders(
    data_dir: &Path,
    pool: CustodyPoolIdentityV1,
    now: u64,
) -> Vec<String> {
    let used = crate::custody_pool_descriptor::pool_copy_holders(data_dir, pool, now);
    if !used.is_empty() {
        return used;
    }
    resolved_pool_descriptors(data_dir)
        .into_iter()
        .filter(|descriptor| {
            crate::custody_pool_descriptor::descriptor_names_custody_pool(descriptor, pool)
        })
        .find_map(|descriptor| descriptor.verify_for_release_continuity(now).ok())
        .map(|verified| {
            bounded_unique_peer_dids(
                verified
                    .members()
                    .iter()
                    .filter(|member| member.roles().hold)
                    .map(|member| member.route().peer_did().to_string()),
            )
        })
        .unwrap_or_default()
}

tokio::task_local! {
    static VIEWER_OPEN: ViewerOpen;
}

type Refreshed = (KeyEnvelopeIdentityV1, Vec<SignedPoolDescriptorAnyV1>);

/// The steps of one viewer open, the one place that reads resolved pools.
/// They share one refresh of the pool.
#[derive(Clone, Default)]
pub(crate) struct ViewerOpen(Arc<std::sync::Mutex<Option<Refreshed>>>);

/// Runs a step of the viewer open `open`.
pub(crate) async fn for_viewer_open<F: std::future::Future>(
    open: &ViewerOpen,
    step: F,
) -> F::Output {
    VIEWER_OPEN.scope(open.clone(), step).await
}

impl ViewerOpen {
    fn refreshed(
        &self,
        key_envelope: &KeyEnvelopeIdentityV1,
    ) -> Option<Vec<SignedPoolDescriptorAnyV1>> {
        let held = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (of, found) = held.as_ref()?;
        (of == key_envelope).then(|| found.clone())
    }

    fn keep(&self, key_envelope: &KeyEnvelopeIdentityV1, found: &[SignedPoolDescriptorAnyV1]) {
        let mut held = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *held = Some((key_envelope.clone(), found.to_vec()));
    }
}

/// The item's pool. In a viewer open a resolved pool whose descriptor has
/// ended, and whose members name no newer one, still serves the release.
pub(crate) async fn resolve_item_pool(
    data_dir: &Path,
    registry: Arc<ProviderRegistry>,
    key_envelope: &KeyEnvelopeIdentityV1,
    now: u64,
) -> Result<
    elastos_protected_content_runtime::ResolvedPoolV1,
    elastos_protected_content_runtime::PoolResolveError,
> {
    let resolved = home_pool_resolver(data_dir, registry.clone())
        .resolve(key_envelope, &[], now)
        .await;
    match resolved {
        Err(error) if VIEWER_OPEN.try_with(|_| ()).is_ok() => {
            let source = ResolvedPoolSource::new(data_dir, registry);
            PoolResolver::new(vec![Box::new(source)])
                .resolve_for_release(key_envelope, &[], now)
                .await
                .map_err(|_| error)
        }
        resolved => resolved,
    }
}

/// Keeps a newer descriptor of a pool that is still in the file.
fn keep_newer(
    _write: &CustodyWriteGuard,
    data_dir: &Path,
    newer: &SignedPoolDescriptorAnyV1,
    now: u64,
) -> anyhow::Result<()> {
    newer.verify(now)?;
    let mut pools = load(data_dir)?;
    let pool = newer.pool().to_did_key()?;
    let Some(entry) = pools.iter_mut().find(|entry| entry.pool == pool) else {
        return Ok(());
    };
    let kept = entry.descriptor()?;
    anyhow::ensure!(
        newer.sequence() > kept.sequence() && preserves_serving_history(&kept, newer),
        "resolved pool descriptor is not newer"
    );
    entry.descriptor_b64 =
        base64::engine::general_purpose::STANDARD.encode(newer.canonical_bytes()?);
    entry.last_used = now;
    let bytes = serde_json::to_vec(&pools)?;
    anyhow::ensure!(
        bytes.len() <= MAX_FILE_BYTES,
        "resolved pools are too large"
    );
    write_owner_only_bytes(&resolved_pools_path(data_dir), &bytes)
}

async fn newer_descriptor<T: PoolSessionTransport>(
    client: &PoolSessionClient<T>,
    kept: &SignedPoolDescriptorAnyV1,
    key_envelope: &KeyEnvelopeIdentityV1,
    now: u64,
) -> Option<SignedPoolDescriptorAnyV1> {
    for route in member_hints(kept, None) {
        let Ok(newer) = client.describe(&route, kept.pool()).await else {
            continue;
        };
        let fits = newer.verify(now).is_ok_and(|verified| {
            verified.pool() == kept.pool()
                && verified.admits_new_release().is_ok()
                && verified.epoch_for(key_envelope).is_some()
        });
        if fits && newer.sequence() > kept.sequence() && preserves_serving_history(kept, &newer) {
            return Some(newer);
        }
    }
    None
}

fn resolved_pool_of(
    data_dir: &Path,
    key_envelope: &KeyEnvelopeIdentityV1,
    now: u64,
) -> Option<SignedPoolDescriptorAnyV1> {
    resolved_pool_descriptors(data_dir)
        .into_iter()
        .rev()
        .find(|descriptor| {
            descriptor
                .verify(now)
                .or_else(|_| descriptor.verify_for_release_continuity(now))
                .is_ok_and(|verified| {
                    verified.admits_new_release().is_ok()
                        && verified.epoch_for(key_envelope).is_some()
                })
        })
}

/// Whether `principal_id` holds the item of a market card here and a
/// resolved pool keeps its keys.
pub(crate) fn held_in_resolved_pool(
    data_dir: &Path,
    principal_id: &str,
    card: &crate::api::gateway::gateway_marketplace_listing::VerifiedMarketItem,
    now: u64,
) -> bool {
    use crate::protected_content_runtime as pcr;
    let Some(Ok(Some(dataset))) = card.metadata.as_ref().map(pcr::shared_read_dataset) else {
        return false;
    };
    let item = &card.item;
    let Ok(index) = pcr::runtime_custody_listing_chain_index(data_dir, principal_id) else {
        return false;
    };
    let held = index
        .iter()
        .filter(|entry| {
            entry.access_state == "purchased"
                && entry.chain_namespace == item.chain_namespace
                && entry.ledger.eq_ignore_ascii_case(&item.ledger)
                && entry.token_id.eq_ignore_ascii_case(&item.token_id)
        })
        .filter_map(|entry| {
            let mint_id = pcr::parse_mint_id_hex(&entry.mint_id).ok()?;
            pcr::load_runtime_custody_listing(data_dir, mint_id).ok()?
        })
        .any(|listing| {
            listing.package.key_envelope_identity_base64 == dataset.key_envelope_identity_base64
        });
    held && base64::engine::general_purpose::STANDARD
        .decode(&dataset.key_envelope_identity_base64)
        .ok()
        .and_then(|bytes| KeyEnvelopeIdentityV1::from_canonical_bytes(&bytes).ok())
        .is_some_and(|key_envelope| resolved_pool_of(data_dir, &key_envelope, now).is_some())
}

/// The resolved pool of the item, refreshed from its members when they answer.
pub(super) async fn resolved_pool_candidates<T: PoolSessionTransport>(
    data_dir: &Path,
    client: &PoolSessionClient<T>,
    key_envelope: &KeyEnvelopeIdentityV1,
    now: u64,
) -> Vec<SignedPoolDescriptorAnyV1> {
    let found = resolved_pool_of(data_dir, key_envelope, now);
    let Some(kept) = found else {
        return Vec::new();
    };
    let budget = Duration::from_millis(POOL_CONNECT_TIMEOUT_MS + POOL_RELEASE_REPLY_WAIT_MS);
    let refresh = newer_descriptor(client, &kept, key_envelope, now);
    if let Ok(Some(newer)) = tokio::time::timeout(budget, refresh).await {
        let write = crate::custody_consent::lock_custody_writes().await;
        if let Err(error) = keep_newer(&write, data_dir, &newer, now) {
            tracing::debug!(error = %format!("{error:#}"), "resolved pool was not refreshed");
        }
    }
    resolved_pool_descriptors(data_dir)
        .into_iter()
        .filter(|descriptor| descriptor.pool() == kept.pool())
        .collect()
}

pub(super) struct ResolvedPoolSource {
    data_dir: PathBuf,
    transport: RegistryPoolSessionTransport,
}

impl ResolvedPoolSource {
    pub(super) fn new(data_dir: &Path, registry: Arc<ProviderRegistry>) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            transport: RegistryPoolSessionTransport::new(data_dir, registry),
        }
    }
}

#[async_trait::async_trait]
impl PoolResolverSource for ResolvedPoolSource {
    fn name(&self) -> &'static str {
        "resolved"
    }

    async fn candidates(
        &self,
        key_envelope: &KeyEnvelopeIdentityV1,
    ) -> Vec<SignedPoolDescriptorAnyV1> {
        let Ok(open) = VIEWER_OPEN.try_with(ViewerOpen::clone) else {
            return Vec::new();
        };
        if let Some(found) = open.refreshed(key_envelope) {
            return found;
        }
        let client = PoolSessionClient::new(self.transport.clone());
        let found =
            resolved_pool_candidates(&self.data_dir, &client, key_envelope, crate::auth::now_ts())
                .await;
        open.keep(key_envelope, &found);
        found
    }
}
