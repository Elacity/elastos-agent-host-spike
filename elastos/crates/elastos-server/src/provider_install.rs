//! CID-bound provider approval and confined activation.
#[cfg(unix)]
use crate::auth_state_files as custody;
use crate::bundle_admission::BundleAuthoritySurface;
use anyhow::Context;
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::sync::OnceLock;
use std::{collections::BTreeMap, path::Path};
#[cfg(unix)]
const SCHEMA: &str = "elastos.provider.install-grants/v1";
#[cfg(unix)]
pub(crate) const MAX_BYTES: usize = 256 * 1024;
#[cfg(unix)]
const MAX_PENDING: usize = 64;
#[cfg(unix)]
const MAX_GRANTS: usize = 128;
pub(crate) const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub(crate) const APPROVE: &str = "provider.install.approve";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[rustfmt::skip]
pub(crate) struct InstallRequest {
    pub bundle_cid: String, pub publisher_did: String, pub scheme: String,
    pub operations: Vec<String>, pub asks: Vec<String>, pub rights: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[rustfmt::skip]
pub(crate) struct Grant {
    pub request: InstallRequest, pub granted_by_principal_id: String, pub proof_binding_id: String, pub granted_at: u64,
    // Authoritative signed approval, saved atomically with its grant. Auth audit is a projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_approval: Option<elastos_runtime::auth::RuntimeAuditEventV1>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[rustfmt::skip]
pub(crate) struct Store {
    schema: String, pub pending: BTreeMap<String, InstallRequest>, pub grants: BTreeMap<String, Grant>,
}
#[cfg(unix)]
#[rustfmt::skip]
fn empty() -> Store { Store { schema: SCHEMA.into(), pending: BTreeMap::new(), grants: BTreeMap::new() } }

// Keep the process lock and the file lock across the caller's step-up, audit and commit.
#[cfg(unix)]
#[rustfmt::skip]
pub(crate) fn with_store<T>(data: &Path, create: bool, effect: impl FnOnce(&mut Store) -> anyhow::Result<(T, bool)>) -> anyhow::Result<T> {
    use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};
    static LOCKS: custody::HomeMutexes = OnceLock::new();
    let _guard = custody::home_mutex(&LOCKS, data).lock().map_err(|_| anyhow::anyhow!("provider install lock failed"))?;
    let path = data.join("ElastOS/System/Auth/provider-install-grants.json");
    if !create && matches!(std::fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return effect(&mut empty()).map(|(result, _)| result);
    }
    if create { std::fs::create_dir_all(data)?; }
    custody::ensure_regular_auth_parent(data, path.parent().context("provider install parent missing")?)?;
    let _file = crate::host_lock::FileLock::exclusive(custody::open_regular_lock_file(&path.with_extension("json.lock"), "provider install")?)?;
    let mut store = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path) {
        Ok(file) => {
            anyhow::ensure!(file.metadata()?.is_file(), "provider install store must be regular");
            let mut bytes = Vec::new(); file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= MAX_BYTES, "provider install store is full");
            serde_json::from_slice::<Store>(&bytes)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => empty(),
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(store.schema == SCHEMA && store.pending.len() <= MAX_PENDING && store.grants.len() <= MAX_GRANTS, "invalid provider install store");
    let (result, changed) = effect(&mut store)?;
    if changed {
        validate_store(&store)?;
        custody::write_secret_json_atomic(&path, &store)?;
    }
    Ok(result)
}
#[cfg(unix)]
pub(crate) fn validate_store(store: &Store) -> anyhow::Result<()> {
    anyhow::ensure!(
        store.pending.len() <= MAX_PENDING
            && store.grants.len() <= MAX_GRANTS
            && serde_json::to_vec_pretty(store)?.len() <= MAX_BYTES,
        "provider install store is full"
    );
    Ok(())
}
#[cfg(not(unix))]
pub(crate) fn validate_store(_: &Store) -> anyhow::Result<()> {
    anyhow::bail!("provider install custody is unsupported")
}
#[cfg(not(unix))]
#[rustfmt::skip]
pub(crate) fn with_store<T>(_: &Path, _: bool, _: impl FnOnce(&mut Store) -> anyhow::Result<(T, bool)>) -> anyhow::Result<T> { Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "provider install custody is unsupported").into()) }
#[rustfmt::skip]
fn install_request_from_surface(cid: &str, publisher: &str, surface: &BundleAuthoritySurface) -> anyhow::Result<InstallRequest> {
    let authority = surface.authority.as_ref().context("provider authority missing")?;
    let sorted = |mut values: Vec<String>| { values.sort(); values.dedup(); values };
    let request = InstallRequest {
        bundle_cid: cid.into(), publisher_did: publisher.into(), scheme: surface.provider_scheme()?.into(),
        operations: sorted(authority.capabilities.iter().flat_map(|c| c.operations.clone()).collect()),
        asks: sorted(surface.needs.iter().map(|ask| format!("{} ({})", ask.resource, sorted(ask.actions.iter().map(|a| a.as_str().into()).collect()).join(", "))).collect()),
        rights: sorted(authority.rights.iter().map(|r| r.id.clone()).collect()),
    };
    // Value serialization is the exact canonical JSON byte count used by step-up.
    anyhow::ensure!(serde_json::to_vec(&serde_json::to_value(&request)?)?.len() <= MAX_REQUEST_BYTES, "install approval request exceeds the passkey request limit");
    Ok(request)
}
#[rustfmt::skip]
pub(crate) fn stage_provider<T>(data: &Path, cid: &str, publisher: &str, surface: &BundleAuthoritySurface, persist: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let request = install_request_from_surface(cid, publisher, surface)?;
    with_store(data, true, |store| {
        if let Some(prior) = store.pending.get(cid).or_else(|| store.grants.get(cid).map(|g| &g.request)) {
            anyhow::ensure!(prior.publisher_did == publisher, "provider publisher changed"); return Ok((persist()?, false));
        }
        store.pending.insert(cid.into(), request);
        validate_store(store)?;
        Ok((persist()?, true))
    })
}
// Approval preparation reads an existing identity. It cannot initialize keys or
// change identity custody before the complete candidate passes its limits.
pub(crate) fn sign_decision(
    data: &Path,
    mut event: elastos_runtime::auth::RuntimeAuditEventV1,
) -> anyhow::Result<elastos_runtime::auth::RuntimeAuditEventV1> {
    let (key, did) = elastos_identity::load_existing_did(data)?;
    event.signer_did = Some(did);
    event.signature = None;
    event.signature = Some(
        crate::crypto::domain_separated_sign(
            &key,
            "elastos.audit.event.v1",
            &serde_json::to_vec(&event)?,
        )
        .0,
    );
    Ok(event)
}
#[cfg(all(test, unix))]
pub(crate) fn record_staged_provider(
    data: &Path,
    cid: &str,
    publisher: &str,
    surface: &BundleAuthoritySurface,
) -> anyhow::Result<()> {
    stage_provider(data, cid, publisher, surface, || Ok(()))
}
#[rustfmt::skip]
pub(crate) fn pending(data: &Path) -> anyhow::Result<Vec<InstallRequest>> { with_store(data, false, |s| Ok((s.pending.values().cloned().collect(), false))) }
#[rustfmt::skip]
pub(crate) fn pending_step_up_request(data: &Path, cid: &str) -> anyhow::Result<serde_json::Value> { with_store(data, false, |s| Ok((serde_json::to_value(s.pending.get(cid).context("provider install request is not pending")?)?, false))) }
#[cfg(all(test, unix))]
pub(crate) fn plant_pending_install_for_test(data: &Path, request: InstallRequest) {
    with_store(data, true, |s| {
        s.pending.insert(request.bundle_cid.clone(), request);
        Ok(((), true))
    })
    .unwrap();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };
    fn path(data: &Path) -> std::path::PathBuf {
        data.join("ElastOS/System/Auth/provider-install-grants.json")
    }
    fn request() -> InstallRequest {
        InstallRequest {
            bundle_cid: "test-cid".into(),
            publisher_did: "did:key:test".into(),
            scheme: "example".into(),
            operations: vec!["get".into()],
            asks: vec![],
            rights: vec![],
        }
    }
    #[test]
    fn provider_install_serializes_pending_to_grant_transactions() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Barrier,
        };
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let entered = Barrier::new(2);
        let decisions = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    entered.wait();
                    with_store(dir.path(), false, |store| {
                        let Some(request) = store.pending.remove("test-cid") else {
                            return Ok(((), false));
                        };
                        decisions.fetch_add(1, Ordering::SeqCst);
                        store.grants.insert(
                            "test-cid".into(),
                            Grant {
                                request,
                                granted_by_principal_id: "owner".into(),
                                proof_binding_id: "proof".into(),
                                granted_at: 1,
                                signed_approval: None,
                            },
                        );
                        Ok(((), true))
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(
            decisions.load(Ordering::SeqCst),
            1,
            "one pending request authorized two decisions"
        );
        with_store(dir.path(), false, |store| {
            assert!(store.pending.is_empty());
            assert_eq!(store.grants.len(), 1);
            Ok(((), false))
        })
        .unwrap();
    }
    #[test]
    fn provider_install_missing_reads_leave_old_homes_untouched() {
        let dir = tempfile::tempdir().unwrap();
        assert!(pending(dir.path()).unwrap().is_empty());
        assert!(pending_step_up_request(dir.path(), "missing").is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    #[test]
    fn provider_install_custody_is_private_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let lock = record.with_extension("json.lock");
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // An atomic save owns its inode mode even when a previous file was widened.
        fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
        with_store(dir.path(), false, |_| Ok(((), true))).unwrap();
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        pending(dir.path()).unwrap();
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let outside = dir.path().join("outside");
        fs::rename(&record, &outside).unwrap();
        symlink(&outside, &record).unwrap();
        assert!(pending(dir.path()).is_err());
        fs::remove_file(&record).unwrap();
        fs::rename(&outside, &record).unwrap();
        fs::remove_file(&lock).unwrap();
        symlink(&outside, &lock).unwrap();
        assert!(pending(dir.path()).is_err());
        fs::remove_file(&lock).unwrap();
        fs::rename(record.parent().unwrap(), &outside).unwrap();
        symlink(&outside, record.parent().unwrap()).unwrap();
        assert!(pending(dir.path()).is_err());
    }
    #[test]
    fn provider_install_rejects_wrong_schema() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        value["schema"] = "other".into();
        fs::write(&record, value.to_string()).unwrap();
        assert!(pending(dir.path()).is_err());
    }
    fn unknown_field_refused(place: &str) {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        match place {
            "store" => value["extra"] = true.into(),
            "request" => value["pending"]["test-cid"]["extra"] = true.into(),
            "grant" => {
                value["grants"]["test-cid"] = serde_json::to_value(Grant {
                    request: request(),
                    granted_by_principal_id: "owner".into(),
                    proof_binding_id: "proof".into(),
                    granted_at: 1,
                    signed_approval: None,
                })
                .unwrap();
                value["grants"]["test-cid"]["extra"] = true.into();
            }
            _ => panic!("unknown test place"),
        }
        fs::write(&record, value.to_string()).unwrap();
        assert!(pending(dir.path()).is_err());
    }
    #[test]
    fn provider_install_rejects_unknown_store_fields() {
        unknown_field_refused("store");
    }
    #[test]
    fn provider_install_rejects_unknown_request_fields() {
        unknown_field_refused("request");
    }
    #[test]
    fn provider_install_rejects_unknown_grant_fields() {
        unknown_field_refused("grant");
    }
    #[test]
    fn provider_install_bounds_read_and_write_bytes() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let good = fs::read(&record).unwrap();
        let mut bytes = good.clone();
        bytes.resize(MAX_BYTES, b' ');
        fs::write(&record, &bytes).unwrap();
        assert_eq!(pending(dir.path()).unwrap().len(), 1);
        bytes.push(b' ');
        fs::write(&record, &bytes).unwrap();
        assert!(pending(dir.path()).is_err());
        fs::write(&record, &good).unwrap();
        let too_big = with_store(dir.path(), false, |s| {
            s.pending.get_mut("test-cid").unwrap().publisher_did = "x".repeat(MAX_BYTES);
            Ok(((), true))
        });
        assert!(too_big.is_err());
        assert_eq!(fs::read(&record).unwrap(), good);
    }
    #[test]
    fn provider_install_pending_and_grant_limits_preserve_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        plant_pending_install_for_test(dir.path(), request());
        let record = path(dir.path());
        let good = fs::read(&record).unwrap();
        for grants in [false, true] {
            let result = with_store(dir.path(), false, |s| {
                for i in 0..=if grants { MAX_GRANTS } else { MAX_PENDING } {
                    if grants {
                        s.grants.insert(
                            i.to_string(),
                            Grant {
                                request: request(),
                                granted_by_principal_id: "owner".into(),
                                proof_binding_id: "proof".into(),
                                granted_at: 1,
                                signed_approval: None,
                            },
                        );
                    } else {
                        s.pending.insert(i.to_string(), request());
                    }
                }
                Ok(((), true))
            });
            assert!(result.is_err());
            assert_eq!(fs::read(&record).unwrap(), good);
            let mut store = empty();
            for i in 0..=if grants { MAX_GRANTS } else { MAX_PENDING } {
                if grants {
                    store.grants.insert(
                        i.to_string(),
                        Grant {
                            request: request(),
                            granted_by_principal_id: "owner".into(),
                            proof_binding_id: "proof".into(),
                            granted_at: 1,
                            signed_approval: None,
                        },
                    );
                } else {
                    store.pending.insert(i.to_string(), request());
                }
            }
            fs::write(&record, serde_json::to_vec(&store).unwrap()).unwrap();
            assert!(pending(dir.path()).is_err());
            fs::write(&record, &good).unwrap();
        }
    }
}

