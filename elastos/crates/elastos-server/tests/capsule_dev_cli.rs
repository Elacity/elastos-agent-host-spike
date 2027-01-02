//! `elastos capsule sign` and `elastos capsule dev`, run as the built program.
//! The app is a ready component, so this needs no compiler; the whole journey
//! from `capsule init` is scripts/v3-acceptance/app_journey.py.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[path = "fixtures/copied_program.rs"]
mod copied_program;

const WAIT: Duration = Duration::from_secs(60);

struct Developer {
    root: tempfile::TempDir,
    program: std::sync::OnceLock<elastos_common::ProgramDir>,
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
            "wit_interfaces": elastos_common::app_interfaces(),
            "projections": ["cli"], "entrypoint": "app.component.wasm",
        });
        fs::write(bundle.join("capsule.json"), manifest.to_string()).unwrap();
        let developer = Self {
            root,
            program: std::sync::OnceLock::new(),
        };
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
        use elastos_common::test_process::TestCommand as _;
        let output = self.command(&["sign", "--json"]).test_output().unwrap();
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

    fn program_copy(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = self
            .program
            .get_or_init(|| elastos_common::ProgramDir::new().unwrap())
            .path();
        fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
        let elastos = program.join("elastos");
        copied_program::copy_program(env!("CARGO_BIN_EXE_elastos").as_ref(), &elastos, 0o700);
        elastos
    }

    fn preview_command(&self, elastos: &Path) -> Command {
        let mut command = Command::new(elastos);
        command
            .args(["capsule", "dev", "--no-open", "--json"])
            // Concurrent previews would each start a Tokio thread per core.
            .env("TOKIO_WORKER_THREADS", "2")
            .current_dir(self.path("app"))
            .env("HOME", self.path("home"))
            .env("XDG_DATA_HOME", self.path("home/data"))
            .env("TMPDIR", self.path("tmp"))
            .stdin(Stdio::null());
        command
    }

    fn refuse_preview(&self, elastos: &Path, reason: &str) {
        let mut child = self
            .preview_command(elastos)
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

struct Preview {
    child: Child,
    terminal: mpsc::Receiver<String>,
    deadline: Instant,
}

impl Drop for Preview {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Preview {
    fn start(mut command: Command) -> (Self, Value) {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + WAIT;
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let errors = BufReader::new(child.stderr.take().unwrap());
        let (told, terminal) = mpsc::channel();
        let preview = Self {
            child,
            terminal,
            deadline,
        };
        std::thread::spawn(move || {
            for line in errors.lines().map_while(Result::ok) {
                let _ = told.send(line);
            }
        });
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(stdout.lines().next());
        });
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(Some(Ok(line))) = rx.recv_timeout(left) else {
            let errors: Vec<_> = preview.terminal.try_iter().collect();
            panic!("preview did not announce its address: {errors:?}");
        };
        (preview, serde_json::from_str(&line).unwrap())
    }

    // The CLI may announce the address before the first screen. Only an
    // empty, live frame can change into a screen. An ended frame is final.
    fn first_frame(&mut self, client: &reqwest::blocking::Client, url: &str) -> Value {
        let deadline = self.deadline;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "preview did not draw");
            let frame: Value = client
                .get(format!("{url}/api/dev/frame"))
                .timeout(left.min(Duration::from_secs(30)))
                .send()
                .unwrap()
                .json()
                .unwrap();
            assert!(frame.get("ended").is_none(), "{frame}");
            assert!(Instant::now() < deadline, "{frame}");
            if frame["revision"].as_u64().unwrap() > 0 {
                return frame;
            }
            assert!(self.child.try_wait().unwrap().is_none(), "{frame}");
            std::thread::sleep(Duration::from_millis(20).min(deadline - Instant::now()));
        }
    }

    fn interrupt(mut self) {
        // SAFETY: the child has not been reaped, so its id still names it.
        assert_eq!(
            unsafe { libc::kill(self.child.id() as i32, libc::SIGINT) },
            0
        );
        wait(&mut self.child);
        assert!(self.child.wait().unwrap().success());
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
    // Cargo's own folder has a second name for each program it built.
    let elastos = developer.program_copy();
    let (mut preview, said) = Preview::start(developer.preview_command(&elastos));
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
    preview.first_frame(&client, url);
    preview.interrupt();
    assert!(client.get(url).send().is_err());
    assert_empty(&developer.path("tmp"));
    assert!(!publisher.join("signing.key").exists());
}

