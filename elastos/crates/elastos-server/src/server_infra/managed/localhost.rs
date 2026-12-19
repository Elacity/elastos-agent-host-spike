use super::ManagedStartup;
use crate::localhost_file_migration::{prepare_managed_localhost_files, MarkerPlan};
use anyhow::{ensure, Result};

impl ManagedStartup {
    pub(super) fn prepare_localhost(&self) -> Result<Option<MarkerPlan>> {
        let key = elastos_identity::load_existing_device_key(&self.root)?;
        ensure!(
            elastos_identity::derive_did(&key).1 == self.did,
            "installed identity changed"
        );
        prepare_managed_localhost_files(&self.root, &key)
    }
}