#[cfg(all(test, not(unix)))]
#[test]
fn provider_install_non_unix_custody_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let error = pending(dir.path()).unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    let result: anyhow::Result<()> = with_store(dir.path(), true, |_| {
        panic!("unsupported custody ran a mutation")
    });
    assert_eq!(
        result
            .unwrap_err()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

use crate::{
    provider_claims::{self, ClaimOwner},
    runtime::Runtime,
};
use elastos_runtime::provider::{
    BridgeProviderConfig as ProviderConfig, CapsuleProvider, CheckedExecutable, ProviderBridge,
    ProviderRegistry,
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::sync::Mutex;

pub(crate) type RunningBundleProviders = Arc<Mutex<BTreeMap<String, RunningBundleProvider>>>;
#[rustfmt::skip]
pub(crate) struct RunningBundleProvider {
    cid: String, launch_id: u64, owner: ClaimOwner, bridge: Arc<ProviderBridge>,
}
#[rustfmt::skip]
fn verify_approval(data: &Path, expected: &InstallRequest) -> anyhow::Result<()> {
    with_store(data, false, |store| {
        let grant = store.grants.get(&expected.bundle_cid).context("provider_install_grant_missing")?;
        anyhow::ensure!(grant.request == *expected, "provider_install_grant_mismatch");
        let verify = || -> anyhow::Result<()> {
            let event = grant.signed_approval.as_ref().context("missing approval")?;
            let (_, did) = elastos_identity::load_existing_did(data)?;
            anyhow::ensure!(event.schema == elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA && event.signer_did.as_deref() == Some(&did)
                && event.event_type == "provider.install.approved" && event.result == "approved"
                && event.challenge_id.as_deref() == Some(&expected.bundle_cid) && event.reason == serde_json::to_string(expected)?, "approval binding");
            let signature = event.signature.as_deref().context("missing signature")?;
            let mut unsigned = event.clone(); unsigned.signature = None;
            crate::crypto::verify_domain_separated_signature(&did, "elastos.audit.event.v1", &serde_json::to_vec(&unsigned)?, signature)
        };
        verify().context("provider_install_approval_invalid")?;
        Ok(((), false))
    })
}
#[rustfmt::skip]
async fn withdraw(running: &RunningBundleProviders, registry: &ProviderRegistry, scheme: &str, launch_id: u64) {
    let mut running = running.lock().await;
    if let Some(entry) = running.get(scheme).filter(|entry| entry.launch_id == launch_id) {
        // Registry also checks the owner. A stale watcher cannot remove a successor.
        if provider_claims::unregister(registry, &entry.owner, scheme).await.is_ok() { running.remove(scheme); }
    }
}
#[derive(Debug)]
pub struct ProviderBundleKindMismatch;
impl std::fmt::Display for ProviderBundleKindMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider_bundle_kind_mismatch")
    }
}
impl std::error::Error for ProviderBundleKindMismatch {}