/// The button of this app ends it with an error of its own. The terminal and
/// the page name the error, and the preview goes on until Ctrl-C.
#[test]
fn preview_says_why_an_app_ended() {
    let developer = Developer::new();
    let app = include_str!("../../../tests/fixtures/components/v2-preview-app.wat")
        .replace("\"g\")", "\"g\") (data (i32.const 400) \"no camera here\")")
        .replace(
            "i32.const 6 i32.eq if i32.const 8 call $show",
            "i32.const 6 i32.eq if i32.const 1 i32.const 0 i32.const 400 i32.const 14 \
             call $done i32.const 0",
        );
    let program = developer.path("app/dist/bundle/app.component.wasm");
    fs::write(program, wat::parse_str(app).unwrap()).unwrap();
    developer.sign();
    let elastos = developer.program_copy();
    let (mut preview, said) = Preview::start(developer.preview_command(&elastos));
    let url = said["url"].as_str().unwrap();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let read = |path: &str| -> Value {
        let answer = client.get(format!("{url}/api/dev/{path}")).send();
        answer.unwrap().json().unwrap()
    };
    let meta = read("meta");
    let first = preview.first_frame(&client, url);
    let press = serde_json::json!({
        "app": meta["capsule_id"], "revision": first["revision"], "action": "g",
    });
    let pressed = client
        .post(format!("{url}/api/dev/frame/press"))
        .header("content-type", "application/json")
        .header("x-elastos-dev-token", meta["csrf_token"].as_str().unwrap())
        .body(press.to_string())
        .send()
        .unwrap();
    assert_eq!(pressed.status(), 204);

    let why = "The app ended: denied: no camera here";
    let deadline = preview.deadline;
    let mut seen = Vec::new();
    while seen.last().is_none_or(|line| line != why) {
        let left = deadline.saturating_duration_since(Instant::now());
        match preview.terminal.recv_timeout(left) {
            Ok(line) if Instant::now() < deadline => seen.push(line),
            _ => panic!("the terminal did not name the error: {seen:?}"),
        }
    }
    let last = read("frame");
    assert_eq!(last["ended"], why, "{last}");
    assert_eq!(last["nodes"], serde_json::json!([]));
    preview.interrupt();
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
fn preview_leads_from_the_fields_of_release_capsules_to_asks() {
    let capsule = "app/dist/bundle/capsule.json";
    let own_folder = "localhost://Users/self/.AppData/demo/*";
    for (field, value) in [
        ("permissions", serde_json::json!({"storage": [own_folder]})),
        ("capabilities", serde_json::json!([own_folder])),
    ] {
        let developer = Developer::new();
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(developer.path(capsule)).unwrap()).unwrap();
        manifest[field] = value;
        fs::write(developer.path(capsule), manifest.to_string()).unwrap();
        // Signing takes the app as it is, so the preview is where its author hears of it.
        developer.sign();
        developer.assert_refused(&format!("A signed app cannot have `{field}`."));
        developer.assert_refused("name what your app may ask for in `asks`");
    }
}

#[test]
fn preview_starts_with_an_empty_data_folder_and_no_trusted_source() {
    let developer = Developer::without_trusted_source();
    let data = developer.data_dir();
    assert!(!data.join("config.toml").exists());
    assert!(!data.join("sources.json").exists());
    let signed = developer.sign();
    // The journey copies `elastos` alone. The worker is only the copy in the
    // data folder, and this program has no worker beside it.
    let elastos = developer.program_copy();
    assert!(!elastos.parent().unwrap().join(app_worker::WORKER).exists());
    let mut child = developer
        .preview_command(&elastos)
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
    let elastos = developer.program_copy();
    place_beside_worker(&elastos);
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    fs::write(&installed, b"not the worker of this program").unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o700)).unwrap();
    developer.refuse_preview(
        &elastos,
        "the app worker beside this program differs from the copy in the data folder",
    );
}

#[test]
fn preview_refuses_when_the_worker_is_missing() {
    let developer = Developer::without_trusted_source();
    developer.sign();
    fs::remove_file(developer.data_dir().join("bin").join(app_worker::WORKER)).unwrap();
    let elastos = developer.program_copy();
    assert!(!elastos.parent().unwrap().join(app_worker::WORKER).exists());
    developer.refuse_preview(
        &elastos,
        "elastos-component-worker is not beside this program and is not in the data folder",
    );
}

