//! How a change of the contacts gets onto the disk.

use super::*;

impl CollaborationContactStore {
    pub(super) fn with_mutation<T>(
        &self,
        now: u64,
        mutate: impl FnOnce(&mut LoadedState) -> anyhow::Result<(T, bool)>,
    ) -> anyhow::Result<T> {
        let _locks = self.lock_store()?;
        let v1_file_exists = self.state_path()?.exists();
        let existing = self.load_state_locked()?;
        let mut loaded = match existing {
            Some(loaded) => loaded,
            None => self.loaded_state_from_states(
                self.empty_v1_state(),
                self.empty_profile_state(),
                self.empty_identity_keys(),
            )?,
        };
        let original_v1 = loaded.state.clone();
        let original_keys = loaded.identity_keys.clone();
        let original_profile = loaded.profile_state.clone();
        let pruned_before = self.prune_unaccepted_expired(&mut loaded, now)?;
        let (value, changed) = mutate(&mut loaded)?;
        let pruned_after = if changed {
            self.prune_unaccepted_expired(&mut loaded, now)?
        } else {
            false
        };
        if pruned_before || changed || pruned_after {
            (loaded, _) = self.verify_state(
                loaded.state.clone(),
                loaded.profile_state.clone(),
                loaded.identity_keys.clone(),
            )?;
            // First: a stop between two files must not leave a contact whose
            // new key this Home does not know of.
            if loaded.identity_keys != original_keys {
                self.write_identity_keys(&loaded.identity_keys)?;
                self.share_new_identity_keys(&original_keys, &loaded.identity_keys);
            }
            // Each file is written only when its own content changed, so a
            // store that never used a request by DID keeps its v1 bytes.
            if loaded.state != original_v1 || !v1_file_exists {
                self.write_state(&loaded.state)?;
            }
            if loaded.profile_state != original_profile {
                self.write_profile_state(&loaded.profile_state)?;
            }
        } else {
            // It is there already, and the other Home may hear so. The one that
            // stored it may have failed or ended before it lasted.
            elastos_common::durable_file::confirm(&self.data_root, &self.state_path()?)?;
        }
        Ok(value)
    }

    pub(super) fn write_state(&self, state: &ContactStoreState) -> anyhow::Result<()> {
        let bytes = canonical_state_bytes(state)?;
        if bytes.len() > MAX_CONTACT_STORE_STATE_BYTES {
            anyhow::bail!("contact store exceeds its byte limit");
        }
        let path = self.state_path()?;
        write_protected_principal_root_object(
            &self.data_root,
            &self.principal_id,
            &self.localhost_root,
            &self.state_object_uri(),
            &path,
            &bytes,
        )
    }

    pub(super) fn write_profile_state(
        &self,
        state: &ProfileContactStoreState,
    ) -> anyhow::Result<()> {
        let bytes = canonical_profile_state_bytes(state)?;
        if bytes.len() > MAX_CONTACT_STORE_STATE_BYTES {
            anyhow::bail!("Profile contact store exceeds its byte limit");
        }
        let uri = self.profile_state_object_uri();
        let path = self.state_path_for_uri(&uri)?;
        write_protected_principal_root_object(
            &self.data_root,
            &self.principal_id,
            &self.localhost_root,
            &uri,
            &path,
            &bytes,
        )
    }
}
