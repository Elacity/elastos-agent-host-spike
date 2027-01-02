//! The built `elastos` binary and the Homes that 2.1.0-rc.4 wrote
//! (`fixtures/homes-of-2.1.0-rc.4.md`).

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use elastos_server::setup::verified_executable::VerifiedExecutable;

struct Place {
    _temp: elastos_common::ProgramDir,
    root: PathBuf,
    data: PathBuf,
}

impl Place {
    /// An account whose Home is the one that 2.1.0-rc.4 wrote as `home`.
    fn new(home: &str) -> Self {
        Self::in_folder(home, elastos_common::ProgramDir::scratch().unwrap())
    }

    fn in_folder(home: &str, temp: elastos_common::ProgramDir) -> Self {
        let root = fs::canonicalize(temp.path()).unwrap();
        let data = root.join(if cfg!(target_os = "macos") {
            "Library/Application Support/elastos"
        } else {
            ".local/share/elastos"
        });
        let packed = &include_bytes!("fixtures/homes-of-2.1.0-rc.4.tar.gz")[..];
        let homes = root.join("homes");
        tar::Archive::new(flate2::read::GzDecoder::new(packed))
            .unpack(&homes)
            .unwrap();
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        fs::rename(homes.join(home), &data).unwrap();
        fs::remove_dir_all(homes).unwrap();
        Self {
            _temp: temp,
            root,
            data,
        }
    }

    fn run(&self, program: &Path, words: &[&str]) -> Output {
        self.finish(self.command(program, words))
    }

    fn command(&self, program: &Path, words: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(words)
            .env_clear()
            .env("HOME", &self.root)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", &self.root)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .process_group(0);
        command
    }

    fn finish(&self, mut command: Command) -> Output {
        let [stdout, stderr] = ["said.out", "said.err"].map(|name| self.root.join(name));
        command
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap());
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                // A Home that was started goes on until somebody stops it.
                let group = -(child.id() as i32);
                for signal in [libc::SIGTERM, libc::SIGKILL] {
                    unsafe { libc::kill(group, signal) };
                    let gone = Instant::now() + Duration::from_secs(10);
                    while child.try_wait().unwrap().is_none() && Instant::now() < gone {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                panic!("{command:?} still runs after a minute");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Output {
            status,
            stdout: fs::read(stdout).unwrap(),
            stderr: fs::read(stderr).unwrap(),
        }
    }

    /// Every folder, and every file with its bytes.
    fn everything(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut found = BTreeMap::new();
        let mut folders = vec![self.data.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path.clone());
                    found.insert(path, None);
                } else {
                    found.insert(path.clone(), Some(fs::read(path).unwrap()));
                }
            }
        }
        found
    }
}

fn elastos() -> PathBuf {
    env!("CARGO_BIN_EXE_elastos").into()
}

/// As the updaters of 2.0.2 and 2.1 name it.
fn candidate(place: &Place) -> PathBuf {
    let path = place.root.join(".elastos.candidate-check-aB3xYz");
    if fs::hard_link(elastos(), &path).is_err() {
        fs::copy(elastos(), &path).unwrap();
    }
    path
}

/// The saved Homes contain user data only. Supply the installation the old updater owns.
fn installed_home() -> Place {
    let place = Place::in_folder("paying", elastos_common::ProgramDir::new().unwrap());
    let binary = place.root.join("elastos");
    fs::write(&binary, "installed 2.1.0-rc.4").unwrap();
    let sources = serde_json::json!({"schema": "elastos.trusted-sources/v1",
        "default_source": "default", "sources": [{"name": "default",
        "installed_version": "2.1.0-rc.4", "install_path": binary}]});
    fs::write(place.data.join("sources.json"), sources.to_string()).unwrap();
    place
}

