//! `elastos household`: several people on one computer, each with a whole Home
//! of their own. `elastos-household` has the rules, the pages and the start.
//! This module gives it the Homes. `docs/NO_SUPER_USER.md` says what it is for.
//!
//! Off by default. The one switch is `elastos config set household true`.

use std::path::{Path, PathBuf};

use anyhow::Result;

/// The key in `config.toml` of the installed ElastOS.
pub const SWITCH: &str = "household";
/// A household starts `elastos gateway` with this for one person: it is their
/// Home, and not the gateway of an operator. A version from before does not
/// know the word and starts as it always did.
const FOR_ONE_PERSON: &str = "ELASTOS_HOME_OF_ONE_PERSON";
const OFF: &str = say!("server.the_household_is_off_turn_it_on_with_elastos");

/// Whether this process is the Home of one person of a household. It has then, as
/// `elastos home --browser` has, its keys in a process of their own, and another
/// one without any key talks to the browser.
pub fn is_home_of_one_person() -> bool {
    std::env::var_os(FOR_ONE_PERSON).is_some()
}

#[derive(clap::Args)]
pub struct HouseholdArgs {
    #[arg(help = say!("server.data_folder_of_the_installed_elastos_when"))]
    #[arg(long, value_name = "DIR", global = true)]
    installed_in: Option<PathBuf>,
    #[command(subcommand)]
    command: HouseholdCommand,
}

#[derive(clap::Subcommand)]
enum HouseholdCommand {
    #[command(about = say!("server.open_the_household_or_set_a_new_one_up"), long_about = say!("server.open_the_household_or_set_a_new_one_up_with"))]
    Start {
        #[arg(help = say!("server.folder_that_keeps_the_household"))]
        #[arg(long, value_name = "DIR")]
        folder: Option<PathBuf>,
        #[arg(help = say!("server.how_many_people_can_live_here_a_later_start"))]
        #[arg(long, default_value_t = 6)]
        places: u8,
        #[arg(help = say!("server.port_of_the_households_page_the_places_use"))]
        #[arg(long, default_value_t = 8100)]
        port: u16,
        #[arg(help = say!("server.first_account_number_for_the_places_when_the"))]
        #[arg(long, default_value_t = 60600)]
        first_account: u32,
    },
    #[command(about = say!("server.open_the_file_that_somebody_took_along_when"))]
    OpenFile {
        #[arg(help = say!("server.the_file"))]
        file: PathBuf,
        #[arg(help = say!("server.new_folder_for_what_is_in_it"))]
        folder: PathBuf,
    },
    #[command(about = say!("server.the_households_page_only_the_start_runs_it"))]
    #[command(hide = true)]
    Door,
    #[command(about = say!("server.the_keeper_of_one_place_only_the_start_runs"))]
    #[command(hide = true)]
    Keep,
}

/// Whether the owner of this installed ElastOS turned the household on.
fn is_on(installed: &Path) -> Result<bool> {
    let config = crate::config_file::read(installed)?;
    Ok(config.get(SWITCH).and_then(toml::Value::as_bool) == Some(true))
}

/// `secret` asks at the terminal, without showing what is typed.
pub async fn run<S>(args: HouseholdArgs, secret: S) -> Result<()>
where
    S: AsyncFnOnce() -> Result<zeroize::Zeroizing<String>>,
{
    let installed = args
        .installed_in
        .unwrap_or_else(crate::sources::default_data_dir);
    // The start checks the switch. The parts it runs have other accounts and
    // cannot read this file, and without orders from a start they do nothing.
    if !matches!(
        args.command,
        HouseholdCommand::Door | HouseholdCommand::Keep
    ) {
        anyhow::ensure!(is_on(&installed)?, OFF);
    }
    #[cfg(unix)]
    {
        parts::run(installed, args.command, secret).await
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        anyhow::bail!(say!("server.a_household_needs_a_mac_or_linux"))
    }
}

#[cfg(unix)]
mod parts {
    use super::{HouseholdCommand, FOR_ONE_PERSON};
    use crate::auth::setup_lifecycle;
    use crate::home_key_custody::{HomeKeyVault, HomePassphrase};
    use crate::setup::verified_executable::VerifiedExecutable;
    use crate::sources::TrustedSourcesConfig;
    use anyhow::{bail, Context as _, Result};
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    use elastos_household::home::{Homes, Program};
    use elastos_household::{space_file, start};
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;