/// Start only the exact signed provider the Home owner approved.
#[rustfmt::skip]
pub async fn start_approved_provider_bundle(runtime: &Runtime, registry: &Arc<ProviderRegistry>, data_dir: &Path, cid: &str) -> anyhow::Result<()> {
    use crate::bundle_admission::{self, BundleKind, BUNDLE_WALK_BUDGET};
    use elastos_bundle_identity::{checked_bundle_within, LabCid};
    use sha2::{Digest, Sha256};
    static LAUNCH_ID: AtomicU64 = AtomicU64::new(1);
    let cid: LabCid = cid.parse()?;
    let slot = bundle_admission::bundle_slot(data_dir, &cid);
    let walked = checked_bundle_within(&slot, BUNDLE_WALK_BUDGET)?;
    anyhow::ensure!(walked.cid() == cid, "provider_bundle_cid_mismatch");
    let accepted = runtime.check_bundle_signature(&bundle_admission::bundle_signature_path(data_dir, &cid), &cid).await?;
    let admitted = bundle_admission::admit_bundle_manifest(&walked)?;
    if admitted.kind != BundleKind::Provider { return Err(ProviderBundleKindMismatch.into()); }
    let cid = cid.to_string();
    let expected = install_request_from_surface(&cid, &accepted.signer_did, &admitted.surface)?;
    let scheme = expected.scheme.clone();
    let authority = admitted.surface.authority.as_ref().context("provider authority missing")?;
    let checksum = format!("sha256:{}", hex::encode(Sha256::digest(walked.entry(&admitted.manifest.entrypoint).context("provider entrypoint missing")?)));
    let checked = CheckedExecutable::pinned(&slot.join(&admitted.manifest.entrypoint), &checksum).map_err(anyhow::Error::msg)?.with_home_data_dir(data_dir);
    let mut running = runtime.running_bundle_providers.lock().await;
    anyhow::ensure!(!running.contains_key(&scheme) && !running.values().any(|entry| entry.cid == cid) && !registry.has_provider(&scheme).await, "provider_scheme_already_running");
    // Re-read approval under the start lock, immediately before the confined entry.
    verify_approval(data_dir, &expected)?;
    let launch_id = LAUNCH_ID.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)).map_err(|_| anyhow::anyhow!("provider launch ids exhausted"))?;
    let owner = ClaimOwner::Capsule { name: cid.clone(), instance: launch_id.to_string() };
    let storage_root = data_dir.join(format!("provider-{cid}"));
    let config = ProviderConfig { base_path: storage_root.to_string_lossy().into_owned(), ..Default::default() };
    let confined = ProviderBridge::spawn_confined("bundle-provider", authority, &checked, &storage_root, config).await?;
    let bridge = confined.bridge().clone();
    if let Err(error) = provider_claims::register_capsule(registry, &owner, Arc::new(CapsuleProvider::with_scheme(bridge.clone(), &scheme))).await {
        let _ = bridge.shutdown().await; return Err(error.into());
    }
    running.insert(scheme.clone(), RunningBundleProvider { cid, launch_id, owner, bridge: bridge.clone() });
    let running = runtime.running_bundle_providers.clone(); let registry = registry.clone();
    tokio::spawn(async move { bridge.exited().await; withdraw(&running, &registry, &scheme, launch_id).await; });
    Ok(())
}
#[rustfmt::skip]
pub async fn stop_approved_provider_bundle(runtime: &Runtime, registry: &ProviderRegistry, cid: &str) -> anyhow::Result<()> {
    let target = runtime.running_bundle_providers.lock().await.iter().find(|(_, entry)| entry.cid == cid).map(|(scheme, entry)| (scheme.clone(), entry.launch_id, entry.bridge.clone()));
    if let Some((scheme, launch_id, bridge)) = target {
        let result = bridge.shutdown().await;
        withdraw(&runtime.running_bundle_providers, registry, &scheme, launch_id).await;
        result?;
    }
    Ok(())
}
#[rustfmt::skip]
pub async fn start_all_approved_providers(runtime: &Runtime, registry: &Arc<ProviderRegistry>, data_dir: &Path) {
    match with_store(data_dir, false, |store| Ok((store.grants.keys().cloned().collect::<Vec<_>>(), false))) {
        Ok(cids) => for cid in cids { if let Err(error) = start_approved_provider_bundle(runtime, registry, data_dir, &cid).await { tracing::warn!(%cid, %error, "Approved provider start refused"); } },
        Err(error) => tracing::warn!(%error, "Approved provider store refused"),
    }
}

