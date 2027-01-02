//! A small file that Home gives up when the disk is full. Emptying Trash is
//! recorded before a file goes, and that record needs room to be saved. So does
//! the sign-in or the unlock of whoever comes to make room.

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

/// Makes the file when it is missing and the disk has room for it. Every start,
/// sign-in and unlock comes here, and all work that frees room, also when it did
/// not end well: the next full disk needs the file again. Right after Home gave it
/// up there is too little room, so nobody loses again what they just got.
pub(crate) fn keep(data_dir: &Path) {
    let path = path(data_dir);
    let plenty = room(data_dir).is_some_and(|room| room > 2 * BYTES as u128);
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

/// Before work that frees room, or that lets somebody in to do it, and after the
/// last look that can still refuse them. Only a full disk costs the file.
pub(crate) fn give_up_when_full(data_dir: &Path) {
    give_up_when_full_for(data_dir, || true);
}

/// The same for a caller that has not yet looked whether this may happen. What
/// waited for an unlock is written first, and gets the room only when somebody typed
/// the right passphrase: they may come to make room. A Home that opens by itself
/// leaves it for the person who signs in.
pub(crate) fn give_up_when_full_for(data_dir: &Path, allowed: impl FnOnce() -> bool) {
    if room(data_dir).is_some_and(|room| room < BYTES as u128) && allowed() {
        let _ = std::fs::remove_file(path(data_dir));
    }
}

/// A Home that has the file, on a disk without room.
#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::install_transaction::tests::{hold_available_bytes, LowDiskGuard};

    /// Makes the file, whatever room this computer has.
    pub(crate) fn kept(data_dir: &Path) -> PathBuf {
        let path = path(data_dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"room").unwrap();
        path
    }

    /// A small disk keeps the file too. What Home gave up is not taken back at once.
    #[test]
    fn the_file_is_made_again_as_soon_as_there_is_room_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let reserve = kept(dir);
        let size = BYTES as u128;
        let with = |room: u128| hold_available_bytes(dir, room);
        {
            let _full = with(size - 1);
            give_up_when_full(dir);
            assert!(!reserve.exists());
        }
        // At most this much is free after Home gave the file up.
        {
            let _just_given = with(2 * size);
            keep(dir);
            assert!(!reserve.exists());
        }
        let _room = with(2 * size + 1);
        keep(dir);
        assert_eq!(reserve.metadata().unwrap().len(), BYTES as u64);
        give_up_when_full(dir);
        assert!(reserve.exists());
    }

    /// On this thread the disk has no room. The next save of the sign-in file
    /// fails while the file is there.
    pub(crate) fn full(data_dir: &Path) -> LowDiskGuard {
        let held = path(data_dir);
        let save = move |_: &Path| match held.exists() {
            true => Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into()),
            false => Ok(()),
        };
        let hooks = crate::auth_state_files::AUTH_STATE_WRITE_HOOKS.get_or_init(Default::default);
        let sign_in_file = crate::auth::auth_state_path(data_dir).unwrap();
        hooks.lock().unwrap().insert(sign_in_file, Box::new(save));
        hold_available_bytes(data_dir, 0)
    }
}
