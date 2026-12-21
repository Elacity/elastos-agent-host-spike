use super::ManagedStartup;
use crate::localhost_file_migration::{
    prepare_managed_localhost_files, MarkerPlan, StartupMarker, LOCALHOST_ENCRYPTED_ROOTS,
};
use anyhow::{ensure, Context, Result};
use elastos_server::{gateway_cmd, local_apps};

/// Only Ready admits object and Library after both gateway checks.
pub(in crate::server_infra) enum LocalRoots {
    Ready(MarkerPlan),
    Deferred,
}

impl ManagedStartup {
    pub(super) fn checked_marker(&self, first: Option<&StartupMarker>) -> Result<StartupMarker> {
        // The host lock protects both checks. Only the first starts a new
        // generation. The recheck can still need this generation's refusal.
        if first.is_none() {
            local_apps::set_local_apps_refusal(&self.root, None);
        }
        self.prepare_localhost(first).inspect_err(|err| {
            local_apps::set_local_apps_refusal(&self.root, Some(err.to_string()));
        })
    }

    fn prepare_localhost(&self, first: Option<&StartupMarker>) -> Result<StartupMarker> {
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
                return Ok(StartupMarker::Published);
            }
        }
        Ok(marker)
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