#[rustfmt::skip]
pub fn approved_providers_present(data: &Path) -> bool {
    with_store(data, false, |store| Ok((!store.grants.is_empty(), false))).unwrap_or_else(|error| { tracing::warn!(%error, "Approved provider store refused"); false })
}

#[cfg(all(test, unix))]
mod lifecycle_tests {
    use super::*;
    use elastos_runtime::provider::{Provider, ProviderError};
    struct Probe;
    #[async_trait::async_trait]
    impl Provider for Probe {
        fn schemes(&self) -> Vec<&'static str> {
            vec!["example"]
        }
        fn name(&self) -> &'static str {
            "lifecycle-probe"
        }
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
            unreachable!()
        }
    }
    #[tokio::test]
    async fn stale_cleanup_keeps_successor_claim_and_map_entry() {
        let registry = Arc::new(ProviderRegistry::new());
        let owner = ClaimOwner::Capsule {
            name: "fixture".into(),
            instance: "2".into(),
        };
        provider_claims::register_capsule(&registry, &owner, Arc::new(Probe))
            .await
            .unwrap();
        let running: RunningBundleProviders = Default::default();
        running.lock().await.insert(
            "example".into(),
            RunningBundleProvider {
                cid: "fixture".into(),
                launch_id: 2,
                owner,
                bridge: Arc::new(ProviderBridge::from_io(
                    tokio::io::empty(),
                    tokio::io::sink(),
                )),
            },
        );
        withdraw(&running, &registry, "example", 1).await;
        assert!(registry.has_provider("example").await);
        assert_eq!(running.lock().await.len(), 1);
        withdraw(&running, &registry, "example", 2).await;
        assert!(!registry.has_provider("example").await);
        assert!(running.lock().await.is_empty());
    }
}

#[cfg(all(test, not(unix)))]
mod unsupported_tests {
    #[test]
    fn provider_install_store_refuses_before_effect() {
        let error = super::with_store::<()>(std::path::Path::new("unused"), false, |_| {
            panic!("unsupported store invoked effect")
        })
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
}
