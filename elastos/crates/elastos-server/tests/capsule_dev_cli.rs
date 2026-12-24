//! `elastos capsule sign` and `elastos capsule dev`, run as the built program.
//! The app is a ready component, so this needs no compiler; the whole journey
//! from `capsule init` is scripts/v3-acceptance/app_journey.py.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

#[path = "fixtures/app_worker.rs"]
mod app_worker;

const WAIT: Duration = Duration::from_secs(60);

struct Developer {
    root: tempfile::TempDir,
}

impl Developer {
    /// A person with only the app worker installed, and one built app at `app/dist/bundle`.
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("app/dist/bundle");
        fs::create_dir_all(&bundle).unwrap();
        for folder in ["home", "tmp"] {
            fs::create_dir(root.path().join(folder)).unwrap();
        }
        let wat = include_str!("../../../tests/fixtures/components/v2-preview-app.wat");
        fs::write(
            bundle.join("app.component.wasm"),
            wat::parse_str(wat).unwrap(),
        )
        .unwrap();
        let manifest = serde_json::json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "demo", "role": "app",
            "type": "wasm", "runtime_abi": "elastos.component/v1", "execution": "component",
            "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
            "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
            "projections": ["cli"], "entrypoint": "app.component.wasm",
        });
        fs::write(bundle.join("capsule.json"), manifest.to_string()).unwrap();
        let developer = Self { root };
        // The preview runs the app in the installed worker, as Home does.
        let home = developer.data_dir();
        app_worker::install_binary(&home);
        // No signed release names that worker, as in a Home built from source.
        fs::write(home.join("config.toml"), "dev_mode = true\n").unwrap();
        developer
    }

    /// A new developer: the worker copy is in the empty data folder, and this
    /// computer has no trusted source and no `elastos setup`.
    fn without_trusted_source() -> Self {
        let developer = Self::new();
        fs::remove_file(developer.data_dir().join("config.toml")).unwrap();
        developer
    }

    fn data_dir(&self) -> PathBuf {
        self.publisher_folder().parent().unwrap().to_path_buf()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
        command
            .arg("capsule")
            .args(args)
            .current_dir(self.path("app"))
            .env("HOME", self.path("home"))
            .env("XDG_DATA_HOME", self.path("home/data"))
            .env("TMPDIR", self.path("tmp"))
            .stdin(Stdio::null());
        command
    }

    fn sign(&self) -> Value {
        let output = self.command(&["sign", "--json"]).output().unwrap();
        assert!(output.status.success(), "{}", text(&output));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn publisher_folder(&self) -> PathBuf {
        let data = if cfg!(target_os = "macos") {
            "home/Library/Application Support/elastos/publisher"
        } else {
            "home/data/elastos/publisher"
        };
        self.path(data)
    }

    fn assert_refused(&self, reason: &str) {
        let mut child = self
            .command(&["dev", "--no-open", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait(&mut child);
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{}", text(&output));
        assert!(output.stdout.is_empty(), "{}", text(&output));
        assert!(text(&output).contains(reason), "{}", text(&output));
        assert_empty(&self.path("tmp"));
    }
}

fn text(output: &Output) -> String {
    let (out, err) = (&output.stdout, &output.stderr);
    format!(
        "{}\n{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    )
}

fn assert_empty(folder: &Path) {
    let left: Vec<_> = fs::read_dir(folder).unwrap().map(|e| e.unwrap()).collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

fn wait(child: &mut Child) {
    let deadline = Instant::now() + WAIT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("the command did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn preview_runs_without_the_private_key_and_removes_its_store() {
    let developer = Developer::new();
    let signed = developer.sign();
    let bundle_signature = developer.path("app/dist/bundle.sig.json");
    assert!(bundle_signature.is_file());

    // The private key is gone while the preview runs: it cannot be in memory.
    let publisher = developer.publisher_folder();
    fs::remove_file(publisher.join("signing.key")).unwrap();
    let mut child = developer
        .command(&["dev", "--no-open", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let said: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(said["bundle_cid"], signed["cid"]);
    assert_eq!(said["signer_did"], signed["signer_did"]);
    assert_eq!(said["app_name"], "demo");
    assert_eq!(said["loader_verified"], true);
    let url = said["url"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let frame: Value = client
        .get(format!("{url}/api/dev/frame"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert!(frame["revision"].as_u64().unwrap() > 0, "{frame}");

    // SAFETY: `child` was not waited for, so its id still names it.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    wait(&mut child);
    assert!(child.wait().unwrap().success());
    assert!(client.get(url).send().is_err());
    assert_empty(&developer.path("tmp"));
    assert!(!publisher.join("signing.key").exists());
}

#[test]
fn preview_refuses_unsigned_changed_and_foreign_apps() {
    let developer = Developer::new();
    let signature = developer.path("app/dist/bundle.sig.json");
    developer.assert_refused("bundle_unsigned");
    assert!(!developer.publisher_folder().exists());

    developer.sign();
    let good = fs::read(&signature).unwrap();
    fs::remove_file(&signature).unwrap();
    developer.assert_refused("bundle_unsigned");
    fs::write(&signature, &good).unwrap();

    let extra = developer.path("app/dist/bundle/extra.txt");
    fs::write(&extra, "added after signing").unwrap();
    developer.assert_refused("bundle_signature_names_another_cid");
    fs::remove_file(&extra).unwrap();

    // Somebody else's key signs the same app; this person's key stays trusted.
    fs::remove_file(developer.path("app/dist/bundle/record.json")).unwrap();
    fs::rename(developer.path("home"), developer.path("mine")).unwrap();
    fs::create_dir(developer.path("home")).unwrap();
    developer.sign();
    fs::remove_dir_all(developer.path("home")).unwrap();
    fs::rename(developer.path("mine"), developer.path("home")).unwrap();
    developer.assert_refused("bundle_signature_not_accepted");

    fs::write(developer.publisher_folder().join("signing.pub"), "00").unwrap();
    developer.assert_refused("the saved public key is damaged");
    fs::remove_dir_all(developer.path("app/dist/bundle")).unwrap();
    developer.assert_refused("run `elastos capsule build` first");
}

#[test]
fn preview_starts_with_an_empty_data_folder_and_no_trusted_source() {
    use std::os::unix::fs::PermissionsExt;

    let developer = Developer::without_trusted_source();
    let data = developer.data_dir();
    assert!(!data.join("config.toml").exists());
    assert!(!data.join("sources.json").exists());
    let signed = developer.sign();
    // The journey copies `elastos` alone. The worker is only the copy in the
    // data folder, and this program has no worker beside it.
    let program = developer.path("program");
    fs::create_dir(&program).unwrap();
    let elastos = program.join("elastos");
    fs::copy(env!("CARGO_BIN_EXE_elastos"), &elastos).unwrap();
    fs::set_permissions(&elastos, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!program.join(app_worker::WORKER).exists());
    let mut command = Command::new(&elastos);
    command
        .args(["capsule", "dev", "--no-open", "--json"])
        .current_dir(developer.path("app"))
        .env("HOME", developer.path("home"))
        .env("XDG_DATA_HOME", developer.path("home/data"))
        .env("TMPDIR", developer.path("tmp"))
        .stdin(Stdio::null());
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    if line.is_empty() {
        wait(&mut child);
        let output = child.wait_with_output().unwrap();
        panic!("{}", text(&output));
    }
    let said: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(said["bundle_cid"], signed["cid"]);
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    wait(&mut child);
    assert!(child.wait().unwrap().success());
}

#[test]
fn preview_refuses_a_worker_whose_bytes_differ() {
    use std::os::unix::fs::PermissionsExt;

    let developer = Developer::without_trusted_source();
    developer.sign();
    let program = developer.path("program");
    fs::create_dir(&program).unwrap();
    let elastos = program.join("elastos");
    fs::copy(env!("CARGO_BIN_EXE_elastos"), &elastos).unwrap();
    fs::set_permissions(&elastos, fs::Permissions::from_mode(0o700)).unwrap();
    let worker = program.join(app_worker::WORKER);
    fs::write(&worker, app_worker::worker_binary()).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    fs::write(&installed, b"not the worker of this program").unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o700)).unwrap();

    let mut command = Command::new(&elastos);
    command
        .args(["capsule", "dev", "--no-open", "--json"])
        .current_dir(developer.path("app"))
        .env("HOME", developer.path("home"))
        .env("XDG_DATA_HOME", developer.path("home/data"))
        .env("TMPDIR", developer.path("tmp"))
        .stdin(Stdio::null());
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{}", text(&output));
    assert!(output.stdout.is_empty(), "{}", text(&output));
    assert!(
        text(&output).contains(
            "the app worker beside this program differs from the copy in the data folder"
        ),
        "{}",
        text(&output)
    );
    assert_empty(&developer.path("tmp"));
}

#[test]
fn preview_refuses_when_the_worker_is_missing() {
    use std::os::unix::fs::PermissionsExt;

    let developer = Developer::without_trusted_source();
    developer.sign();
    fs::remove_file(developer.data_dir().join("bin").join(app_worker::WORKER)).unwrap();
    let program = developer.path("program");
    fs::create_dir(&program).unwrap();
    let elastos = program.join("elastos");
    fs::copy(env!("CARGO_BIN_EXE_elastos"), &elastos).unwrap();
    fs::set_permissions(&elastos, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!program.join(app_worker::WORKER).exists());

    let mut command = Command::new(&elastos);
    command
        .args(["capsule", "dev", "--no-open", "--json"])
        .current_dir(developer.path("app"))
        .env("HOME", developer.path("home"))
        .env("XDG_DATA_HOME", developer.path("home/data"))
        .env("TMPDIR", developer.path("tmp"))
        .stdin(Stdio::null());
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{}", text(&output));
    assert!(output.stdout.is_empty(), "{}", text(&output));
    assert!(
        text(&output).contains(
            "elastos-component-worker is not beside this program and is not in the data folder"
        ),
        "{}",
        text(&output)
    );
    assert_empty(&developer.path("tmp"));
}

#[test]
fn preview_refuses_a_worker_that_is_not_a_regular_file() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let developer = Developer::without_trusted_source();
    developer.sign();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    let real = developer.path("real-worker");
    fs::rename(&installed, &real).unwrap();
    symlink(&real, &installed).unwrap();
    let program = developer.path("program");
    fs::create_dir(&program).unwrap();
    let elastos = program.join("elastos");
    fs::copy(env!("CARGO_BIN_EXE_elastos"), &elastos).unwrap();
    fs::set_permissions(&elastos, fs::Permissions::from_mode(0o700)).unwrap();

    let mut command = Command::new(&elastos);
    command
        .args(["capsule", "dev", "--no-open", "--json"])
        .current_dir(developer.path("app"))
        .env("HOME", developer.path("home"))
        .env("XDG_DATA_HOME", developer.path("home/data"))
        .env("TMPDIR", developer.path("tmp"))
        .stdin(Stdio::null());
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{}", text(&output));
    assert!(output.stdout.is_empty(), "{}", text(&output));
    assert!(
        text(&output).contains("elastos-component-worker is not a regular file"),
        "{}",
        text(&output)
    );
    assert_empty(&developer.path("tmp"));
}
