//! A copy on its way in: its folder, and the storage it is charged for until it is
//! kept or gone.

use super::*;

const MEMBER_COPY_STAGING_CHARGE: &str = "staging-bytes";
const MEMBER_COPY_STAGING_PAYLOAD: &str = "payload";

fn member_copy_staging_parent(data_dir: &Path) -> PathBuf {
    protected_content_root(data_dir).join("member-copies")
}

/// One copy's staging folder and its charge to the host storage account.
/// The charge is written under the host-wide share lock before any payload
/// byte, as the remote seal's spool is, so concurrent copies, shares and
/// seals all see it. It is removed only after the payload is gone: a payload
/// that cannot be removed stays charged, and the next start removes it.
pub(crate) struct MemberCopyStaging {
    root: PathBuf,
    payload: PathBuf,
    bytes: u64,
}

impl MemberCopyStaging {
    /// Charges `bytes` and creates the empty payload folder. A copy this
    /// host already keeps (`held`, asked under the lock) is not checked
    /// against the maximum, since its bytes are already counted, but is still
    /// charged while it is staged. `Err(Some)` is the host storage refusal;
    /// `Err(None)` a folder that cannot be made.
    pub(crate) async fn reserve(
        data_dir: &Path,
        bytes: u64,
        held: impl FnOnce() -> bool,
    ) -> Result<Self, Option<serde_json::Value>> {
        let _commits = crate::protected_content_runtime::lock_host_share_writes().await;
        if !held() {
            if let Some(refusal) =
                crate::protected_content_runtime::host_storage_refusal(data_dir, bytes)
            {
                return Err(Some(refusal));
            }
        }
        let staged = (|| {
            ensure_owner_only_dir(&protected_content_root(data_dir), "protected-content root")?;
            let parent = member_copy_staging_parent(data_dir);
            ensure_owner_only_dir(&parent, "member copies")?;
            let mut builder = tempfile::Builder::new();
            builder.prefix("staging-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let dir = builder.tempdir_in(parent)?;
            write_owner_only_bytes(
                &dir.path().join(MEMBER_COPY_STAGING_CHARGE),
                bytes.to_string().as_bytes(),
            )?;
            std::fs::create_dir(dir.path().join(MEMBER_COPY_STAGING_PAYLOAD))?;
            anyhow::Ok(dir.keep())
        })();
        match staged {
            Ok(root) => Ok(Self {
                payload: root.join(MEMBER_COPY_STAGING_PAYLOAD),
                root,
                bytes,
            }),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "a copy cannot be staged");
                Err(None)
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.payload
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for MemberCopyStaging {
    fn drop(&mut self) {
        match std::fs::remove_dir_all(&self.payload) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, "a copy's staging remains charged after cleanup failed");
                return;
            }
        }
        if std::fs::remove_file(self.root.join(MEMBER_COPY_STAGING_CHARGE)).is_ok() {
            let _ = std::fs::remove_dir(&self.root);
        }
    }
}

/// The bytes charged by copies being staged. A staging folder that holds
/// anything but no charge cannot be counted, so the host refuses storage
/// until the next start removes it.
pub(crate) fn member_copy_staging_bytes(data_dir: &Path) -> anyhow::Result<u64> {
    let entries = match std::fs::read_dir(member_copy_staging_parent(data_dir)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    let mut total = 0_u64;
    for entry in entries {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("staging-")
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let charge = crate::custody_pool_seal::storage::read_charge(
            &entry.path().join(MEMBER_COPY_STAGING_CHARGE),
        )?;
        match charge {
            Some(bytes) => total = total.saturating_add(bytes),
            None => anyhow::ensure!(
                std::fs::read_dir(entry.path())?.next().is_none(),
                "a copy's staging folder has no charge"
            ),
        }
    }
    Ok(total)
}

/// STAB-50 (J5-7): removes the staging folders of copies a kill cut short.
/// Run once at start, before Carrier starts, so no copy is being staged; a
/// folder that cannot be removed is logged and left for the next start. It
/// stays charged, or, without its charge, keeps the host refusing storage.
pub(crate) fn remove_stale_member_copy_staging(data_dir: &Path) {
    let parent = member_copy_staging_parent(data_dir);
    let entries = match std::fs::read_dir(&parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            tracing::warn!(%error, "member copy staging is unreadable");
            return;
        }
    };
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with("staging-")
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !stale {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => tracing::debug!("a stale member copy staging folder was removed"),
            Err(error) => {
                tracing::warn!(%error, "a stale member copy staging folder was not removed")
            }
        }
    }
}
