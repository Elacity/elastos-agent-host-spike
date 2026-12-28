//! Windows installs no local AI engine, so no sealed folder is there to open first.
use std::{fs, path::Path};

pub(super) const REMOVAL_PREFIX: &str = ".elastos.removing.";

pub(crate) fn remove_protected_tree(path: &Path) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path)?,
        Ok(_) => fs::remove_file(path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
