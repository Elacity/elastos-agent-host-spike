//! Where a household keeps its things.
//!
//! ```text
//! record/        only the door reads and writes here
//!   household.json
//! meeting/door   where the keepers reach the door
//! program/       the program for everybody (only with accounts of their own)
//! places/1/      only the keeper of place 1 and that person's Home
//!   card.json
//!   home/
//! ```

use crate::account::Account;
use anyhow::{ensure, Context as _, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs::DirBuilder;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

const MAX_RECORD: u64 = 1024 * 1024;

/// Room for a socket's path on every system we run on.
const MAX_SOCKET_PATH: usize = 100;

#[derive(Clone, Debug)]
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn record(&self) -> PathBuf {
        self.0.join("record")
    }

    pub fn meeting_point(&self) -> PathBuf {
        self.0.join("meeting/door")
    }

    pub fn program(&self) -> PathBuf {
        self.0.join("program")
    }

    pub fn place(&self, place: u8) -> PathBuf {
        self.0.join("places").join(place.to_string())
    }

    /// Makes what is missing. With accounts (`first`) each folder then belongs
    /// to its own account, also the places that nobody lives in yet.
    pub fn prepare(&self, places: u8, first: Option<u32>) -> Result<()> {
        let length = self.meeting_point().as_os_str().len();
        ensure!(
            length <= MAX_SOCKET_PATH,
            "the path of the household folder is too long. Choose a shorter one with --folder"
        );
        let shared = if first.is_some() { 0o711 } else { 0o700 };
        make(&self.0, shared, None)?;
        let door = first.map(Account::of_the_door);
        make(&self.record(), 0o700, door)?;
        make(&self.0.join("meeting"), shared, door)?;
        make(&self.0.join("places"), shared, None)?;
        for place in 1..=places {
            let account = first.map(|first| Account::of_place(first, place));
            make(&self.place(place), 0o700, account)?;
        }
        Ok(())
    }
}

fn make(path: &Path, mode: u32, account: Option<Account>) -> Result<()> {
    match DirBuilder::new().mode(mode).create(path) {
        Ok(()) => {
            // The process may refuse more than the mode says (umask).
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
            if let Some(account) = account {
                account.owns(path)?;
            }
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let parent = path
                .parent()
                .context("the household folder has no parent")?;
            std::fs::create_dir_all(parent)?;
            return make(path, mode, account);
        }
        Err(error) => return Err(error).with_context(|| format!("cannot make {}", path.display())),
    }
    let found = std::fs::symlink_metadata(path)?;
    let owner = account.map_or_else(|| nix::unistd::geteuid().as_raw(), |account| account.0);
    ensure!(
        found.is_dir() && found.uid() == owner && found.mode() & 0o777 == mode,
        "{} is not as the household left it: it belongs to somebody else, or others may use it",
        path.display()
    );
    Ok(())
}

/// Reads one of the household's own files. None: it is not there.
pub fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let found = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        found => found?,
    };
    ensure!(
        found.is_file() && found.len() <= MAX_RECORD,
        "{} is not a file of this household",
        path.display()
    );
    let bytes = zeroize::Zeroizing::new(std::fs::read(path)?);
    let value = serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is damaged. Nothing was changed", path.display()))?;
    Ok(Some(value))
}

/// Replaces it in one step, so a stop leaves the old one or the new one.
pub fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    elastos_common::durable_file::replace(path, &bytes, Some(0o600))
        .with_context(|| format!("cannot save {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_place_is_ready_and_closed_before_anybody_comes() {
        let base = tempfile::tempdir().unwrap();
        let folder = Folder(base.path().join("deep/household"));
        folder.prepare(3, None).unwrap();
        for place in 1..=3 {
            let mode = std::fs::metadata(folder.place(place)).unwrap().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        folder.prepare(4, None).unwrap();
        assert!(folder.place(4).is_dir());
    }

    #[test]
    fn a_folder_that_others_may_use_is_refused() {
        let base = tempfile::tempdir().unwrap();
        let folder = Folder(base.path().join("household"));
        folder.prepare(2, None).unwrap();
        let open = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(folder.place(2), open).unwrap();
        let error = folder.prepare(2, None).unwrap_err().to_string();
        assert!(error.contains("not as the household left it"), "{error}");
        // A link in the place of a folder is refused too.
        std::fs::remove_dir(folder.place(2)).unwrap();
        std::os::unix::fs::symlink(folder.place(1), folder.place(2)).unwrap();
        assert!(folder.prepare(2, None).is_err());
    }

    #[test]
    fn a_damaged_record_is_named_and_not_replaced() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("card.json");
        assert!(read::<serde_json::Value>(&path).unwrap().is_none());
        std::fs::write(&path, "{").unwrap();
        let error = read::<serde_json::Value>(&path).unwrap_err().to_string();
        assert!(error.contains("damaged"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    }
}
