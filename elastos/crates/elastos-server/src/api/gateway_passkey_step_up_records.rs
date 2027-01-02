//! How the records of a passkey step-up lie on disk: private folders, a name that
//! is a digest, a whole file at once, and a strict reader.

use super::*;

pub(super) fn read_strict_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    label: &str,
) -> anyhow::Result<T> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        ErrorKind::Unsupported,
        "passkey step-up record custody is unsupported on Windows",
    ))?;
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| anyhow::anyhow!("{label} is unavailable"))?;
    if !metadata.file_type().is_file() || metadata.len() > 64 * 1024 {
        anyhow::bail!("malformed {label}");
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW);
    let mut file = options
        .open(path)
        .map_err(|_| anyhow::anyhow!("malformed {label}"))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        anyhow::bail!("malformed {label}");
    }
    set_private_open_file_permissions(&file)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    (&mut file).take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 64 * 1024 {
        anyhow::bail!("malformed {label}");
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("malformed {label}"))
}

pub(super) fn persist_new_json<T>(
    path: &Path,
    value: &T,
    label: &str,
    validate_existing: impl FnOnce(&T) -> anyhow::Result<()>,
) -> anyhow::Result<()>
where
    T: Serialize + serde::de::DeserializeOwned,
{
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("passkey step-up state root is unavailable"))?;
    ensure_private_record_root(parent)?;
    let record_digest = committed_record_digest(
        path.file_name()
            .ok_or_else(|| anyhow::anyhow!("passkey step-up state path has no file name"))?,
    )
    .ok_or_else(|| anyhow::anyhow!("invalid passkey step-up state path"))?;
    let bytes = serde_json::to_vec_pretty(value)?;
    if bytes.len() > 64 * 1024 {
        anyhow::bail!("{label} is too large");
    }
    let (staging_path, mut staging_file) = create_staging_file(parent, record_digest)?;
    let staged = (|| -> anyhow::Result<()> {
        staging_file.write_all(&bytes)?;
        staging_file.sync_all()?;
        Ok(())
    })();
    drop(staging_file);
    if let Err(err) = staged {
        remove_staging_and_sync(&staging_path, parent)?;
        return Err(err);
    }

    match std::fs::hard_link(&staging_path, path) {
        Ok(()) => {
            set_private_file_permissions(path)?;
            remove_staging_and_sync(&staging_path, parent)?;
            Ok(())
        }
        Err(publish_err) => {
            remove_staging_and_sync(&staging_path, parent)?;
            if publish_err.kind() == ErrorKind::AlreadyExists {
                let existing: T = read_strict_json(path, label)?;
                validate_existing(&existing)?;
            }
            Err(publish_err.into())
        }
    }
}

fn create_staging_file(parent: &Path, record_digest: &str) -> anyhow::Result<(PathBuf, File)> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        ErrorKind::Unsupported,
        "passkey step-up private staging is unsupported on Windows",
    ))?;
    for _ in 0..8 {
        let nonce = gateway_home_token::uuid_like_token();
        let path = parent.join(format!(
            "{PASSKEY_STEP_UP_STAGING_PREFIX}{record_digest}-{nonce}{PASSKEY_STEP_UP_STAGING_SUFFIX}"
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        match options.open(&path) {
            Ok(file) => {
                if !file.metadata()?.is_file() {
                    anyhow::bail!("passkey step-up staging entry is not a regular file");
                }
                set_private_file_permissions(&path)?;
                return Ok((path, file));
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    anyhow::bail!("passkey step-up staging capacity exceeded")
}

fn remove_staging_and_sync(path: &Path, parent: &Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        ErrorKind::Unsupported,
        "passkey step-up private staging cleanup is unsupported on Windows",
    ))?;
    std::fs::remove_file(path)?;
    sync_directory(parent)
}

pub(super) fn committed_record_paths(root: &Path, label: &str) -> anyhow::Result<Vec<PathBuf>> {
    ensure_private_record_root(root)?;
    let mut committed = Vec::new();
    let mut removed_staging = false;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("malformed {label}"))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if is_private_staging_name(&name) {
            if metadata.file_type().is_symlink() || metadata.file_type().is_file() {
                std::fs::remove_file(path)?;
                removed_staging = true;
                continue;
            }
            anyhow::bail!("malformed {label}");
        }
        if committed_record_digest(OsStr::new(&name)).is_none()
            || metadata.file_type().is_symlink()
            || !metadata.file_type().is_file()
        {
            anyhow::bail!("malformed {label}");
        }
        committed.push(path);
    }
    if removed_staging {
        sync_directory(root)?;
    }
    Ok(committed)
}

fn committed_record_digest(name: &OsStr) -> Option<&str> {
    let name = name.to_str()?;
    let digest = name.strip_suffix(".json")?;
    is_lower_hex(digest, 64).then_some(digest)
}

pub(super) fn is_private_staging_name(name: &str) -> bool {
    let Some(body) = name
        .strip_prefix(PASSKEY_STEP_UP_STAGING_PREFIX)
        .and_then(|value| value.strip_suffix(PASSKEY_STEP_UP_STAGING_SUFFIX))
    else {
        return false;
    };
    let Some((record_digest, nonce)) = body.split_once('-') else {
        return false;
    };
    is_lower_hex(record_digest, 64) && is_lower_hex(nonce, 32)
}

fn is_lower_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn ensure_private_record_root(root: &Path) -> anyhow::Result<()> {
    let state = root
        .parent()
        .ok_or_else(|| anyhow::anyhow!("passkey step-up state root is unavailable"))?;
    ensure_private_directory(state)?;
    ensure_private_directory(root)
}

fn ensure_private_directory(path: &Path) -> anyhow::Result<()> {
    #[cfg(windows)]
    Err::<(), _>(std::io::Error::new(
        ErrorKind::Unsupported,
        "passkey step-up record custody is unsupported on Windows",
    ))?;
    let (metadata, created) = match std::fs::symlink_metadata(path) {
        Ok(metadata) => (metadata, false),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            let mut builder = builder;
            #[cfg(unix)]
            builder.mode(0o700);
            match builder.create(path) {
                Ok(()) => (std::fs::symlink_metadata(path)?, true),
                Err(create_err) if create_err.kind() == ErrorKind::AlreadyExists => {
                    (std::fs::symlink_metadata(path)?, false)
                }
                Err(create_err) => return Err(create_err.into()),
            }
        }
        Err(err) => return Err(err.into()),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        anyhow::bail!("passkey step-up state path must use regular non-symlink directories");
    }
    set_private_directory_permissions(path)?;
    sync_directory(path)?;
    if created {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("passkey step-up state root is unavailable"))?;
        sync_directory(parent)?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_private_directory_permissions(path: &Path) -> anyhow::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_directory_permissions(_path: &Path) -> anyhow::Result<()> {
    anyhow::bail!("passkey step-up directory custody is unsupported on Windows")
}

#[cfg(unix)]
fn set_private_file_permissions(path: &Path) -> anyhow::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_file_permissions(_path: &Path) -> anyhow::Result<()> {
    anyhow::bail!("passkey step-up file custody is unsupported on Windows")
}

#[cfg(unix)]
fn set_private_open_file_permissions(file: &File) -> anyhow::Result<()> {
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_private_open_file_permissions(_file: &File) -> anyhow::Result<()> {
    anyhow::bail!("passkey step-up file custody is unsupported on Windows")
}

#[cfg(unix)]
pub(super) fn sync_directory(path: &Path) -> anyhow::Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn sync_directory(_path: &Path) -> anyhow::Result<()> {
    anyhow::bail!("passkey step-up directory sync is unsupported on Windows")
}
