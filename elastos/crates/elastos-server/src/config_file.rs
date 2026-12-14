//! Shared config writers own one cross-process lock, including fresh source Homes.
use std::io::Read as _;
use std::path::Path;

pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

pub fn read(data_dir: &Path) -> anyhow::Result<toml::Table> {
    let file = match std::fs::File::open(data_dir.join("config.toml")) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(error) => return Err(error.into()),
    };
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
    anyhow::ensure!(
        text.len() as u64 <= MAX_CONFIG_BYTES,
        "config.toml exceeds size limit"
    );
    Ok(text.parse()?)
}

/// A busy writer fails before reading or changing settings. Callers can retry.
pub fn update(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    write_locked(data_dir, change)
}

pub(crate) fn update_carrier_selection(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    update(data_dir, change)
}

fn write_locked(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(data_dir.join(".config.lock"))?;
    anyhow::ensure!(file.metadata()?.is_file(), "config lock must be a file");
    let _lock = crate::host_lock::FileLock::try_exclusive(file)?;
    let _installed = crate::install_transaction::acquire_installed_writer(data_dir)?;
    let mut config = read(data_dir)?;
    change(&mut config)?;
    let text = toml::to_string(&config)?;
    anyhow::ensure!(
        text.len() as u64 <= MAX_CONFIG_BYTES,
        "config.toml exceeds size limit"
    );
    replace_config_bytes(&data_dir.join("config.toml"), text.as_bytes())
}

fn replace_config_bytes(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        replace_config_bytes_unix(path, bytes)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, bytes);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "unsupported on this platform",
        )
        .into())
    }
}

#[cfg(unix)]
fn replace_config_bytes_unix(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use rand::RngCore as _;
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("config path has no file name"))?;
    let temp = path.with_file_name(format!(
        ".{file_name}.{:016x}.tmp",
        rand::thread_rng().next_u64()
    ));
    let published = (|| -> anyhow::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let parent = open_config_parent(path)?;
        // Keep the original inode until the new name is durable. Both writer
        // locks stay held through rollback, including a first write.
        let previous = temp.with_extension("previous");
        let existed = match std::fs::hard_link(path, &previous) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        let renamed = std::fs::rename(&temp, path);
        if renamed.is_ok() {
            if let Err(error) = sync_config_parent(&parent, path) {
                use anyhow::Context as _;
                if existed {
                    std::fs::rename(&previous, path)
                } else {
                    std::fs::remove_file(path)
                }
                .context(
                    "Directory sync and rollback failed. Check config.toml before retrying.",
                )?;
                parent
                    .sync_all()
                    .context("Could not sync the restored configuration")?;
                return Err(error);
            }
        }
        if existed {
            let _ = std::fs::remove_file(previous);
        }
        renamed?;
        Ok(())
    })();
    if published.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    published
}

#[cfg(unix)]
fn open_config_parent(path: &Path) -> anyhow::Result<std::fs::File> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("config path has no parent"))?;
    #[cfg(test)]
    if take_config_parent_failure(path, ParentStep::Open) {
        anyhow::bail!("parent directory open failed");
    }
    let file = std::fs::File::open(parent)?;
    anyhow::ensure!(
        file.metadata()?.is_dir(),
        "config parent must be a directory"
    );
    Ok(file)
}

#[cfg(all(test, unix))]
#[derive(PartialEq)]
pub(crate) enum ParentStep {
    Open,
    Sync,
}

#[cfg(all(test, unix))]
static CONFIG_PARENT_FAILURE: std::sync::Mutex<Option<(std::path::PathBuf, ParentStep)>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, unix))]
pub(crate) fn fail_next_config_parent(path: &Path, step: ParentStep) {
    *CONFIG_PARENT_FAILURE.lock().unwrap() = Some((path.to_path_buf(), step));
}

#[cfg(all(test, unix))]
fn take_config_parent_failure(path: &Path, step: ParentStep) -> bool {
    let mut armed = CONFIG_PARENT_FAILURE.lock().unwrap();
    let failed = armed.as_ref().is_some_and(|(p, s)| p == path && *s == step);
    if failed {
        *armed = None;
    }
    failed
}

#[cfg(unix)]
fn sync_config_parent(parent: &std::fs::File, _path: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;
    // A pipe forces the actual sync_all call to fail. Keep the directory
    // handle available to sync the restored name.
    #[cfg(test)]
    let parent = if take_config_parent_failure(_path, ParentStep::Sync) {
        std::fs::File::from(std::os::fd::OwnedFd::from(std::io::pipe()?.0))
    } else {
        parent.try_clone()?
    };
    let result = parent.sync_all();
    #[cfg(test)]
    note_config_parent_sync(_path);
    result.context("parent directory sync failed")
}

#[cfg(all(test, unix))]
static CONFIG_PARENT_SYNCS: std::sync::Mutex<Vec<(std::path::PathBuf, Vec<u8>)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(all(test, unix))]
fn note_config_parent_sync(path: &Path) {
    let bytes = std::fs::read(path).unwrap_or_default();
    CONFIG_PARENT_SYNCS
        .lock()
        .unwrap()
        .push((path.to_path_buf(), bytes));
}

#[cfg(all(test, unix))]
pub(crate) fn config_parent_syncs(path: &Path) -> Vec<Vec<u8>> {
    CONFIG_PARENT_SYNCS
        .lock()
        .unwrap()
        .iter()
        .filter(|(seen, _)| seen.as_path() == path)
        .map(|(_, bytes)| bytes.clone())
        .collect()
}
