//! The folder of this feature: private to its owner, changed by one program at
//! a time, and never left half written.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn private_folder(at: &Path) -> io::Result<()> {
    let mut folder = fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(at)
}

pub(crate) fn private_file(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

/// Held as long as the value lives. Two programs of one Home take turns.
pub(crate) struct Turn {
    _held: File,
}

pub(crate) fn turn(at: &Path, name: &str) -> io::Result<Turn> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = private_file(&mut options).open(at.join(name))?;
    file.lock()?;
    Ok(Turn { _held: file })
}

/// Writes a whole new file and then puts it in the old one's place.
pub(crate) fn replace(at: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    prepare(at, name, bytes)?;
    put(at, name)
}

/// The whole new file, beside the old one. Nothing has changed yet.
pub(crate) fn prepare(at: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let fresh = at.join(format!("{name}.new"));
    match fs::remove_file(&fresh) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = private_file(&mut options).open(&fresh)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Puts the file that was prepared in the old one's place.
pub(crate) fn put(at: &Path, name: &str) -> io::Result<()> {
    fs::rename(at.join(format!("{name}.new")), at.join(name))?;
    #[cfg(unix)]
    File::open(at)?.sync_all()?;
    Ok(())
}
