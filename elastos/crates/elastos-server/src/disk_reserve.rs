//! A small file that Home gives up when the disk is full. Emptying Trash is
//! recorded before a file goes, and that record needs room to be saved.

use rand::RngCore as _;
use std::path::{Path, PathBuf};

/// Room for a few saves of the sign-in file and of Library's own records.
const BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("ElastOS/System/full-disk-reserve")
}

/// What the disk still has, when it tells.
fn room(data_dir: &Path) -> Option<u128> {
    let space = crate::install_transaction::volume_space(data_dir);
    space.ok().map(|(_, available)| available)
}

/// Makes the file when it is missing and the disk has plenty of room.
pub(crate) fn keep(data_dir: &Path) {
    let path = path(data_dir);
    let plenty = room(data_dir).is_some_and(|room| room > 8 * BYTES as u128);
    let Some(folder) = path.parent().filter(|folder| folder.is_dir()) else {
        return;
    };
    if path.exists() || !plenty {
        return;
    }
    // Real bytes: a disk may store a file of zeros without using any room.
    let mut bytes = vec![0; BYTES];
    rand::thread_rng().fill_bytes(&mut bytes);
    let made = tempfile::NamedTempFile::new_in(folder).and_then(|mut file| {
        std::io::Write::write_all(&mut file, &bytes)?;
        file.as_file().sync_all()?;
        file.persist(&path).map_err(|error| error.error)
    });
    if let Err(error) = made {
        tracing::warn!(%error, "Home could not keep room for a full disk");
    }
}

/// Before work that frees room. Only a full disk costs the file.
pub(crate) fn give_up_when_full(data_dir: &Path) {
    if room(data_dir).is_some_and(|room| room < BYTES as u128) {
        let _ = std::fs::remove_file(path(data_dir));
    }
}
