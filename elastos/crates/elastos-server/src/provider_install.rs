//! CID-bound provider install decisions. Staging and approval leave providers inert.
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
const MAX_OPERATIONS: usize = 16_384;
#[cfg(unix)]
const APPROVAL_FIELD_RESERVE_BYTES: usize = 512;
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
// Reserve every pending card's fully approved shape, so approval order cannot
// consume another card's headroom. Use the same pretty serializer as custody.
#[cfg(unix)]
fn validate_approval_capacity(store: &mut Store) -> anyhow::Result<()> {
    let pending = std::mem::take(&mut store.pending);
    for (cid, request) in &pending {
        // Runtime-minted person/session ids fit 69 bytes; passkey proof ids
        // include an RP id capped at 253 bytes (auth.rs). 512 control bytes
        // conservatively cover each field, including worst-case JSON escaping.
        let identity = "\0".repeat(APPROVAL_FIELD_RESERVE_BYTES);
        let event = elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.into(),
            event_id: format!("audit:{}", "f".repeat(32)),
            event_type: "provider.install.approved".into(),
            principal_id: Some(identity.clone()),
            proof_binding_id: Some(identity.clone()),
            session_id: Some(identity.clone()),
            challenge_id: Some(cid.clone()),
            capsule_id: Some("elastos://inbox".into()),
            result: "approved".into(),
            reason: serde_json::to_string(request)?,
            occurred_at: u64::MAX,
            // Ed25519 did:key and base64 signature fit within these bounds.
            signer_did: Some(identity.clone()),
            signature: Some(identity.clone()),
        };
        store.grants.insert(
            cid.clone(),
            Grant {
                request: request.clone(),
                granted_by_principal_id: identity.clone(),
                proof_binding_id: identity,
                granted_at: u64::MAX,
                signed_approval: Some(event),
            },
        );
    }
    let result = validate_store(store);
    for cid in pending.keys() {
        store.grants.remove(cid);
    }
    store.pending = pending;
    result
}
#[cfg(not(unix))]
fn validate_approval_capacity(_: &mut Store) -> anyhow::Result<()> {
    anyhow::bail!("provider install custody is unsupported")
}
#[cfg(not(unix))]
pub(crate) fn validate_store(_: &Store) -> anyhow::Result<()> {
    anyhow::bail!("provider install custody is unsupported")
}
#[cfg(not(unix))]
#[rustfmt::skip]
pub(crate) fn with_store<T>(_: &Path, _: bool, _: impl FnOnce(&mut Store) -> anyhow::Result<(T, bool)>) -> anyhow::Result<T> { Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "provider install custody is unsupported").into()) }
#[rustfmt::skip]
pub(crate) fn stage_provider<T>(data: &Path, cid: &str, publisher: &str, surface: &BundleAuthoritySurface, persist: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let authority = surface.authority.as_ref().context("provider authority missing")?;
    let scheme = surface.provider_scheme()?;
    anyhow::ensure!(authority.capabilities.iter().map(|c| c.operations.len()).sum::<usize>() <= MAX_OPERATIONS,
        "provider {} install operations exceed MAX_OPERATIONS ({MAX_OPERATIONS})", scheme);
    let sorted = |mut values: Vec<String>| { values.sort(); values.dedup(); values };
    let request = InstallRequest {
        bundle_cid: cid.into(), publisher_did: publisher.into(), scheme: scheme.into(),
        operations: sorted(authority.capabilities.iter().flat_map(|c| c.operations.clone()).collect()),
        asks: sorted(surface.needs.iter().map(|ask| format!("{} ({})", ask.resource, sorted(ask.actions.iter().map(|a| a.as_str().into()).collect()).join(", "))).collect()),
        rights: sorted(authority.rights.iter().map(|r| r.id.clone()).collect()),
    };
    // Value serialization is the exact canonical JSON byte count used by step-up.
    anyhow::ensure!(serde_json::to_vec(&serde_json::to_value(&request)?)?.len() <= MAX_REQUEST_BYTES, "install approval request exceeds the passkey request limit");
    with_store(data, true, |store| {
        if let Some(prior) = store.pending.get(cid).or_else(|| store.grants.get(cid).map(|g| &g.request)) {
            anyhow::ensure!(prior.publisher_did == publisher, "provider publisher changed"); return Ok((persist()?, false));
        }
        store.pending.insert(cid.into(), request);
        validate_store(store)?;
        validate_approval_capacity(store).with_context(|| format!("provider {} ({cid}) exceeds install approval store limit (MAX_BYTES)", scheme))?;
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
    fn surface() -> BundleAuthoritySurface {
        BundleAuthoritySurface {
            provides: Some("elastos://example/*".into()),
            needs: vec![],
            authority: Some(serde_json::from_value(serde_json::json!({
                "reason":"Serve the fixture", "capabilities":[{"resource":"elastos://example/*", "actions":["read"], "operations":["get"]}],
                "audit_events":["example.read"]
            })).unwrap()),
        }
    }
    #[test]
    fn provider_install_stage_reserves_existing_grants_and_all_pending_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let mut large = request();
        large.operations = vec!["x".repeat(230_000)];
        with_store(dir.path(), true, |store| {
            store.grants.insert(
                "existing".into(),
                Grant {
                    request: large,
                    granted_by_principal_id: "owner".into(),
                    proof_binding_id: "proof".into(),
                    granted_at: 1,
                    signed_approval: None,
                },
            );
            Ok(((), true))
        })
        .unwrap();
        // Both pending cards fit on disk, but their complete approvals do not.
        record_staged_provider(dir.path(), "first", "did:key:publisher", &surface()).unwrap();
        let before = fs::read(path(dir.path())).unwrap();
        let error = stage_provider(
            dir.path(),
            "second",
            "did:key:publisher",
            &surface(),
            || -> anyhow::Result<()> {
                panic!("an unapprovable provider reached bundle persistence")
            },
        )
        .unwrap_err();
        assert!(
            error.to_string().contains(
                "provider example (second) exceeds install approval store limit (MAX_BYTES)"
            ),
            "{error}"
        );
        assert_eq!(fs::read(path(dir.path())).unwrap(), before);
        assert_eq!(pending(dir.path()).unwrap().len(), 1);
    }
    #[test]
    fn provider_install_capacity_preflight_preserves_pending_store() {
        let mut store = empty();
        store.pending.insert("test-cid".into(), request());
        let before = serde_json::to_vec_pretty(&store).unwrap();
        validate_approval_capacity(&mut store).unwrap();
        assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
        for n in 0..20 {
            store.pending.insert(format!("cid-{n}"), request());
        }
        let before = serde_json::to_vec_pretty(&store).unwrap();
        assert!(validate_approval_capacity(&mut store).is_err());
        assert_eq!(serde_json::to_vec_pretty(&store).unwrap(), before);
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
