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
    parse(file)
}

fn parse(file: std::fs::File) -> anyhow::Result<toml::Table> {
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
    anyhow::ensure!(
        text.len() as u64 <= MAX_CONFIG_BYTES,
        "config.toml exceeds size limit"
    );
    Ok(text.parse()?)
}

pub(crate) enum PolicyRead {
    Gateway,
    SettingsUpdate,
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    not(elastos_unsupported_os_check)
))]
fn open_policy(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    not(elastos_unsupported_os_check)
))]
pub(crate) fn read_policy(data_dir: &Path, purpose: PolicyRead) -> anyhow::Result<toml::Table> {
    use std::io::{Error, ErrorKind};
    let file = match open_policy(&data_dir.join("config.toml")) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Web gateway config.toml cannot be a symbolic link",
            )
            .into());
        }
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Web gateway config.toml must be a regular file",
        )
        .into());
    }
    let private = crate::carrier_www::require_private(
        &meta,
        nix::unistd::geteuid().as_raw(),
        "web gateway config.toml",
    );
    // Settings saves replace the file with mode 0600. Preserve unrelated settings,
    // but never promote a shared gateway policy to an owner-only one.
    if matches!(purpose, PolicyRead::SettingsUpdate) {
        let table = parse(file)?;
        if table
            .get("carrier")
            .and_then(|c| c.get("web_gateway"))
            .is_some()
        {
            private?;
        }
        return Ok(table);
    }
    private?;
    parse(file)
}

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos"),
    not(elastos_unsupported_os_check)
)))]
pub(crate) fn read_policy(data_dir: &Path, _: PolicyRead) -> anyhow::Result<toml::Table> {
    use std::io::{Error, ErrorKind};
    match data_dir.join("config.toml").symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(Error::new(
            ErrorKind::Unsupported,
            "This system cannot verify web gateway file ownership",
        )
        .into()),
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos"),
    not(elastos_unsupported_os_check)
))]
#[test]
fn web_gateway_open_is_nonblocking_and_reads_the_original_file() {
    use nix::fcntl::{fcntl, FcntlArg};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    crate::auth::atomic_write(&path, b"label = 'original'").unwrap();
    let file = open_policy(&path).unwrap();
    assert_ne!(
        fcntl(&file, FcntlArg::F_GETFL).unwrap() & libc::O_NONBLOCK,
        0
    );
    crate::auth::atomic_write(&path, b"label = 'replacement'").unwrap();
    assert_eq!(parse(file).unwrap()["label"].as_str(), Some("original"));
}

#[cfg(all(test, any(not(unix), elastos_unsupported_os_check)))]
#[test]
fn web_gateway_requires_platform_ownership_checks() {
    let dir = tempfile::tempdir().unwrap();
    let load = crate::carrier::web_gateway_policy::load_from_data_dir;
    assert!(load(dir.path()).unwrap().is_empty());
    std::fs::write(dir.path().join("config.toml"), "[carrier.web_gateway]").unwrap();
    let error = load(dir.path()).unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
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
    let mut config = read_policy(data_dir, PolicyRead::SettingsUpdate)?;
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