    /// What a release installs in the data folder and a Home cannot do without.
    /// It is the same for everybody. Nothing else of the person who installed
    /// ElastOS goes into another person's Home.
    const PROGRAM: &[&str] = &[
        "bin",
        "capsules",
        "libexec",
        "tools",
        "scripts",
        "model-catalog.json",
        "components.json",
        "installation",
    ];
    /// Copies of the program that a running Home makes for itself.
    const MADE_AGAIN: &[&str] = &["provider-copies", "gateway-cache", "update-controller"];
    const SOURCES: &str = "sources.json";
    /// Seconds that a person has to make their first passkey.
    const FIRST_OPENING: u64 = 15 * 60;

    pub(super) async fn run<S>(
        installed: PathBuf,
        command: HouseholdCommand,
        secret: S,
    ) -> Result<()>
    where
        S: AsyncFnOnce() -> Result<zeroize::Zeroizing<String>>,
    {
        let homes = InstalledHomes { installed };
        match command {
            HouseholdCommand::Start {
                folder,
                places,
                port,
                first_account,
            } => {
                let options = start::Options {
                    folder: match folder {
                        Some(folder) => std::path::absolute(folder)?,
                        None => default_folder(),
                    },
                    places,
                    ports: start::Ports::new(port)?,
                    first_account,
                    program: vec![
                        homes.installed_program()?.into(),
                        "household".into(),
                        "--installed-in".into(),
                        homes.installed.clone().into(),
                    ],
                };
                start::run(options, &homes, |text| println!("{text}\n")).await
            }
            HouseholdCommand::OpenFile { file, folder } => {
                let name = space_file::whose(&file)?;
                tell_error!(
                    "server.type_the_passphrase_of_name_or_the_code_on",
                    name = name
                );
                let secret = secret().await?;
                let secret = secret.trim_end_matches(['\r', '\n']);
                space_file::open_into(&file, &folder, secret)?;
                tell!(
                    "server.the_space_of_name_is_in_folder",
                    name = name,
                    folder = folder.display()
                );
                Ok(())
            }
            HouseholdCommand::Door => start::door_program().await,
            HouseholdCommand::Keep => start::keeper_program(Arc::new(homes)).await,
        }
    }

    fn default_folder() -> PathBuf {
        let system = if cfg!(target_os = "macos") {
            "/Library/Application Support"
        } else {
            "/var/lib"
        };
        dirs::data_dir()
            .filter(|_| !elastos_household::account::has_system_rights())
            .unwrap_or_else(|| system.into())
            .join("elastos-household")
    }

    /// The data folder of a Home whose person has `folder` as their own.
    fn data_folder(folder: &Path) -> PathBuf {
        folder.join(DATA_FOLDER)
    }

    #[cfg(target_os = "macos")]
    const DATA_FOLDER: &str = "Library/Application Support/elastos";
    #[cfg(not(target_os = "macos"))]
    const DATA_FOLDER: &str = ".local/share/elastos";
    const PROGRAM_FILE: &str = ".local/bin/elastos";

    struct InstalledHomes {
        installed: PathBuf,
    }

    impl InstalledHomes {
        /// The installed program: the one that the signed release names.
        fn installed_program(&self) -> Result<PathBuf> {
            let sources = read_sources(&self.installed)?;
            match sources
                .as_ref()
                .and_then(TrustedSourcesConfig::default_source)
            {
                Some(source) if !source.install_path.is_empty() => {
                    Ok((&source.install_path).into())
                }
                _ => Ok(std::env::current_exe()?),
            }
        }

