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

pub fn browser_exit_binding(data_dir: &Path) -> anyhow::Result<exit_provider::ExitBinding> {
    let table = read(data_dir)?;
    let Some(number) = table.get("browser_exit_number") else {
        return Ok(exit_provider::ExitBinding::default());
    };
    let number = number
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("browser_exit_number must be a string"))?;
    exit_provider::ExitBinding::numbered(number).map_err(anyhow::Error::msg)
}

/// A busy writer fails before reading or changing settings. Callers can retry.
pub fn update(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    // Keep the lock, read and replacement on the same Home.
    let data_dir = &std::fs::canonicalize(data_dir)?;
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
    crate::auth::atomic_write(&data_dir.join("config.toml"), text.as_bytes())
}

#[cfg(test)]
pub(crate) fn exit_cases() -> impl IntoIterator<Item = (&'static str, &'static str, bool)> {
    let bound = "browser_exit_number = '01-02'";
    let numbered = "elastos://exit:01-02/open_stream";
    let alias = "elastos://exit/open_stream";
    [
        ("", alias, true),
        (bound, alias, true),
        (bound, numbered, true),
        ("", numbered, false),
        (bound, "elastos://exit:1-2/open_stream", false),
        (bound, "elastos://EXIT:01-02/open_stream", false),
        (bound, "elastos://peer/browser-exit", false),
        ("browser_exit_number = 1", alias, false),
        ("browser_exit_number = '1--2'", alias, false),
        ("[invalid", numbered, false),
    ]
}
