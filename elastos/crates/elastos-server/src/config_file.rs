//! Shared config writers own one cross-process lock, including fresh source Homes.
use std::io::Read as _;
use std::path::Path;

pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

pub fn read(data_dir: &Path) -> anyhow::Result<toml::Table> {
    #[cfg(all(test, unix))]
    crate::collaboration_direct_messages::numbers::tests::count_read(data_dir, "config");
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

/// The switch of the command set for people. A Home without this line, or with
/// a file it cannot read, does not have the command set.
pub const COMMAND_SET: &str = "command_set";
/// Where Homes on one computer meet for it, when it is not the usual folder.
pub const COMMAND_SET_FOLDER: &str = "command_set_folder";

/// Reads that switch once, when a program of this Home starts. The process that
/// runs apps asks the Home that started it. `docs/COMMAND_SET.md` says more.
pub fn read_command_set_switch(data_dir: &Path) {
    let home = crate::api::gateway::home_launch_auth_data_dir(data_dir);
    let chosen = read(&home).is_ok_and(|config| {
        let switch = config.get(COMMAND_SET);
        switch.and_then(toml::Value::as_bool) == Some(true)
    });
    if chosen && cfg!(unix) {
        elastos_common::command_set::turn_on();
    }
}

/// The one switch for Elastos Numbers (`docs/ELASTOS_NUMBERS.md`). Without it
/// Home knows no numbers.
pub const NUMBERS_KEY: &str = "elastos_numbers";

/// Who keeps the book of numbers that this Home asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumberKeeper {
    ThisHome,
    /// The Home with this device.
    Home(String),
    /// The connection module in use.
    Connection,
}

impl NumberKeeper {
    /// The value of the switch. `None` is off.
    pub fn read(value: &str) -> anyhow::Result<Option<Self>> {
        Ok(match value {
            "off" => None,
            "here" => Some(Self::ThisHome),
            "connection" => Some(Self::Connection),
            home => {
                anyhow::ensure!(
                    elastos_identity::decode_did_key(home).is_ok(),
                    "{NUMBERS_KEY} is off, here, connection or the device ID of a Home"
                );
                Some(Self::Home(home.to_string()))
            }
        })
    }
}

pub fn number_keeper(data_dir: &Path) -> anyhow::Result<Option<NumberKeeper>> {
    match read(data_dir)?.get(NUMBERS_KEY) {
        None => Ok(None),
        Some(value) => NumberKeeper::read(value.as_str().unwrap_or_default()),
    }
}

/// A busy writer fails before reading or changing settings. Callers can retry.
pub fn update(
    data_dir: &Path,
    change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    Writer::adding(data_dir)?.change(change)
}

/// Everything that one settings change needs, held from here to its end.
pub(crate) struct Writer {
    data_dir: std::path::PathBuf,
    _installed: Option<crate::install_transaction::InstallationGuard>,
    _lock: crate::host_lock::FileLock,
}

impl Writer {
    /// For a change that no update of Home may run beside.
    pub(crate) fn adding(data_dir: &Path) -> anyhow::Result<Self> {
        Self::take(data_dir, true)
    }

    /// Takes back something that the settings allow. An update holds the
    /// installation for as long as it downloads, and `config.toml` is not one of
    /// its files, so this change waits for other settings writers only.
    pub(crate) fn withdrawing(data_dir: &Path) -> anyhow::Result<Self> {
        Self::take(data_dir, false)
    }

    fn take(data_dir: &Path, needs_installation: bool) -> anyhow::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        // Keep the lock, read and replacement on the same Home.
        let data_dir = std::fs::canonicalize(data_dir)?;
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
        let _installed = if needs_installation {
            crate::install_transaction::acquire_installed_writer(&data_dir)?
        } else {
            None
        };
        Ok(Self {
            data_dir,
            _installed,
            _lock,
        })
    }

    pub(crate) fn change(
        self,
        change: impl FnOnce(&mut toml::Table) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut config = read(&self.data_dir)?;
        #[cfg(unix)]
        let keeper = config.get(NUMBERS_KEY).cloned();
        change(&mut config)?;
        let text = toml::to_string(&config)?;
        anyhow::ensure!(
            text.len() as u64 <= MAX_CONFIG_BYTES,
            "config.toml exceeds size limit"
        );
        crate::auth::atomic_write(&self.data_dir.join("config.toml"), text.as_bytes())?;
        #[cfg(unix)]
        if config.get(NUMBERS_KEY) != keeper.as_ref() {
            crate::connection_module::forget_number_book(&self.data_dir);
        }
        Ok(())
    }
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
