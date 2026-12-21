use super::{Endpoint, ManagedStartup};
use crate::localhost_file_migration::{
    prepare_managed_localhost_files, MarkerPlan, StartupMarker, LOCALHOST_ENCRYPTED_ROOTS,
};
use anyhow::{ensure, Context, Result};
use elastos_runtime::provider::{CheckedExecutable, ProviderRegistry};
use elastos_server::managed::{
    AdmittedIdentity, CheckLocalhost, LocalhostChecking, LocalhostProfile, Peer,
};
use elastos_server::{binaries, gateway_cmd, host_lock::FileLock, local_apps, provider_claims};
use std::{path::Path, sync::Arc};
use zeroize::Zeroizing;

/// Only Ready admits object and Library after both gateway checks.
pub(in crate::server_infra) enum LocalRoots {
    Ready(MarkerPlan),
    Deferred,
}

impl ManagedStartup {
    pub(super) fn checked_marker(
        &self,
        first: Option<&StartupMarker>,
    ) -> Result<(StartupMarker, Zeroizing<[u8; 32]>)> {
        // The host lock protects both checks. Only the first starts a new
        // generation. The recheck can still need this generation's refusal.
        if first.is_none() {
            local_apps::set_local_apps_refusal(&self.root, None);
        }
        self.prepare_localhost(first).inspect_err(|err| {
            local_apps::set_local_apps_refusal(&self.root, Some(err.to_string()));
        })
    }

    fn prepare_localhost(
        &self,
        first: Option<&StartupMarker>,
    ) -> Result<(StartupMarker, Zeroizing<[u8; 32]>)> {
        let key = elastos_identity::load_existing_device_key(&self.root)
            .context("Runtime cannot read the installed identity. Restore it and restart.")?;
        ensure!(
            elastos_identity::derive_did(&key).1 == self.did,
            "installed identity changed"
        );
        let marker = prepare_managed_localhost_files(&self.root, &key, || self.create_roots())?;
        if matches!(marker, StartupMarker::Checked(MarkerPlan::Keep)) {
            // A matching read confirms our own write but cannot grant a new one.
            self.require_roots()?;
            if matches!(first, Some(StartupMarker::Published)) {
                return Ok((StartupMarker::Published, key));
            }
        }
        Ok((marker, key))
    }

    fn require_roots(&self) -> Result<()> {
        for name in LOCALHOST_ENCRYPTED_ROOTS {
            ensure!(
                self.root
                    .join(name)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir()),
                "{name} is unavailable. Restore the folder and restart."
            );
        }
        Ok(())
    }

    fn create_roots(&self) -> Result<()> {
        elastos_common::localhost::ensure_file_backed_roots(&self.root)
            .context("Runtime cannot prepare local app folders. Check permissions and restart.")?;
        self.require_roots()
    }

    pub(super) fn verify_roots(&self, marker: StartupMarker) -> Result<LocalRoots> {
        use StartupMarker::{Checked, Deferred, Published};
        let plan = match marker {
            Published => MarkerPlan::Write,
            Checked(MarkerPlan::Write) | Deferred(MarkerPlan::Write) => {
                self.create_roots().inspect_err(|err| {
                    local_apps::set_local_apps_refusal(&self.root, Some(err.to_string()))
                })?;
                MarkerPlan::Write
            }
            Checked(MarkerPlan::Keep) => MarkerPlan::Keep,
            Deferred(MarkerPlan::Mismatch) => return Ok(LocalRoots::Deferred),
            Checked(MarkerPlan::Mismatch) | Deferred(MarkerPlan::Keep) => {
                anyhow::bail!("Local app files changed during startup. Restart Home.")
            }
        };
        gateway_cmd::verify_ready_after_prepare(&self.root)?;
        if matches!(plan, MarkerPlan::Keep) {
            local_apps::set_local_apps_refusal(&self.root, None);
        }
        Ok(LocalRoots::Ready(plan))
    }
}