        /// The parts of the program, and the two files that sign its release.
        fn parts(data: &Path) -> impl Iterator<Item = PathBuf> + '_ {
            let signed = [
                publisher_release_head_path(data),
                publisher_release_manifest_path(data),
            ];
            let parts = PROGRAM.iter().map(|name| data.join(name));
            parts.chain(signed).filter(|part| part.exists())
        }
    }

    impl Homes for InstalledHomes {
        fn share_program(&self, to: &Path) -> Result<PathBuf> {
            let program = to.join("elastos");
            let head = |data: &Path| std::fs::read(publisher_release_head_path(data)).ok();
            let same = head(&self.installed);
            // The signed head names every file of a release.
            if program.is_file() && same.is_some() && same == head(&to.join("data")) {
                return Ok(program);
            }
            let new = to.with_extension("new");
            if new.exists() {
                std::fs::remove_dir_all(&new)?;
            }
            for part in Self::parts(&self.installed) {
                let inside = part.strip_prefix(&self.installed)?;
                copy(&part, &new.join("data").join(inside), Mode::Everybody)?;
            }
            let sources = self.installed.join(SOURCES);
            if sources.exists() {
                copy(&sources, &new.join("data").join(SOURCES), Mode::Everybody)?;
            }
            copy(
                &self.installed_program()?,
                &new.join("elastos"),
                Mode::Everybody,
            )?;
            open_folders(&new)?;
            // Later starts look at the signed head and not at each file again.
            crate::setup::sync_tree(&new)?;
            if to.exists() {
                std::fs::remove_dir_all(to)?;
            }
            std::fs::rename(&new, to)?;
            crate::setup::sync_path(to.parent().context("the program has no folder")?)?;
            Ok(program)
        }

        fn make(&self, folder: &Path, shared: Option<&Path>, passphrase: &str) -> Result<()> {
            let (from, program) = match shared {
                Some(shared) => (shared.join("data"), shared.join("elastos")),
                None => (self.installed.clone(), self.installed_program()?),
            };
            let data = data_folder(folder);
            create_private(&data)?;
            for part in Self::parts(&from) {
                copy(&part, &data.join(part.strip_prefix(&from)?), Mode::Own)?;
            }
            let own_program = folder.join(PROGRAM_FILE);
            create_private(own_program.parent().context("no folder for the program")?)?;
            copy(&program, &own_program, Mode::Own)?;
            if let Some(mut sources) = read_sources(&from)? {
                for source in &mut sources.sources {
                    if !source.install_path.is_empty() {
                        source.install_path = path_text(&own_program)?;
                    }
                }
                crate::auth::atomic_write(&data.join(SOURCES), &serde_json::to_vec(&sources)?)?;
            }
            // Whoever reaches this Home before its person is refused.
            setup_lifecycle::claim_for_its_person(&data, "http://localhost", 0)?;
            // The key of this Home is made here and is never on the disk
            // without its passphrase. The Home then starts locked.
            HomeKeyVault::wrap_keys(&data, HomePassphrase::from_exact(passphrase)?, None)?;
            HomeKeyVault::lock(&data);
            // Then the place is told that somebody lives here, and nobody makes it again.
            crate::setup::sync_tree(folder)?;
            Ok(())
        }

        fn is_new(&self, folder: &Path) -> Result<bool> {
            Ok(!crate::api::auth_gateway::owner_setup_completed(
                &data_folder(folder),
            )?)
        }

        fn first_key(&self, folder: &Path, port: u16) -> Result<Option<String>> {
            let (data, origin) = (data_folder(folder), format!("http://localhost:{port}"));
            let claim = setup_lifecycle::claim_for_its_person(&data, &origin, FIRST_OPENING)?;
            // Home reads its owner's claim from this cookie. A browser sends
            // it to every port of this computer, so also from the keeper's.
            Ok(claim.map(|claim| {
                format!(
                    "elastos-owner-claim={}; Max-Age={FIRST_OPENING}; Path=/; HttpOnly; SameSite=Strict",
                    claim.as_str()
                )
            }))
        }

        /// Only the program that the signed release of this Home names starts.
        fn program(&self, folder: &Path, port: u16) -> Result<Program> {
            let (path, sha256) = crate::binaries::signed_runtime_install(&data_folder(folder))?
                .context("this Home has no signed release")?;
            let held = VerifiedExecutable::prepare_in_place(&path, &format!("sha256:{sha256}"))?;
            let mut command = Command::new(held.exec_path());
            as_that_person(&mut command, folder, port);
            held.attach_std(&mut command, true)?;
            Ok(Program {
                command,
                held: Some(Box::new(held)),
            })
        }

        fn page(&self) -> &'static str {
            "home/"
        }

        fn has_recovery_kit(&self) -> bool {
            true
        }

        fn program_parts(&self) -> Vec<PathBuf> {
            let data = Path::new(DATA_FOLDER);
            PROGRAM
                .iter()
                .chain(MADE_AGAIN)
                .chain([&SOURCES])
                .map(|name| data.join(name))
                .chain([PROGRAM_FILE.into()])
                .collect()
        }
    }

    /// What a Home hears of the settings of whoever started the household. The
    /// last one binds it to the written list of system calls (`ONLY_ELASTOS.md`):
    /// who starts a household with that switch gets no Home without it.
    const OF_THE_COMPUTER: [&str; 7] = [
        "PATH",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TMPDIR",
        "RUST_LOG",
        elastos_fixed_host::SWITCH,
    ];

    /// The other settings belong to their own Home.
    fn as_that_person(command: &mut Command, folder: &Path, port: u16) {
        command
            // By name: Home then takes both forms of this address.
            .args(["gateway", "--addr", &format!("localhost:{port}")])
            .current_dir(folder)
            .env_clear()
            .env("HOME", folder)
            .env("XDG_DATA_HOME", folder.join(".local/share"))
            .env(FOR_ONE_PERSON, "1");
        for name in OF_THE_COMPUTER {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }

    fn path_text(path: &Path) -> Result<String> {
        let text = path
            .to_str()
            .context("the folder's name is not plain text")?;
        Ok(text.to_owned())
    }

    /// The start reads what another account installed, so this does not ask who
    /// owns the file. Each Home checks its own copy before it runs anything.
    fn read_sources(data: &Path) -> Result<Option<TrustedSourcesConfig>> {
        match std::fs::read(data.join(SOURCES)) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    #[derive(Clone, Copy)]
    enum Mode {
        /// The shared copy: everybody reads it, only the system changes it.
        Everybody,
        /// In a person's own Home. Signed inputs keep the narrow rights that
        /// Home asks for.
        Own,
    }

    fn create_private(folder: &Path) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        Ok(())
    }

    /// Copies a file or a folder of the program. A link could name anything of
    /// the person who installed it, so it is refused.
    fn copy(from: &Path, to: &Path, mode: Mode) -> Result<()> {
        let found = std::fs::symlink_metadata(from)?;
        if found.is_dir() {
            create_private(to)?;
            for entry in std::fs::read_dir(from)? {
                let entry = entry?;
                copy(&entry.path(), &to.join(entry.file_name()), mode)?;
            }
            return Ok(());
        }
        if !found.is_file() {
            bail!("{} is no plain file of the program", from.display());
        }
        create_private(to.parent().context("a file without a folder")?)?;
        std::fs::copy(from, to).with_context(|| format!("cannot copy {}", from.display()))?;
        let runs = found.permissions().mode() & 0o100 != 0;
        let rights = match (runs, mode) {
            (true, _) => 0o755,
            (false, Mode::Everybody) => 0o644,
            (false, Mode::Own) => 0o600,
        };
        std::fs::set_permissions(to, Permissions::from_mode(rights))?;
        Ok(())
    }

    fn open_folders(folder: &Path) -> Result<()> {
        std::fs::set_permissions(folder, Permissions::from_mode(0o755))?;
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                open_folders(&entry.path())?;
            }
        }
        Ok(())
    }

    #[cfg(all(test, feature = "passphrase-unlock"))]
    mod tests {
        use super::*;
        use crate::home_key_custody::HomeKeyState;

        const BEN: &str = "the passphrase of Ben";

        /// An ElastOS that Anna installed and lives in.
        fn installed() -> (tempfile::TempDir, InstalledHomes) {
            let base = tempfile::tempdir().unwrap();
            let data = base.path().join("anna");
            for (name, text) in [
                ("bin/object-provider", "a part of the program"),
                ("capsules/home/capsule.json", "{}"),
                ("components.json", "{}"),
                ("installation/release.json", "signed"),
                ("ElastOS/SystemServices/Publisher/release.json", "signed"),
                (
                    "ElastOS/SystemServices/Publisher/signing.key",
                    "a key of Anna",
                ),
                ("ElastOS/System/Auth/recovery-archive.key", "a key of Anna"),
                ("Users/anna/diary", "a word of Anna"),
                ("identity/device.key", "a key of Anna"),
                ("config.toml", "household = true"),
                ("bin/elastos", "the program"),
            ] {
                let path = data.join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            for program in ["bin/object-provider", "bin/elastos"] {
                let runs = Permissions::from_mode(0o700);
                std::fs::set_permissions(data.join(program), runs).unwrap();
            }
            let program = data.join("bin/elastos");
            let sources = serde_json::json!({"schema": "elastos.trusted-sources/v1",
                "default_source": "here", "sources": [{"name": "here",
                "install_path": program}, {"name": "other"}]});
            std::fs::write(data.join(SOURCES), sources.to_string()).unwrap();
            (base, InstalledHomes { installed: data })
        }

        /// Every file under this folder, and what is in it.
        fn everything(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    found.extend(everything(&path));
                } else {
                    found.push((path.clone(), std::fs::read(path).unwrap()));
                }
            }
            found
        }

        fn has(bytes: &[u8], words: &str) -> bool {
            bytes
                .windows(words.len())
                .any(|part| part == words.as_bytes())
        }

        #[test]
        fn a_new_home_is_closed_with_its_passphrase_from_the_first_moment() {
            let (base, homes) = installed();
            let folder = base.path().join("ben");
            homes.make(&folder, None, BEN).unwrap();
            let data = data_folder(&folder);
            assert!(matches!(
                HomeKeyVault::inspect(&data).unwrap(),
                HomeKeyState::LockedWrapped(_)
            ));
            let auth = data.join("ElastOS/System/Auth");
            assert!(auth.join("recovery-archive.key.enc").is_file());
            assert!(!auth.join("recovery-archive.key").exists());
            for (path, bytes) in everything(&folder) {
                assert!(!has(&bytes, BEN), "{} has the passphrase", path.display());
            }
            let open = |words: &str| {
                let words = HomePassphrase::from_exact(words).unwrap();
                HomeKeyVault::unlock_existing(&data, words, None)
            };
            let refused = open("the passphrase of Anna").unwrap_err();
            assert!(
                refused.to_string().contains("wrong Home passphrase"),
                "{refused}"
            );
            assert!(!HomeKeyVault::is_unlocked(&data));
            open(BEN).unwrap();
            HomeKeyVault::lock(&data);
        }

        #[test]
        fn a_new_home_opens_for_its_person_first() {
            let (base, homes) = installed();
            let folder = base.path().join("ben");
            homes.make(&folder, None, BEN).unwrap();
            let auth = std::fs::read_to_string(
                data_folder(&folder).join("ElastOS/System/Auth/auth-state.json"),
            )
            .unwrap();
            assert!(auth.contains("first-owner"), "{auth}");
            assert!(homes.is_new(&folder).unwrap());
            assert!(
                homes.has_recovery_kit(),
                "the page for leaving names the kit"
            );
            let first = homes.first_key(&folder, 8122).unwrap().unwrap();
            let second = homes.first_key(&folder, 8122).unwrap().unwrap();
            assert_ne!(first, second);
            let (name, rest) = second.split_once('=').unwrap();
            assert_eq!(name, "elastos-owner-claim");
            let (claim, rest) = rest.split_once(';').unwrap();
            assert_eq!(claim.len(), 64);
            assert_eq!(rest, " Max-Age=900; Path=/; HttpOnly; SameSite=Strict");
            for (path, bytes) in everything(&folder) {
                assert!(!has(&bytes, claim), "{} has the claim", path.display());
            }
        }

        #[test]
        fn a_new_home_gets_the_program_and_nothing_of_who_installed_it() {
            let (base, homes) = installed();
            // Also by way of the copy for places with accounts of their own.
            let shared = base.path().join("program");
            let program = homes.share_program(&shared).unwrap();
            assert_eq!(program, shared.join("elastos"));
            assert_eq!(homes.share_program(&shared).unwrap(), program);
            for (path, _) in everything(&shared) {
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(
                    mode & 0o044,
                    0o044,
                    "{} is not for everybody",
                    path.display()
                );
                assert_eq!(mode & 0o022, 0, "{} can be changed", path.display());
            }
            for (name, shared) in [("ben", None), ("carl", Some(shared.as_path()))] {
                let folder = base.path().join(name);
                homes.make(&folder, shared, BEN).unwrap();
                let data = data_folder(&folder);
                for part in [
                    "bin/object-provider",
                    "capsules/home/capsule.json",
                    "components.json",
                ] {
                    assert!(data.join(part).is_file(), "{part}");
                }
                for (path, bytes) in everything(&folder) {
                    assert!(!has(&bytes, "of Anna"), "{} is Anna's", path.display());
                    let theirs = !has(&bytes, base.path().join("anna").to_str().unwrap());
                    assert!(theirs, "{} names Anna's folder", path.display());
                }
                assert!(!data.join("config.toml").exists());
                let sources = read_sources(&data).unwrap().unwrap();
                let own = folder.join(PROGRAM_FILE);
                assert_eq!(sources.sources[0].install_path, own.to_str().unwrap());
                assert_eq!(sources.sources[1].install_path, "");
                let mode = |name: &str| {
                    let found = std::fs::metadata(data.join(name)).unwrap();
                    found.permissions().mode() & 0o777
                };
                assert_eq!(mode("installation/release.json"), 0o600);
                assert_eq!(mode("installation"), 0o700);
                assert_eq!(mode("bin/object-provider"), 0o755);
            }
        }

        /// Nobody compares these copies again before they start, so a power cut
        /// after them must find every file on the disk.
        #[test]
        fn a_copy_of_the_program_is_on_the_disk_before_it_counts() {
            let (base, homes) = installed();
            let shared = base.path().join("program");
            crate::setup::synced();
            homes.share_program(&shared).unwrap();
            let synced = crate::setup::synced();
            let new = base.path().join("program.new");
            for (path, _) in everything(&shared) {
                let first_name = new.join(path.strip_prefix(&shared).unwrap());
                assert!(synced.contains(&first_name), "{}", first_name.display());
            }
            assert_eq!(synced.last().unwrap(), base.path(), "the name comes last");
            let folder = base.path().join("ben");
            homes.make(&folder, Some(&shared), BEN).unwrap();
            let synced = crate::setup::synced();
            for (path, _) in everything(&folder) {
                assert!(synced.contains(&path), "{}", path.display());
            }
        }

        #[test]
        fn a_link_in_the_program_is_refused() {
            let (base, homes) = installed();
            let link = homes.installed.join("bin/link");
            std::os::unix::fs::symlink(homes.installed.join("identity"), link).unwrap();
            let refused = homes.make(&base.path().join("ben"), None, BEN).unwrap_err();
            assert!(refused.to_string().contains("no plain file"), "{refused}");
        }

        #[test]
        fn a_home_gets_no_setting_of_who_started_the_household() {
            let mut command = Command::new("elastos");
            as_that_person(&mut command, Path::new("ben"), 8121);
            let words: Vec<_> = command.get_args().collect();
            assert_eq!(words, ["gateway", "--addr", "localhost:8121"]);
            let mut names: Vec<_> = command
                .get_envs()
                .map(|(name, _)| name.to_str().unwrap().to_owned())
                .filter(|name| name == "PATH" || !OF_THE_COMPUTER.contains(&&**name))
                .collect();
            names.sort();
            assert_eq!(names, [FOR_ONE_PERSON, "HOME", "PATH", "XDG_DATA_HOME"]);
        }

        #[tokio::test]
        async fn without_the_switch_nothing_of_a_household_starts() {
            let (base, homes) = installed();
            let start = || super::super::HouseholdArgs {
                installed_in: Some(homes.installed.clone()),
                command: HouseholdCommand::Start {
                    folder: Some(base.path().join("household")),
                    places: 0,
                    port: 8100,
                    first_account: 60600,
                },
            };
            let run = |args| super::super::run(args, async || unreachable!());
            for off in ["", "household = false", "household = \"true\""] {
                std::fs::write(homes.installed.join("config.toml"), off).unwrap();
                let refused = run(start()).await.unwrap_err().to_string();
                assert_eq!(refused, super::super::OFF);
            }
            assert!(!base.path().join("household").exists());
            // With it, the start gets as far as this wrong number of places.
            std::fs::write(homes.installed.join("config.toml"), "household = true").unwrap();
            let refused = run(start()).await.unwrap_err().to_string();
            assert!(refused.contains("1 to 16 places"), "{refused}");
        }
    }
}
