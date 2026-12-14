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
    write_locked(data_dir, change, crate::auth::atomic_write)
}

/// Saves a Carrier choice. The parent directory is synced before rename, so a
/// sync failure leaves `config.toml` byte-identical.
pub(crate) fn update_carrier_selection(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    write_locked(data_dir, change, replace_config_bytes)
}

fn write_locked(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
    write: fn(&Path, &[u8]) -> anyhow::Result<()>,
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
    write(&data_dir.join("config.toml"), text.as_bytes())
}

fn replace_config_bytes(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        replace_config_bytes_unix(path, bytes)
    }
    #[cfg(not(unix))]
    {
        crate::auth::atomic_write(path, bytes)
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
        sync_config_parent(path)?;
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if published.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    published
}

#[cfg(unix)]
fn sync_config_parent(path: &Path) -> anyhow::Result<()> {
    #[cfg(test)]
    if take_config_parent_sync_failure(path) {
        anyhow::bail!("parent directory sync failed");
    }
    crate::auth_state_files::sync_parent_directory(path)
}

#[cfg(all(test, unix))]
static CONFIG_PARENT_SYNC_FAILURE: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, unix))]
pub(crate) fn fail_next_config_parent_sync(path: &Path) {
    *CONFIG_PARENT_SYNC_FAILURE.lock().unwrap() = Some(path.to_path_buf());
}

#[cfg(all(test, unix))]
fn take_config_parent_sync_failure(path: &Path) -> bool {
    let mut armed = CONFIG_PARENT_SYNC_FAILURE.lock().unwrap();
    let failed = armed.as_deref() == Some(path);
    if failed {
        *armed = None;
    }
    failed
}
