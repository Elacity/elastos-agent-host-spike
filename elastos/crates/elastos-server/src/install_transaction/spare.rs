//! Room on the disk: what an update asks for, and what it sets aside for the way back.
use super::*;

/// Room that the way forward sets aside for the way back, beside the program and
/// in the data directory. The way back writes its journal and starts Home, also on
/// a disk that has filled up meanwhile, so it gives this room back first.
const SPARE: &str = ".elastos.update-spare";
#[cfg(not(test))]
pub(super) const SPARE_BYTES: usize = 32 * 1024 * 1024;
#[cfg(test)]
pub(super) const SPARE_BYTES: usize = 256 * 1024;

impl InstallTransaction {
    /// One file on each volume. The program can lie in the data directory itself.
    pub(super) fn spares(&self) -> BTreeSet<PathBuf> {
        BTreeSet::from(
            [self.binary.parent().unwrap(), &self.data_dir].map(|parent| parent.join(SPARE)),
        )
    }

    pub(super) fn set_spare_aside(&self) -> anyhow::Result<()> {
        // Bytes that no file system can store in less room than they have.
        let mut bytes = vec![0; SPARE_BYTES];
        for spare in self.spares() {
            rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
            write_new(&spare, &bytes, 0o600)?;
        }
        Ok(())
    }

    /// The host lock of the way back. Its file names the holder, and on a full disk
    /// even that can need room.
    pub(crate) fn recovery_lock(&self) -> anyhow::Result<crate::host_lock::FileLock> {
        self.with_spare_room(|| {
            crate::host_lock::acquire_host_process_lock(
                &self.data_dir,
                "update-recovery",
                "offline",
            )
        })
    }

    /// Without room for it, the room set aside for the way back is it.
    pub(super) fn with_spare_room<T>(
        &self,
        write: impl Fn() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        match write() {
            Err(error)
                if crate::update_controller::controller_space_error(&error)
                    && self.release_spare() =>
            {
                write()
            }
            written => written,
        }
    }

    /// True when there was room to give back.
    pub(super) fn release_spare(&self) -> bool {
        let mut given = false;
        for spare in self.spares() {
            given |= fs::remove_file(spare).is_ok();
        }
        given
    }
}

/// Update staging, support staging, the update controller and the installer's
/// `install-release` writer all admit their bytes through this one check.
pub(super) fn require_update_space(
    total: u128,
    available: u128,
    needed: u128,
) -> anyhow::Result<()> {
    // A volume that reports no size has nothing to admit.
    let available = if total == 0 { 0 } else { available };
    Ok(elastos_common::require_free_space(available, needed)?)
}

pub(crate) fn require_controller_update_space(path: &Path, needed: u64) -> anyhow::Result<()> {
    let (total, available) = disk_space(path)?;
    require_update_space(total, available, u128::from(needed))
}

/// Device and available bytes of the volume holding `path` or its nearest
/// existing ancestor. A volume that reports no size has nothing available.
#[cfg(unix)]
pub(crate) fn volume_space(path: &Path) -> anyhow::Result<(u64, u128)> {
    let mut volume = path;
    while !volume.exists() {
        volume = volume.parent().context("disk parent missing")?;
    }
    let (total, available) = disk_space(volume)?;
    Ok((
        fs::metadata(volume)?.dev(),
        if total == 0 { 0 } else { available },
    ))
}

#[cfg(windows)]
pub(crate) fn volume_space(_path: &Path) -> anyhow::Result<(u64, u128)> {
    Err(unsupported_windows(
        "installation volume identity and capacity",
    ))
}
