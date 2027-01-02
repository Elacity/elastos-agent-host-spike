//! Chat's direct messages on the disk: two files for each person.

use super::*;

impl DirectMessageStore {
    #[cfg(all(test, unix))]
    pub(super) fn object_uri(&self) -> String {
        self.chat_object_uri(DIRECT_MESSAGE_STATE_OBJECT)
    }

    pub(super) fn chat_object_uri(&self, object: &str) -> String {
        format!("{}/{object}", self.localhost_root)
    }

    pub(super) fn chat_object_path(&self, object: &str) -> anyhow::Result<PathBuf> {
        elastos_common::localhost::rooted_localhost_fs_path(
            &self.data_root,
            &self.chat_object_uri(object),
        )
        .ok_or_else(|| anyhow::anyhow!("invalid direct message object path"))
    }

    /// One of this person's protected Chat files.
    pub(super) fn read_chat_object(&self, object: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let path = self.chat_object_path(object)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        read_principal_root_object(
            &self.data_root,
            &self.principal_id,
            &self.localhost_root,
            &self.chat_object_uri(object),
            &path,
        )
        .map(Some)
    }

    pub(super) fn write_chat_object(&self, object: &str, bytes: &[u8]) -> anyhow::Result<()> {
        #[cfg(test)]
        crate::auth::principal_object_io::record_write(
            &self.data_root,
            &self.chat_object_path(object)?,
        );
        write_protected_principal_root_object(
            &self.data_root,
            &self.principal_id,
            &self.localhost_root,
            &self.chat_object_uri(object),
            &self.chat_object_path(object)?,
            bytes,
        )
    }

    pub(super) fn load(&self) -> anyhow::Result<Option<DirectMessageState>> {
        Ok(self.load_parts(false)?.0)
    }

    /// All messages, and the bytes of the two files they came from. Only a change
    /// needs to know what lies in which file.
    pub(super) fn load_parts(
        &self,
        for_a_change: bool,
    ) -> anyhow::Result<(Option<DirectMessageState>, StoredParts)> {
        let plain = self.read_chat_object(DIRECT_MESSAGE_STATE_OBJECT)?;
        let newer = self.read_chat_object(NEWER_MESSAGE_STATE_OBJECT)?;
        let name = self.store_name(plain.as_deref(), newer.as_deref());
        let checked = checked::is_checked_store(&name);
        let part = |bytes: &Option<Vec<u8>>, schema| {
            let part = bytes
                .as_deref()
                .map(|bytes| part_of(bytes, schema, checked));
            part.transpose()
        };
        let plain_state = part(&plain, DIRECT_MESSAGE_STATE_SCHEMA)?;
        let newer_state = part(&newer, NEWER_MESSAGE_STATE_SCHEMA)?;
        let parts = StoredParts {
            plain,
            newer_messages: newer_state
                .iter()
                .filter(|_| for_a_change)
                .flat_map(|state| &state.messages)
                .map(|entry| entry.envelope.clone())
                .collect(),
            newer,
        };
        let state = match (plain_state, newer_state) {
            (Some(plain), Some(newer)) => Some(joined(plain, newer)?),
            (plain, newer) => plain.or(newer),
        };
        if let Some(state) = state.as_ref().filter(|_| !checked) {
            self.validate_state_integrity(state)?;
            checked::keep_checked_store(name);
        }
        Ok((state, parts))
    }

    pub(super) fn mutation_lock(&self) -> Arc<Mutex<()>> {
        let mut locks = DIRECT_MESSAGE_MUTATION_LOCKS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        locks
            .entry(self.localhost_root.clone())
            .or_default()
            .clone()
    }

    pub(super) fn mutate<T>(
        &self,
        mutation: impl FnOnce(&mut DirectMessageState) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let lock = self.mutation_lock();
        let _guard = lock
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message mutation lock is poisoned"))?;
        let (loaded, stored) = self.load_parts(true)?;
        let mut state = loaded.unwrap_or(DirectMessageState {
            schema: DIRECT_MESSAGE_STATE_SCHEMA.to_string(),
            network_id: self.network.profile().network_id.clone(),
            local_profile_did: self.local_profile.document().profile_did.clone(),
            messages: Vec::new(),
            receipts: Vec::new(),
        });
        // Together the two files can hold more than the limit: Home stopped between
        // the two writes below, or the version before filled its own file. All of it
        // stays readable, and the next message makes room. Until then nothing grows.
        let held = state.messages.len();
        let held_bytes = serde_json::to_vec(&state)?.len();
        let result = mutation(&mut state)?;
        self.validate_state_integrity(&state)?;
        if state.messages.len() > MAX_DIRECT_MESSAGES.max(held) {
            anyhow::bail!("direct message store exceeds its entry limit");
        }
        if serde_json::to_vec(&state)?.len() > MAX_DIRECT_MESSAGE_STATE_BYTES.max(held_bytes) {
            anyhow::bail!("direct message store exceeds its byte limit");
        }
        let (plain, newer) = parted(state)?;
        // The file that gains a message comes first: one that moves is then in
        // both for a moment, and `joined` shows it once. The number of messages
        // does not tell which one that is: older ones can leave to make room.
        let mut newer_messages = newer.messages.iter();
        let gains = newer_messages.any(|entry| !stored.newer_messages.contains(&entry.envelope));
        let mut writes = [
            (NEWER_MESSAGE_STATE_OBJECT, newer, stored.newer),
            (DIRECT_MESSAGE_STATE_OBJECT, plain, stored.plain),
        ];
        if !gains {
            writes.reverse();
        }
        let (mut plain_bytes, mut newer_bytes) = (None, None);
        let (mut wrote, mut made) = (false, false);
        for (object, state, before) in writes {
            if before.is_none() && state.messages.is_empty() && object == NEWER_MESSAGE_STATE_OBJECT
            {
                continue;
            }
            let bytes = serde_json::to_vec(&state)?;
            if before.as_deref() != Some(bytes.as_slice()) {
                self.write_chat_object(object, &bytes)?;
                (wrote, made) = (true, made || before.is_none());
            }
            match object == NEWER_MESSAGE_STATE_OBJECT {
                true => newer_bytes = Some(bytes),
                false => plain_bytes = Some(bytes),
            }
        }
        if !wrote || made {
            // It is there already, and whoever hears so relies on it. Or this
            // write made the file, and perhaps its folders.
            self.confirm()?;
        }
        // These bytes are the state that `validate_state_integrity` passed above.
        checked::keep_checked_store(
            self.store_name(plain_bytes.as_deref(), newer_bytes.as_deref()),
        );
        Ok(result)
    }

    #[cfg(all(test, unix))]
    pub(super) fn object_path(&self) -> anyhow::Result<PathBuf> {
        self.chat_object_path(DIRECT_MESSAGE_STATE_OBJECT)
    }

    /// Comes before anybody relies on what was found in the files, or made with
    /// them: whoever stored it may have failed or ended before that lasted. Both
    /// files stand in one folder.
    pub(super) fn confirm(&self) -> anyhow::Result<()> {
        let path = self.chat_object_path(DIRECT_MESSAGE_STATE_OBJECT)?;
        elastos_common::durable_file::confirm(&self.data_root, &path)?;
        Ok(())
    }
}
