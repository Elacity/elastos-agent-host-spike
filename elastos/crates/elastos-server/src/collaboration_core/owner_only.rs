//! Folders and files that only the owner of this Home may read.

use super::*;

/// Windows cannot fsync a directory through `File::open`, and this state
/// is only durable when that fsync completes. Refuse the write and the sync
/// before either one creates or renames a file.
pub(super) fn refuse_non_unix_collaboration_state_custody() -> anyhow::Result<()> {
    #[cfg(not(unix))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "collaboration state directory custody is unsupported on Windows",
        )
        .into())
    }
    #[cfg(unix)]
    {
        Ok(())
    }
}

pub(crate) fn ensure_owner_only_directory(path: &Path) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => validate_owner_only_directory(path, &metadata),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            let mut builder = fs::DirBuilder::new();
            #[cfg(not(unix))]
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err.into()),
            }
            let metadata = fs::symlink_metadata(path)?;
            validate_owner_only_directory(path, &metadata)
        }
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn validate_owner_only_directory(
    path: &Path,
    metadata: &fs::Metadata,
) -> anyhow::Result<()> {
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        anyhow::bail!(
            "collaboration state directory is not a real directory: {}",
            path.display()
        );
    }
    validate_owner_and_mode(path, metadata, 0o077)
}

pub(crate) fn validate_owner_only_regular_file(
    path: &Path,
    metadata: &fs::Metadata,
) -> anyhow::Result<()> {
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!(
            "collaboration state path is not a regular file: {}",
            path.display()
        );
    }
    validate_owner_and_mode(path, metadata, 0o077)
}

fn validate_owner_and_mode(
    path: &Path,
    metadata: &fs::Metadata,
    forbidden_mode: u32,
) -> anyhow::Result<()> {
    #[cfg(not(unix))]
    {
        let _ = (path, metadata, forbidden_mode);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & forbidden_mode != 0 {
            anyhow::bail!(
                "collaboration state path is not owner-only: {}",
                path.display()
            );
        }
    }
    Ok(())
}

/// Opens or creates an owner-only lock file and waits for its exclusive lock.
pub(crate) fn lock_owner_only_file(path: &Path) -> anyhow::Result<FileLock> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    validate_owner_only_regular_file(path, &file.metadata()?)?;
    Ok(FileLock::exclusive(file)?)
}