fn old_updater_version(place: &Place, candidate: &Path) -> Output {
    use std::os::unix::fs::OpenOptionsExt as _;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(place.root.join(".elastos.install.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    // A short-lived parent lets the keeper observe the updater's exit.
    let mut updater = place.command(Path::new("/bin/sh"), &["-c", r#""$0" --version; exit $?"#]);
    updater.arg(candidate);
    let result = place.finish(updater);
    let kept = place.root.join(".elastos.first-update");
    assert!(
        kept.is_file() && place.data.join("first-update.json").is_file(),
        "{result:?}"
    );
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(10);
    while kept.exists() {
        assert!(Instant::now() < deadline, "the keeper did not clean up");
        std::thread::sleep(Duration::from_millis(20));
    }
    result
}

#[test]
fn first_update_version_requires_recovery_only_for_the_named_candidate() {
    let place = Place::in_folder("paying", elastos_common::ProgramDir::new().unwrap());
    let before = place.everything();
    let candidate = candidate(&place);
    let probe = |called: &Path| {
        let mut command = place.command(&candidate, &["--version"]);
        command.arg0(called);
        place.finish(command)
    };
    let plain = place.run(&elastos(), &["--version"]);
    assert!(plain.status.success() && !plain.stdout.is_empty());
    for called in ["/proc/self/fd/7", "/private/copy/executable"] {
        assert_eq!(probe(Path::new(called)), plain, "{called}");
    }
    // This Home has no installed release record. A matching name reaches prepare.
    for (called, reason) in [
        (
            Path::new(".elastos.candidate-check-other"),
            "the update candidate changed",
        ),
        (candidate.as_path(), "no installed release"),
    ] {
        let failed = probe(called);
        let error = String::from_utf8_lossy(&failed.stderr);
        assert!(
            !failed.status.success() && failed.stdout.is_empty(),
            "{failed:?}"
        );
        assert!(
            error.contains("Home could not prepare recovery. The update stopped. Your current version is unchanged. Start Home and update in System > About."),
            "{error}"
        );
        assert!(error.contains(reason), "{error}");
    }
    assert_eq!(place.everything(), before);
}

/// The updaters of 2.0.2 and 2.1 start the new program once, under a name of their
/// own, before they change anything, and show what it says. This version's own
/// updater does it from a private copy and in a box that shows no Home.
#[test]
fn the_check_before_an_update_passes_a_home_of_2_1() {
    use sha2::Digest as _;
    let place = installed_home();
    let before = place.everything();
    let candidate = candidate(&place);
    let checksum = sha2::Sha256::digest(fs::read(&candidate).unwrap());
    let checksum = format!("sha256:{}", hex::encode(checksum));
    let plain = place.run(&elastos(), &["--version"]);
    assert!(plain.status.success() && plain.stderr.is_empty());

    let prepared = VerifiedExecutable::prepare_for_probe(&candidate, &checksum).unwrap();
    let mut command = place.command(prepared.exec_path(), &["--version"]);
    prepared.attach_std(&mut command, true).unwrap();
    assert_eq!(place.finish(command), plain, "from a private copy");

    // The updater runs in a Home, whose limit on crash files everything that it
    // starts has inherited. A box refuses to change it. As in a Home, a lower
    // limit that the machine gives stays.
    let most = libc::rlim_t::from(cfg!(target_os = "linux"));
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls only read or write the struct that this test owns.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) }, 0);
    limit.rlim_max = limit.rlim_max.min(most);
    limit.rlim_cur = limit.rlim_max;
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) }, 0);
    let prepared = VerifiedExecutable::prepare_for_probe(&candidate, &checksum).unwrap();
    let plan = elastos_runtime::provider::FencePlan::helper(None, Default::default());
    let mut command = prepared.confined_command(plan.unwrap()).unwrap();
    command
        .arg("--version")
        .stdin(Stdio::null())
        .process_group(0);
    assert_eq!(place.finish(command), plain, "in a box");
    assert_eq!(
        old_updater_version(&place, &candidate),
        plain,
        "by its name"
    );
    assert_eq!(place.everything(), before);
}