#[test]
fn preview_refuses_a_worker_that_is_not_a_regular_file() {
    use std::os::unix::fs::symlink;

    let developer = Developer::without_trusted_source();
    developer.sign();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    let real = developer.path("real-worker");
    fs::rename(&installed, &real).unwrap();
    symlink(&real, &installed).unwrap();
    let elastos = developer.program_copy();
    developer.refuse_preview(&elastos, "elastos-component-worker is not a regular file");
}

fn start_preview(developer: &Developer, elastos: &Path) {
    let signed = developer.sign();
    let mut child = developer
        .preview_command(elastos)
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

fn place_beside_worker(elastos: &Path) {
    let worker = elastos.parent().unwrap().join(app_worker::WORKER);
    app_worker::write_from_child(&worker, app_worker::worker_binary(), 0o700);
}

#[test]
fn preview_starts_with_the_worker_only_beside_this_program() {
    let developer = Developer::without_trusted_source();
    fs::remove_file(developer.data_dir().join("bin").join(app_worker::WORKER)).unwrap();
    let elastos = developer.program_copy();
    place_beside_worker(&elastos);
    start_preview(&developer, &elastos);
}

#[test]
fn preview_finds_the_worker_beside_the_real_program_path() {
    use std::os::unix::fs::symlink;

    let developer = Developer::without_trusted_source();
    fs::remove_file(developer.data_dir().join("bin").join(app_worker::WORKER)).unwrap();
    let elastos = developer.program_copy();
    place_beside_worker(&elastos);
    let link_dir = developer.path("link");
    fs::create_dir(&link_dir).unwrap();
    let linked = link_dir.join("elastos");
    symlink(&elastos, &linked).unwrap();
    start_preview(&developer, &linked);
}

#[test]
fn preview_refuses_a_worker_beside_this_program_that_is_a_symlink() {
    use std::os::unix::fs::symlink;

    let developer = Developer::without_trusted_source();
    developer.sign();
    fs::remove_file(developer.data_dir().join("bin").join(app_worker::WORKER)).unwrap();
    let elastos = developer.program_copy();
    let real = developer.path("real-worker");
    fs::write(&real, app_worker::worker_binary()).unwrap();
    symlink(&real, elastos.parent().unwrap().join(app_worker::WORKER)).unwrap();
    developer.refuse_preview(&elastos, "elastos-component-worker is not a regular file");
}

#[test]
fn preview_refuses_a_worker_with_more_than_one_name() {
    let developer = Developer::without_trusted_source();
    developer.sign();
    let elastos = developer.program_copy();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    fs::hard_link(&installed, developer.path("worker-link")).unwrap();
    developer.refuse_preview(&elastos, "elastos-component-worker has more than one name");
}

#[test]
fn preview_refuses_a_worker_that_others_can_write() {
    use std::os::unix::fs::PermissionsExt;

    let developer = Developer::without_trusted_source();
    developer.sign();
    let elastos = developer.program_copy();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o722)).unwrap();
    developer.refuse_preview(
        &elastos,
        "elastos-component-worker can be written by others",
    );
}

#[test]
fn preview_refuses_a_worker_whose_folder_others_can_write() {
    use std::os::unix::fs::PermissionsExt;

    let developer = Developer::without_trusted_source();
    developer.sign();
    let elastos = developer.program_copy();
    let folder = developer.data_dir().join("bin");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o777)).unwrap();
    developer.refuse_preview(
        &elastos,
        "the folder of elastos-component-worker can be written by others",
    );
}

#[test]
fn preview_refuses_a_worker_larger_than_an_installed_file() {
    use std::os::unix::fs::PermissionsExt;

    let developer = Developer::without_trusted_source();
    developer.sign();
    let elastos = developer.program_copy();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    let file = fs::File::create(&installed).unwrap();
    file.set_len((512 << 20) + 1).unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o700)).unwrap();
    developer.refuse_preview(
        &elastos,
        "elastos-component-worker is larger than an installed file may be",
    );
}

#[test]
fn preview_refuses_a_worker_that_is_a_named_pipe() {
    let developer = Developer::without_trusted_source();
    developer.sign();
    let elastos = developer.program_copy();
    let installed = developer.data_dir().join("bin").join(app_worker::WORKER);
    fs::remove_file(&installed).unwrap();
    let path = std::ffi::CString::new(installed.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    developer.refuse_preview(&elastos, "elastos-component-worker is not a regular file");
}
