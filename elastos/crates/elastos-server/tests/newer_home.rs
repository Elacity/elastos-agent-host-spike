//! The built `elastos` binary beside a Home that ran 2.1.
//!
//! The updater of 2.1 starts the new program once, under the name
//! `.elastos.candidate-check-*`, before it changes anything. That start, and
//! every start of this version, refuses data that it cannot read, in plain words
//! and without touching a file.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use elastos_server::setup::verified_executable::VerifiedExecutable;

const PAYMENTS_OF_2_1: &str =
    "Users/0123456789abcdef01234567/.AppData/ElastOS/Runtime/transaction-effects-v2.json";
const PAYMENTS: &str =
    "Users/0123456789abcdef01234567/.AppData/ElastOS/Runtime/transaction-effects.json";

struct Place {
    _temp: tempfile::TempDir,
    root: PathBuf,
    data: PathBuf,
}

impl Place {
    /// An account with a small Home of 2.0.2.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let data = root.join(if cfg!(target_os = "macos") {
            "Library/Application Support/elastos"
        } else {
            ".local/share/elastos"
        });
        let place = Self {
            _temp: temp,
            root,
            data,
        };
        place.write(PAYMENTS, b"{}");
        place.write("capability_store/epoch", b"0");
        place
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.data.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn run(&self, program: &Path, words: &[&str], candidate: bool) -> Output {
        let mut command = self.command(program, words);
        if candidate {
            command.env("ELASTOS_UPDATE_CANDIDATE", "1");
        }
        self.finish(command)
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
                // A Home that was not refused goes on until somebody stops it.
                let group = -(child.id() as i32);
                for signal in [libc::SIGTERM, libc::SIGKILL] {
                    unsafe { libc::kill(group, signal) };
                    let gone = Instant::now() + Duration::from_secs(10);
                    while child.try_wait().unwrap().is_none() && Instant::now() < gone {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                panic!("{command:?} was not refused: it still runs after a minute");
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

fn assert_refused(output: &Output, words: &str) {
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{words}: {output:?}");
    assert!(
        said.contains("This Home was used with ElastOS 2.1")
            && said.contains("yet: your payments. Nothing was changed. Keep using ElastOS 2.1"),
        "{words}: {output:?}"
    );
    for word in ["Internet", "network", "Carrier", "DID"] {
        assert!(!said.contains(word), "{words}: {said}");
    }
    // The updater of 2.1 shows what the program said, up to 4096 bytes.
    assert!(output.stdout.len() + output.stderr.len() < 4096, "{words}");
}

#[test]
fn the_check_before_an_update_passes_a_home_of_2_0_2_and_stops_at_one_of_2_1() {
    let place = Place::new();
    let candidate = candidate(&place);
    let plain = place.run(&elastos(), &["--version"], false);
    assert!(plain.status.success() && plain.stderr.is_empty());
    let checked = place.run(&candidate, &["--version"], false);
    assert_eq!(checked, plain, "2.0.2 sees nothing of this");

    place.write(PAYMENTS_OF_2_1, b"{}");
    let before = place.everything();
    assert_refused(&place.run(&candidate, &["--version"], false), "by its name");
    assert_refused(
        &place.run(&elastos(), &["--version"], true),
        "by the updater",
    );
    // Whoever only asks for the version hears it.
    assert_eq!(place.run(&elastos(), &["--version"], false), plain);
    assert_eq!(place.everything(), before);
}

/// This version tries a program from a private copy with another name, and only
/// the name that the start gives it says what it is for.
#[test]
fn a_candidate_that_runs_from_a_private_copy_is_known_by_the_name_of_its_start() {
    use sha2::Digest as _;
    let place = Place::new();
    let candidate = candidate(&place);
    let checksum = sha2::Sha256::digest(fs::read(&candidate).unwrap());
    let checksum = format!("sha256:{}", hex::encode(checksum));
    let private_copy = || {
        let prepared = VerifiedExecutable::prepare_for_probe(&candidate, &checksum).unwrap();
        let mut command = place.command(prepared.exec_path(), &["--version"]);
        prepared.attach_std(&mut command, true).unwrap();
        place.finish(command)
    };
    let only_named = || {
        let mut command = place.command(&elastos(), &["--version"]);
        command.arg0(&candidate);
        place.finish(command)
    };
    let plain = place.run(&elastos(), &["--version"], false);
    assert!(plain.status.success() && plain.stderr.is_empty());
    assert_eq!(private_copy(), plain, "2.0.2 sees nothing of this");
    assert_eq!(only_named(), plain, "2.0.2 sees nothing of this");

    place.write(PAYMENTS_OF_2_1, b"{}");
    let before = place.everything();
    assert_refused(&private_copy(), "from a private copy");
    assert_refused(&only_named(), "by the name of its start");
    assert_eq!(place.everything(), before);
}

/// The updater of this version tries the program in a box that shows no Home. A
/// look from there would fail, and no Home could ever be updated again.
#[test]
fn a_candidate_in_a_box_tells_its_version_and_leaves_the_look_to_the_updater() {
    use sha2::Digest as _;
    let place = Place::new();
    let candidate = candidate(&place);
    let checksum = sha2::Sha256::digest(fs::read(&candidate).unwrap());
    let checksum = format!("sha256:{}", hex::encode(checksum));
    let plain = place.run(&elastos(), &["--version"], false);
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
    let in_a_box = || {
        let prepared = VerifiedExecutable::prepare_for_probe(&candidate, &checksum).unwrap();
        let plan = elastos_runtime::provider::FencePlan::helper(None, Default::default());
        let mut command = prepared.confined_command(plan.unwrap()).unwrap();
        command
            .arg("--version")
            .env("ELASTOS_UPDATE_CANDIDATE", "in-a-box")
            .stdin(Stdio::null())
            .process_group(0);
        place.finish(command)
    };
    assert_eq!(in_a_box(), plain);
    place.write(PAYMENTS_OF_2_1, b"{}");
    assert_eq!(in_a_box(), plain);
}

/// How often rights were used, in the one form of 2.1 and this version. These
/// four files are as the code of 2.1.0 (bec44a3da9) wrote them: rights for three
/// uses used twice, for one use used up, for five uses used up, and one taken
/// back, after all earlier ones were ended.
#[test]
fn a_home_whose_rights_were_used_goes_on_and_keeps_every_count() {
    use elastos_runtime::capability::{token::TokenId, CapabilityStore};
    let place = Place::new();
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
        place.write(&format!("capability_store/{name}"), bytes.as_bytes());
    }

    let before = place.everything();
    let candidate = candidate(&place);
    for (program, words) in [
        (&candidate, &["--version"][..]),
        (&elastos(), &["identity", "show"]),
    ] {
        let started = place.run(program, words, false);
        assert!(started.status.success(), "{words:?}: {started:?}");
    }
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

#[test]
fn no_command_of_this_version_touches_a_home_of_2_1() {
    let place = Place::new();
    place.write(PAYMENTS_OF_2_1, b"{}");
    let before = place.everything();
    for words in [
        &["home", "--browser", "--no-open"][..],
        &["home"],
        &["gateway", "--addr", "127.0.0.1:0"],
        &["serve", "--addr", "127.0.0.1:0"],
        &["setup"],
        &["identity", "show"],
        &["keys", "generate"],
    ] {
        assert_refused(&place.run(&elastos(), words, false), &words.join(" "));
        assert_eq!(place.everything(), before, "{words:?}");
    }

    // The installer names the folder itself, from an account without a Home.
    let other = Place::new();
    let data = place.data.to_str().unwrap();
    let backup = place.data.join("backups/before-the-upgrade");
    let words = [
        "principal-root-upgrade",
        "--data-dir",
        data,
        "--backup-dir",
        backup.to_str().unwrap(),
    ];
    assert_refused(&other.run(&elastos(), &words, false), "the installer");
    assert_eq!(place.everything(), before);

    // A project of an app is not the Home.
    let made = place.run(&elastos(), &["capsule", "init", "my-app"], false);
    assert!(made.status.success(), "{made:?}");
    assert_eq!(place.everything(), before);
}