/// The installer runs this step on the files of every earlier Home. A Home of 2.1
/// comes out of it with every file it had, and a second run finds nothing to do.
#[test]
fn the_step_of_the_installer_keeps_every_file_of_2_1() {
    for home in ["bought", "creator", "paying", "kit", "pool", "share-owner"] {
        let place = Place::new(home);
        let before = place.everything();
        for run in ["first", "second"] {
            let backup = place.data.join("backups").join(run);
            let words = [
                "principal-root-upgrade",
                "--data-dir",
                place.data.to_str().unwrap(),
                "--backup-dir",
                backup.to_str().unwrap(),
            ];
            let upgraded = place.run(&elastos(), &words);
            assert!(upgraded.status.success(), "{home}, {run}: {upgraded:?}");
            let after = place.everything();
            let gone: Vec<_> = before
                .keys()
                .filter(|path| !after.contains_key(*path))
                .collect();
            assert!(gone.is_empty(), "{home}, {run}: {gone:?}");
            for name in ["transaction-effects-v2.json", "use_counts", "node-shares"] {
                for (path, bytes) in before
                    .iter()
                    .filter(|(path, _)| path.components().any(|part| part.as_os_str() == name))
                {
                    assert_eq!(&after[path], bytes, "{home}, {run}: {}", path.display());
                }
            }
        }
    }
}

/// A command of this version reads what 2.1 set up for Custody, at its usual place and
/// where `--data-dir` names it. The pool of this Home is good for a year only, so its
/// members are looked at in a test that knows the time of this Home.
#[test]
fn the_pool_of_2_1_answers_a_command() {
    let place = Place::new("pool");
    let other = Place::new("kit");
    let named = ["--data-dir", place.data.to_str().unwrap()];
    let status = ["custody", "status", "--json"];
    for output in [
        place.run(&elastos(), &status),
        other.run(&elastos(), &[&named[..], &status[..]].concat()),
    ] {
        assert!(output.status.success(), "{output:?}");
        let said: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(said["host_trust"], "wci_operated", "{said}");
        assert_eq!(said["max_storage_bytes"], 1_u64 << 40, "{said}");
        assert_eq!(said["data_dir"], place.data.to_str().unwrap(), "{said}");
    }
}

/// How often rights were used, in the one form of 2.1 and this version. These
/// four files are as the code of 2.1.0 (bec44a3da9) wrote them: rights for three
/// uses used twice, for one use used up, for five uses used up, and one taken
/// back, after all earlier ones were ended.
#[test]
fn a_home_whose_rights_were_used_goes_on_and_keeps_every_count() {
    use elastos_runtime::capability::{token::TokenId, CapabilityStore};
    let place = installed_home();
    fs::remove_dir_all(place.data.join("capability_store")).ok();
    fs::create_dir(place.data.join("capability_store")).unwrap();
    let line = |right: &str, rest: &str| right.repeat(16) + rest + "\n";
    let counts = [("03", ":5:1"), ("01", ":2:0"), ("02", ":1:1")];
    let ended = [("02", ""), ("03", ""), ("04", "")];
    for (name, bytes) in [
        ("epoch", "1".to_string()),
        ("state_epoch", "1".to_string()),
        (
            "use_counts",
            counts.map(|(id, rest)| line(id, rest)).concat(),
        ),
        (
            "revoked_tokens",
            ended.map(|(id, rest)| line(id, rest)).concat(),
        ),
    ] {
        fs::write(place.data.join("capability_store").join(name), bytes).unwrap();
    }

    let before = place.everything();
    let candidate = candidate(&place);
    let version = old_updater_version(&place, &candidate);
    assert!(version.status.success(), "{version:?}");
    let identity = place.run(&elastos(), &["identity", "show"]);
    assert!(identity.status.success(), "{identity:?}");
    let after = place.everything();
    for (path, bytes) in before {
        assert_eq!(after.get(&path), Some(&bytes), "{path:?}");
    }

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let store = CapabilityStore::with_persistence(place.data.join("capability_store")).await;
        let store = store.unwrap();
        assert_eq!(store.current_epoch(), 1);
        for (right, limit, used, taken_back) in [
            (1, 3, 2, false),
            (2, 1, 1, false),
            (3, 5, 5, false),
            (4, 1, 0, true),
        ] {
            let id = TokenId::from_bytes([right; 16]);
            assert_eq!(store.get_use_count(&id).await, used, "{right}");
            let used_up = store.has_exceeded_uses(&id, limit).await;
            assert_eq!(used_up, used == limit, "{right}");
            assert_eq!(store.is_token_revoked(&id).await, taken_back, "{right}");
        }
    });
}
