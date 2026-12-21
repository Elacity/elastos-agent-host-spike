//! Cross-platform Home archive-key custody. Unix work stays in the private
//! `recovery_archive_custody` module.

use crate::home_key_custody::Key;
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

#[cfg(unix)]
pub(crate) use super::recovery_archive_custody::{
    inspect_locked, prepare_object_helper_key, unlock,
};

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

#[cfg(all(test, unix))]
pub(crate) use super::recovery_archive_custody::{assert_no_archive_key_files, unlock_fixture};

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) use super::recovery_archive_custody::assert_archive_loaders_refuse;
