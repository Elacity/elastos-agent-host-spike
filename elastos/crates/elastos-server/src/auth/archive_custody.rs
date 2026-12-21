//! Cross-platform Home archive-key custody. Unix work stays in the private
//! `recovery_archive_custody` module.

use crate::home_key_custody::{HomeKekBackend, HomeKeyState, HomeKeyVault, Key};
use anyhow::Result;
use std::fs::File;
use std::path::Path;

pub(crate) fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::load_or_create_recovery_archive_key(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Err(super::unsupported_on_this_platform())
    }
}

pub(crate) fn load_existing_recovery_archive_key(dir: &Path) -> Result<Key> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::load_existing_recovery_archive_key(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Err(super::unsupported_on_this_platform())
    }
}

pub(crate) fn inspect_locked(dir: &Path) -> Result<HomeKeyState> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::inspect_locked(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Err(super::unsupported_on_this_platform())
    }
}

pub(crate) fn unlock(
    dir: &Path,
    backend: impl HomeKekBackend,
    wrap: bool,
) -> Result<(HomeKeyVault, File)> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::unlock(dir, backend, wrap)
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, backend, wrap);
        Err(super::unsupported_on_this_platform())
    }
}

pub(crate) fn lock_archive_directory(dir: &Path) -> Option<File> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::lock_archive_directory(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

pub(crate) fn prepare_object_helper_key(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::prepare_object_helper_key(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

#[cfg(all(test, unix))]
pub(crate) fn unlock_fixture(dir: &Path) {
    super::recovery_archive_custody::unlock_fixture(dir)
}

#[cfg(all(test, feature = "passphrase-unlock"))]
pub(crate) fn assert_archive_loaders_refuse(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::assert_archive_loaders_refuse(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn assert_no_archive_key_files(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        super::recovery_archive_custody::assert_no_archive_key_files(dir)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}