async fn checking_registry(root: &Path) -> Result<Arc<ProviderRegistry>> {
    #[cfg(test)]
    if let Some(registry) = super::super::managed_tests::restore_check().await {
        return Ok(registry);
    }
    let registry = Arc::new(ProviderRegistry::new());
    let checking = crate::localhost_file_migration::LOCALHOST_FILES_CHECKING;
    local_apps::set_local_apps_refusal(root, Some(checking.into()));
    provider_claims::register_builtin(
        &registry,
        "localhost",
        Arc::new(local_apps::RefusingLocalhostProvider::new(checking.into())),
    )
    .await?;
    Ok(registry)
}

impl Endpoint {
    pub(in crate::server_infra) async fn request_check(
        self,
        home: Peer,
        profile: LocalhostProfile,
        root: &Path,
    ) -> Result<(AdmittedIdentity, Arc<ProviderRegistry>, Option<String>)> {
        Peer::check_pair(self.peer, home)?;
        // Refuse local requests before Runtime can begin the check.
        let registry = checking_registry(root).await?;
        let (identity, cid) = tokio::task::spawn_blocking(move || {
            self.send(CheckLocalhost { home, profile })?;
            self.receive::<LocalhostChecking>()?
                .verify(self.peer, profile)
        })
        .await??;
        Ok((identity, registry, cid))
    }
}

/// Runtime owns the first check's inputs and guard. Only the public
/// selection crosses the socket. Starting a tick is a separate operation.
pub(in crate::server_infra) struct InitialCheck {
    pub host: FileLock,
    pub roots: LocalRoots,
    key: Zeroizing<[u8; 32]>,
    pub helper: Option<CheckedExecutable>,
}

#[cfg(test)]
impl InitialCheck {
    pub(in crate::server_infra) fn owner_did(&self) -> String {
        elastos_identity::derive_did(&self.key).1
    }
}

impl ManagedStartup {
    pub(in crate::server_infra) async fn start_check(
        self,
        addr: &str,
        expected: LocalhostProfile,
    ) -> Result<InitialCheck> {
        let addr = addr.to_owned();
        tokio::task::spawn_blocking(move || self.initial_check(&addr, expected)).await?
    }

    fn initial_check(self, addr: &str, expected: LocalhostProfile) -> Result<InitialCheck> {
        let request = self.endpoint.receive::<CheckLocalhost>()?;
        ensure!(
            request.home == self.endpoint.peer && request.profile == expected,
            "wrong localhost request"
        );
        let role = match expected {
            LocalhostProfile::NoHelper => "gateway",
            LocalhostProfile::CheckedHelper => "serve",
        };
        let prepared = self.prepare_guarded(role, addr)?;
        let startup = prepared.startup;
        let (marker, key) = startup.checked_marker(Some(&prepared.marker))?;
        let roots = startup.verify_roots(marker)?;
        let (helper, helper_cid) = match expected {
            LocalhostProfile::NoHelper => (None, None),
            LocalhostProfile::CheckedHelper => {
                let path = binaries::resolve_verified_native_provider_binary_with_data_dir(
                    &startup.root,
                    "localhost-provider",
                )?
                .context(concat!(
                    "Home does not start without localhost-provider. ",
                    "Run `elastos setup --with localhost-provider`."
                ))?;
                ensure!(
                    path == startup.root.join("bin/localhost-provider"),
                    "unexpected localhost helper"
                );
                let binary = binaries::checked_native_provider_with_data_dir(&startup.root, &path);
                let bytes = std::fs::read(binary.path())?;
                let digest = elastos_runtime::signature::hash_content(&bytes);
                (
                    Some(binary),
                    Some(format!("sha256:{}", hex::encode(digest))),
                )
            }
        };
        let check = InitialCheck {
            host: prepared.host,
            roots,
            key,
            helper,
        };
        startup.endpoint.send(LocalhostChecking {
            runtime: startup.runtime,
            did: startup.did,
            helper_cid,
        })?;
        Ok(check)
    }
}
