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

fn open_policy(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.read(true).open(path)
}

pub(crate) fn read_policy(data_dir: &Path, purpose: PolicyRead) -> anyhow::Result<toml::Table> {
    use std::io::{Error, ErrorKind};
    let label = match purpose {
        PolicyRead::Gateway => "Web gateway config.toml",
        PolicyRead::SettingsUpdate => "config.toml",
    };
    let file = match open_policy(&data_dir.join("config.toml")) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(toml::Table::new()),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!("{label} cannot be a symbolic link"),
            )
            .into());
        }
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    #[cfg(windows)]
    let regular = elastos_bundle_identity::entry_kind(&meta)
        == elastos_bundle_identity::EntryKind::RegularFile;
    #[cfg(not(windows))]
    let regular = meta.is_file();
    if !regular {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            format!("{label} must be a regular file"),
        )
        .into());
    }

    // A first-run or older Home can have shared settings. Only a gateway
    // section needs ownership proof, both at startup and before a 0600 save.
    let table = parse(file)?;
    if table
        .get("carrier")
        .and_then(|c| c.get("web_gateway"))
        .is_some()
    {
        #[cfg(all(
            any(target_os = "linux", target_os = "macos"),
            not(elastos_unsupported_os_check)
        ))]
        crate::carrier_www::require_private(
            &meta,
            nix::unistd::geteuid().as_raw(),
            "web gateway config.toml",
        )?;
        #[cfg(not(all(
            any(target_os = "linux", target_os = "macos"),
            not(elastos_unsupported_os_check)
        )))]
        return Err(Error::new(
            ErrorKind::Unsupported,
            "This system cannot verify web gateway file ownership",
        )
        .into());
    }
    Ok(table)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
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

#[cfg(test)]
#[tokio::test]
async fn web_gateway_accepts_first_run_and_legacy_settings_without_egress() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert!(elastos_runtime::bootstrap::RuntimeConfig::load(dir.path()).1);
    for body in [
        std::fs::read_to_string(&path).unwrap(),
        "browser_exit_number = '01-02'\n[carrier]\nlabel = 'My Home: 🔑'".into(),
    ] {
        std::fs::write(&path, &body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(
            crate::carrier::web_gateway_policy::load_from_data_dir(dir.path())
                .unwrap()
                .is_empty()
        );
        let key = ed25519_dalek::SigningKey::from_bytes(&[112; 32]);
        let err = crate::carrier::start_carrier_node(&key, "invalid", dir.path().to_owned())
            .await
            .err()
            .expect("identity check before bind");
        assert_eq!(
            err.to_string(),
            "Carrier DID must be one canonical Ed25519 did:key"
        );
        assert_eq!(
            read_policy(dir.path(), PolicyRead::SettingsUpdate).unwrap(),
            body.parse::<toml::Table>().unwrap()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    }
}

#[cfg(all(test, unix))]
#[test]
fn web_gateway_only_checks_the_exact_policy_key() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let body = "[carrier]\nwebGateway = 'web_gateway'\nWEB_GATEWAY = {}\nweb_gateways = {}";
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    for purpose in [PolicyRead::Gateway, PolicyRead::SettingsUpdate] {
        assert_eq!(
            read_policy(dir.path(), purpose).unwrap(),
            body.parse::<toml::Table>().unwrap()
        );
    }
    std::fs::write(&path, "carrier.'web_gateway' = {}").unwrap();
    for purpose in [PolicyRead::Gateway, PolicyRead::SettingsUpdate] {
        let err = read_policy(dir.path(), purpose).unwrap_err();
        let kind = if cfg!(all(
            any(target_os = "macos", target_os = "linux"),
            not(elastos_unsupported_os_check)
        )) {
            std::io::ErrorKind::PermissionDenied
        } else {
            std::io::ErrorKind::Unsupported
        };
        assert_eq!(err.downcast_ref::<std::io::Error>().unwrap().kind(), kind);
    }
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn web_gateway_settings_errors_name_only_the_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;
    let target = dir.path().join("settings");
    std::fs::write(&target, "dev_mode = true").unwrap();
    symlink(&target, &path).unwrap();
    let refuse = |message: &str| {
        let err = read_policy(dir.path(), PolicyRead::SettingsUpdate).unwrap_err();
        assert_eq!(err.to_string(), message);
        assert_eq!(
            err.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::InvalidInput
        );
    };
    #[cfg(unix)]
    refuse("config.toml cannot be a symbolic link");
    #[cfg(windows)]
    refuse("config.toml must be a regular file");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    refuse("config.toml must be a regular file");
    assert!(path.is_dir());
}

#[cfg(all(
    test,
    any(
        not(any(target_os = "linux", target_os = "macos")),
        elastos_unsupported_os_check
    )
))]
#[test]
fn web_gateway_requires_platform_ownership_checks() {
    let dir = tempfile::tempdir().unwrap();
    let load = crate::carrier::web_gateway_policy::load_from_data_dir;
    assert!(load(dir.path()).unwrap().is_empty());
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "dev_mode = true").unwrap();
    assert!(load(dir.path()).unwrap().is_empty());
    #[cfg(unix)]
    update(dir.path(), |_| Ok(())).unwrap();
    std::fs::write(&path, "[carrier.web_gateway]").unwrap();
    let error = load(dir.path()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "This system cannot verify web gateway file ownership"
    );
    let save = update(dir.path(), |_| panic!("edit ran before refusal")).unwrap_err();
    assert_eq!(save.to_string(), error.to_string());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[carrier.web_gateway]"
    );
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
