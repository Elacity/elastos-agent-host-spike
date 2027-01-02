#[cfg(not(test))]
use crate::open_browser;
#[cfg(test)]
use tests::record_open as open_browser;
#[cfg(all(test, unix))]
use tests::the_program_that_keeps_the_keys;

#[cfg(all(not(test), unix))]
fn the_program_that_keeps_the_keys() -> anyhow::Result<elastos_server::key_keeper::Program> {
    elastos_server::key_keeper::Program::this()
}

pub async fn run_gateway(
    addr: String,
    public: bool,
    cache_dir: Option<std::path::PathBuf>,
    publish: Option<std::path::PathBuf>,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    if elastos_server::household::is_home_of_one_person() {
        anyhow::ensure!(!public, "the Home of one person is not a public gateway");
        let served = elastos_server::gateway_cmd::run_gateway_direct(
            addr,
            public,
            cache_dir,
            publish,
            setup_gateway_control_plane,
            |data_dir| prepare(data_dir, true),
            // The page of the household tells the person.
            Some(|_| {}),
        )
        .await;
        elastos_server::key_keeper::stop(&elastos_server::sources::default_data_dir());
        return served;
    }
    elastos_server::gateway_cmd::run_gateway_direct(
        addr,
        public,
        cache_dir,
        publish,
        setup_gateway_control_plane,
        crate::localhost_file_migration::prepare_localhost_files,
        None,
    )
    .await
}

/// This runs once Home has the lock of its folder. The keys of this Home are in a
/// process of their own from here on, which makes the key of a new Home, so a Home
/// that the lock refuses starts none. The old way, with all of them in this process,
/// is still there for a Home that asks for it.
fn prepare(data_dir: &std::path::Path, keeper: bool) -> anyhow::Result<()> {
    #[cfg(unix)]
    if keeper {
        elastos_server::key_keeper::start(the_program_that_keeps_the_keys()?, data_dir)?;
    }
    #[cfg(not(unix))]
    let _ = keeper;
    crate::localhost_file_migration::prepare_localhost_files(data_dir)
}

pub async fn run_browser_home(no_open: bool) -> anyhow::Result<()> {
    start_browser_home(no_open).await.map_err(|error| {
        let data_dir = elastos_server::sources::default_data_dir();
        elastos_server::update_controller::explain_lost_rights(&data_dir, error)
    })
}

async fn start_browser_home(no_open: bool) -> anyhow::Result<()> {
    elastos_server::update_controller::enter_browser_home(no_open).await?;
    open_home(
        no_open,
        elastos_server::update_controller::BROWSER_HOME_PORT,
    )
    .await
}

async fn open_home(no_open: bool, port: u16) -> anyhow::Result<()> {
    // A source Home keeps its terminal, so `main` has no listener for it. A stop
    // during the start is kept from here on, and the start ends in order.
    #[cfg(unix)]
    {
        let mut stop = elastos_server::stop_request::StopSignals::listen()?;
        tokio::spawn(async move {
            stop.recv().await;
            elastos_server::stop_request::note_stop();
        });
    }
    // The controller checks before it starts Home; a source Home and an update
    // restart are checked here, after the earlier Home has stopped.
    // The cutover probe returns before the listen socket, so it does not need
    // this port. Release builds have no probe.
    #[cfg(all(debug_assertions, unix))]
    let object_probe = std::env::var_os("ELASTOS_CUTOVER_OBJECT_PROBE").is_some();
    #[cfg(not(all(debug_assertions, unix)))]
    let object_probe = false;
    if !object_probe {
        elastos_server::update_controller::refuse_browser_home_port_in_use(
            &elastos_server::sources::default_data_dir(),
            port,
        )?;
    }
    #[cfg(unix)]
    let keeper = std::env::var("ELASTOS_KEY_KEEPER").as_deref() != Ok("off");
    #[cfg(not(unix))]
    let keeper = false;
    let prepare = |data_dir: &std::path::Path| prepare(data_dir, keeper);
    let served = elastos_server::gateway_cmd::run_gateway_direct_with_ready(
        format!("localhost:{port}"),
        false,
        None,
        None,
        setup_control_plane,
        prepare,
        Some(browser_home_ready_callback(no_open)),
    )
    .await;
    #[cfg(unix)]
    if keeper {
        elastos_server::key_keeper::stop(&elastos_server::sources::default_data_dir());
    }
    if served.is_ok() {
        elastos_server::update_controller::restart_home_after_signed_archive_repair()?;
    }
    served
}

fn browser_home_ready_callback(no_open: bool) -> fn(&str) {
    if no_open {
        browser_home_ready_no_open
    } else {
        browser_home_ready
    }
}

fn browser_home_ready(url: &str) {
    report_browser_home_ready(url, false);
}

fn browser_home_ready_no_open(url: &str) {
    report_browser_home_ready(url, true);
}

fn report_browser_home_ready(url: &str, no_open: bool) {
    // This is the marker's only production reader. It suppresses the opener
    // and these notices for restarts OR quiet initial starts; it must never
    // select restart-only work. Keep this invariant with LaunchPlan::command.
    if std::env::var("ELASTOS_UPDATE_RESTART").as_deref() == Ok("1") {
        return;
    }
    tell_error!("cli.home_url", url = url);
    tell_error!("cli.keep_this_terminal_open_press_ctrl_c_to_stop");
    if !no_open {
        open_browser(url);
    }
}

async fn setup_control_plane() -> anyhow::Result<elastos_server::gateway_cmd::GatewayControlPlane> {
    let infra = crate::server_infra::setup_control_plane_infrastructure().await?;
    Ok(control_plane(infra))
}

async fn setup_gateway_control_plane(
) -> anyhow::Result<elastos_server::gateway_cmd::GatewayControlPlane> {
    let infra = crate::server_infra::setup_gateway_infrastructure().await?;
    Ok(control_plane(infra))
}

fn control_plane(
    infra: crate::server_infra::ServerInfrastructure,
) -> elastos_server::gateway_cmd::GatewayControlPlane {
    elastos_server::gateway_cmd::GatewayControlPlane {
        provider_registry: infra.provider_registry,
        approved_provider_runtime: infra.approved_provider_runtime,
        host_helpers: infra.host_helpers,
        carrier_service: infra.carrier_service,
        collaboration_context: infra.collaboration_context,
        collaboration_service: infra.collaboration_service,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    thread_local! {
        static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    const KEEPER_LANES: &str = "ELASTOS_TEST_KEY_KEEPER";

    /// These tests open a Home in the test program, which has no `main` of
    /// `elastos`. It becomes the keeper in the test below instead.
    #[cfg(unix)]
    pub(super) fn the_program_that_keeps_the_keys(
    ) -> anyhow::Result<elastos_server::key_keeper::Program> {
        Ok(elastos_server::key_keeper::Program {
            path: std::env::current_exe()?,
            tell: |command, lanes| {
                command
                    .args([
                        "--exact",
                        "gateway_entry::tests::the_test_program_as_keeper",
                    ])
                    .arg("--nocapture")
                    .env(KEEPER_LANES, lanes.join(" ".as_ref()));
            },
        })
    }

    #[cfg(unix)]
    #[test]
    fn the_test_program_as_keeper() {
        if let Ok(lanes) = std::env::var(KEEPER_LANES) {
            let starts = std::sync::Arc::new(crate::server_infra::kept::Starts);
            let lanes = lanes.split(' ').map(std::ffi::OsString::from);
            elastos_server::key_keeper::be_the_keeper(lanes, starts).unwrap();
        }
    }

    pub(super) fn record_open(url: &str) {
        OPENED.with_borrow_mut(|opened| opened.push(url.into()));
    }

    /// Ctrl+C while a Home from source is being set up: it ends by itself and is
    /// never reported ready.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_source_home_stopped_during_its_setup_ends_before_it_is_ready() {
        use tokio::signal::unix::{signal, SignalKind};
        const CHILD: &str = "ELASTOS_SOURCE_HOME_STOPPED";
        if std::env::var_os(CHILD).is_some() {
            elastos_server::tls_provider::install_process_provider().unwrap();
            // The process survives the signal, so only Home can act on it.
            let _kept = signal(SignalKind::interrupt()).unwrap();
            let lock = elastos_server::sources::default_data_dir().join("host-process.lock");
            std::thread::spawn(move || {
                while !lock.exists() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                // SAFETY: a signal to this test's own process.
                unsafe { libc::kill(libc::getpid(), libc::SIGINT) };
            });
            super::open_home(true, 0).await.unwrap();
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let name =
            "gateway_entry::tests::a_source_home_stopped_during_its_setup_ends_before_it_is_ready";
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", name, "--nocapture"])
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env(CHILD, "1")
            .kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(45), child.output());
        let output = output.await.expect("Home went on after the stop").unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}");
        assert!(!said.contains("Home: http"), "{said}");
    }

    #[test]
    fn home_browser_no_open_ready_callback() {
        use elastos_common::test_process::TestCommand as _;
        for no_open in [false, true] {
            for restarting in [false, true] {
                for service in ["0", "1"] {
                    let output = std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "gateway_entry::tests::home_browser_ready_fixture",
                            "--ignored",
                            "--nocapture",
                        ])
                        .env("ELASTOS_SERVICE", service)
                        .env("ELASTOS_UPDATE_RESTART", if restarting { "1" } else { "0" })
                        .env("QUIET_START_TEST_NO_OPEN", if no_open { "1" } else { "0" })
                        .test_output()
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                    let stderr = String::from_utf8(output.stderr).unwrap();
                    assert_eq!(stderr.contains("Home: http://localhost/home/"), !restarting);
                    assert_eq!(stderr.contains("Keep this terminal open."), !restarting);
                }
            }
        }
    }

    #[test]
    #[ignore = "isolated process for the real ready callback with a recording opener"]
    fn home_browser_ready_fixture() {
        let no_open = std::env::var("QUIET_START_TEST_NO_OPEN").unwrap() == "1";
        let restarting = std::env::var("ELASTOS_UPDATE_RESTART").unwrap() == "1";
        super::browser_home_ready_callback(no_open)("http://localhost/home/");
        OPENED.with_borrow(|opened| {
            let expected = if no_open || restarting {
                vec![]
            } else {
                vec!["http://localhost/home/".to_string()]
            };
            assert_eq!(*opened, expected);
        });
    }

    #[cfg(all(unix, debug_assertions))]
    mod object_cutover {
        use sha2::Digest as _;
        use std::fs::{self, File};
        use std::io::Read;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::os::unix::process::CommandExt;
        use std::path::{Path, PathBuf};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        const TEST: &str = "gateway_entry::tests::object_cutover::a_v2_cutover_home_registers_object_provider_after_archive_repair";
        const CHILD: &str = "ELASTOS_OBJECT_CUTOVER_CHILD";
        const PROBE: &str = "ELASTOS_CUTOVER_OBJECT_PROBE";
        const DOCUMENT: &[u8] = b"upgrade-document";
        const GENERATION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

        #[test]
        fn a_v2_cutover_home_registers_object_provider_after_archive_repair() {
            if std::env::var_os(CHILD).is_some() {
                cutover_child();
                return;
            }
            run_object_cutover(false);
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn a_controller_held_copy_restarts_with_object_provider_after_archive_repair() {
            run_object_cutover(true);
        }

        fn run_object_cutover(held_copy: bool) {
            let root = elastos_common::ProgramDir::new().unwrap();
            fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
            let root_path = fs::canonicalize(root.path()).unwrap();
            let runtime = root_path.join("runtime-under-test");
            let this = std::env::current_exe().unwrap();
            crate::test_support::copy_program(&this, &runtime, 0o755);
            let data = isolated_data(&root_path);
            install_object_home(&data, &runtime);
            let saved = root_path.join("saved-archives");
            copy_tree(&data.join("capsules/.archives"), &saved);
            fs::remove_dir_all(data.join("capsules/.archives")).unwrap();
            let document = data.join("Documents/upgrade.txt");
            fs::create_dir_all(document.parent().unwrap()).unwrap();
            fs::write(&document, DOCUMENT).unwrap();
            tighten_dirs(&root_path);
            write_claimed_journal(&runtime, &data);
            let lock =
                elastos_server::HeldInstallationLock::acquire(runtime.parent().unwrap()).unwrap();
            let absent = root_path.join("object-absent");
            let present = root_path.join("object-present");
            let held = held_copy.then(|| {
                let checksum = format!("sha256:{}", identity_of_file(&runtime).0);
                let image =
                    elastos_server::setup::verified_executable::VerifiedExecutable::prepare(
                        &runtime, &checksum,
                    )
                    .unwrap();
                assert_ne!(image.exec_path(), runtime);
                image
            });
            let mut command =
                Command::new(held.as_ref().map_or(&*runtime, |image| image.exec_path()));
            command
                .args(["--exact", TEST, "--nocapture"])
                .env("HOME", &root_path)
                .env("XDG_DATA_HOME", &root_path)
                .env("ELASTOS_UPDATE_CONTROLLER_HOST", "1")
                .env("ELASTOS_UPDATE_GENERATION", GENERATION)
                .env(CHILD, "1")
                .env(PROBE, &root_path)
                .env_remove("ELASTOS_HOME_ARCHIVE_REPAIR_RESTARTED")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0);
            if let Some(image) = &held {
                image.attach_std(&mut command, false).unwrap();
            }
            let mut child = command.spawn().unwrap();
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let stdout_task = std::thread::spawn(move || read_pipe(stdout));
            let stderr_task = std::thread::spawn(move || read_pipe(stderr));
            if let Err(message) = wait_for_file(&absent, &mut child, Duration::from_secs(180)) {
                fail_child(&mut child, stdout_task, stderr_task, &message);
            }
            assert!(absent.is_file(), "first boot registered object-provider");
            assert!(
                !present.is_file(),
                "object-provider was present before repair"
            );
            copy_tree(&saved, &data.join("capsules/.archives"));
            tighten_dirs(&data);
            fs::remove_file(
                runtime
                    .parent()
                    .unwrap()
                    .join(".elastos.update-journal.json"),
            )
            .unwrap();
            drop(lock);
            if let Err(message) = wait_for_file(&present, &mut child, Duration::from_secs(180)) {
                fail_child(&mut child, stdout_task, stderr_task, &message);
            }
            let status = match wait_for_exit(&mut child, Duration::from_secs(60)) {
                Ok(status) => status,
                Err(message) => fail_child(&mut child, stdout_task, stderr_task, &message),
            };
            reap_group(child.id());
            let reported = format!(
                "{}{}",
                String::from_utf8_lossy(&stdout_task.join().unwrap()),
                String::from_utf8_lossy(&stderr_task.join().unwrap())
            );
            assert!(
                status.success() && present.is_file(),
                "object-provider was not registered after archive repair\n{reported}"
            );
            assert_eq!(fs::read(&document).unwrap(), DOCUMENT);
        }

        fn cutover_child() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime
                .block_on(super::super::run_browser_home(true))
                .unwrap_or_else(|error| panic!("{error:#}"));
        }

        fn fail_child(
            child: &mut std::process::Child,
            stdout_task: std::thread::JoinHandle<Vec<u8>>,
            stderr_task: std::thread::JoinHandle<Vec<u8>>,
            message: &str,
        ) -> ! {
            reap_group(child.id());
            let _ = child.wait();
            let reported = format!(
                "{}{}",
                String::from_utf8_lossy(&stdout_task.join().unwrap()),
                String::from_utf8_lossy(&stderr_task.join().unwrap())
            );
            panic!("{message}\n{reported}");
        }

        fn read_pipe(mut pipe: impl Read) -> Vec<u8> {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        }

        fn wait_for_file(
            path: &Path,
            child: &mut std::process::Child,
            budget: Duration,
        ) -> Result<(), String> {
            let deadline = Instant::now() + budget;
            loop {
                if path.is_file() {
                    return Ok(());
                }
                if let Some(status) = child.try_wait().unwrap() {
                    return Err(format!(
                        "cutover Home exited ({status}) before {}",
                        path.display()
                    ));
                }
                if Instant::now() > deadline {
                    return Err(format!("timed out waiting for {}", path.display()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        fn wait_for_exit(
            child: &mut std::process::Child,
            budget: Duration,
        ) -> Result<std::process::ExitStatus, String> {
            let deadline = Instant::now() + budget;
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    return Ok(status);
                }
                if Instant::now() > deadline {
                    return Err("timed out waiting for the restarted Home to exit".to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        fn reap_group(pid: u32) {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }

        fn isolated_data(root: &Path) -> PathBuf {
            if cfg!(target_os = "macos") {
                root.join("Library/Application Support/elastos")
            } else {
                root.join("elastos")
            }
        }

        fn install_object_home(data: &Path, runtime: &Path) {
            fs::create_dir_all(data).unwrap();
            let probe = compile_object_probe(data);
            let folder = data.join("capsules/object-provider");
            fs::create_dir_all(&folder).unwrap();
            let mut manifest: serde_json::Value = serde_json::from_str(include_str!(
                "../../../../capsules/object-provider/capsule.json"
            ))
            .unwrap();
            manifest["requires"] = serde_json::json!([]);
            fs::write(
                folder.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            for (name, bytes) in [
                ("icons/icon-32.png", &b"png"[..]),
                ("icons/icon-64.png", &b"png"[..]),
                ("icons/icon-128.png", &b"png"[..]),
                ("icons/icon-256.png", &b"png"[..]),
            ] {
                let path = folder.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
            let archive = pack_tree(&folder, "pkg");
            let (archive_sha, archive_cid, archive_size) = identity_of_bytes(&archive);
            let cache = data.join("capsules/.archives");
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join(&archive_sha), &archive).unwrap();
            fs::write(folder.join(".elastos-cid"), format!("{archive_cid}\n")).unwrap();
            fs::write(
                folder.join(".elastos-artifact-sha256"),
                format!("{archive_sha}\n"),
            )
            .unwrap();
            let bundle = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
            let (probe_sha, probe_cid, probe_size) = identity_of_file(&probe);
            let (runtime_sha, runtime_cid, runtime_size) = identity_of_file(runtime);
            let platform = elastos_server::setup::detect_platform();
            let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
            let signer = elastos_server::crypto::encode_signing_key_did(&key);
            let components = serde_json::json!({
                "schema": "elastos.components/v1",
                "capsules": {},
                "profiles": {},
                "external": {"object-provider": {
                    "version": "0.2.0",
                    "install_path": "bin/object-provider",
                    "provider_runtime": {
                        "role": "provider",
                        "substrate": "native",
                        "runtime_abi": "elastos.provider-stdio/v1",
                        "execution": "native-provider",
                        "provides": "elastos://object/*"
                    },
                    "platforms": {(&platform): {
                        "release_path": "object-provider",
                        "install_path": "bin/object-provider",
                        "checksum": format!("sha256:{probe_sha}"),
                        "cid": probe_cid,
                        "size": probe_size
                    }},
                    "capsule_metadata": {
                        "install_path": "capsules/object-provider",
                        "platforms": {"*": {
                            "release_path": "object-provider-capsule.tar.gz",
                            "extract_path": "pkg",
                            "checksum": format!("sha256:{archive_sha}"),
                            "cid": archive_cid,
                            "size": archive_size,
                            "bundle_cid": bundle
                        }}
                    }
                }}
            });
            let components_bytes = serde_json::to_vec(&components).unwrap();
            let (components_sha, components_cid, components_size) =
                identity_of_bytes(&components_bytes);
            fs::write(data.join("components.json"), &components_bytes).unwrap();
            let records = capsule_records(&CapsuleRows {
                key: &key,
                signer: &signer,
                platform: &platform,
                probe_sha: &probe_sha,
                probe_cid: &probe_cid,
                probe_size,
                archive_sha: &archive_sha,
                archive_cid: &archive_cid,
                archive_size,
                bundle: &bundle,
            });
            let mut release_payload = serde_json::json!({
                "schema": "elastos.release/v1",
                "version": "0.7.0",
                "channel": "stable",
                "platforms": {(elastos_server::update::detect_release_platform()): {
                    "binary": {"cid": runtime_cid, "sha256": runtime_sha, "size": runtime_size},
                    "components": {
                        "cid": components_cid,
                        "sha256": components_sha,
                        "size": components_size
                    }
                }}
            });
            release_payload
                .as_object_mut()
                .unwrap()
                .extend(records.as_object().unwrap().clone());
            let release = signed(&key, release_payload, "elastos.release.v1");
            let (release_sha, release_cid, _) = identity_of_bytes(&release);
            let head = signed(
                &key,
                serde_json::json!({
                    "schema": "elastos.release.head/v1",
                    "version": "0.7.0",
                    "channel": "stable",
                    "latest_release_cid": release_cid,
                    "release_sha256": release_sha
                }),
                "elastos.release.head.v1",
            );
            let (_, head_cid, _) = identity_of_bytes(&head);
            use elastos_common::localhost::{
                publisher_release_head_path, publisher_release_manifest_path,
            };
            let head_path = publisher_release_head_path(data);
            fs::create_dir_all(head_path.parent().unwrap()).unwrap();
            fs::write(&head_path, &head).unwrap();
            fs::write(publisher_release_manifest_path(data), &release).unwrap();
            fs::write(
                data.join("sources.json"),
                serde_json::to_vec(&serde_json::json!({
                    "schema": "elastos.trusted-sources/v1",
                    "default_source": "fixture",
                    "sources": [{
                        "name": "fixture",
                        "publisher_dids": [signer],
                        "channel": "stable",
                    "installed_version": "0.7.0",
                    "install_path": runtime.display().to_string(),
                        "head_cid": head_cid
                    }]
                }))
                .unwrap(),
            )
            .unwrap();
        }

        struct CapsuleRows<'a> {
            key: &'a ed25519_dalek::SigningKey,
            signer: &'a str,
            platform: &'a str,
            probe_sha: &'a str,
            probe_cid: &'a str,
            probe_size: u64,
            archive_sha: &'a str,
            archive_cid: &'a str,
            archive_size: u64,
            bundle: &'a str,
        }

        fn capsule_records(rows: &CapsuleRows<'_>) -> serde_json::Value {
            // A binary row has no folder CID. Admission uses this syntactic pin.
            const BINARY_BUNDLE: &str =
                "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu";
            let specs = [
                (
                    rows.platform,
                    rows.probe_sha,
                    rows.probe_cid,
                    rows.probe_size,
                    "object-provider",
                    BINARY_BUNDLE,
                ),
                (
                    "*",
                    rows.archive_sha,
                    rows.archive_cid,
                    rows.archive_size,
                    "object-provider-capsule.tar.gz",
                    rows.bundle,
                ),
            ];
            let mut v2 = Vec::new();
            for (row_platform, sha, cid, size, release_path, bundle) in specs {
                let payload = serde_json::json!({
                    "schema": "elastos.capsule.record/v2",
                    "name": "object-provider",
                    "platform": row_platform,
                    "capsule_version": "0.2.0",
                    "sha256": sha,
                    "size": size,
                    "cid": cid,
                    "bundle_cid": bundle,
                    "release_path": release_path,
                    "signer_did": rows.signer
                });
                v2.push(
                    serde_json::from_slice::<serde_json::Value>(&signed(
                        rows.key,
                        payload,
                        "elastos.capsule.record.v2",
                    ))
                    .unwrap(),
                );
            }
            let v1: Vec<_> = v2
                .iter()
                .map(|envelope| {
                    let mut payload = envelope["payload"].clone();
                    payload.as_object_mut().unwrap().remove("bundle_cid");
                    payload["schema"] = serde_json::json!("elastos.capsule.record/v1");
                    serde_json::from_slice::<serde_json::Value>(&signed(
                        rows.key,
                        payload,
                        "elastos.capsule.record.v1",
                    ))
                    .unwrap()
                })
                .collect();
            serde_json::json!({"capsule_records": v1, "capsule_records_v2": v2})
        }

        fn signed(
            key: &ed25519_dalek::SigningKey,
            payload: serde_json::Value,
            domain: &str,
        ) -> Vec<u8> {
            let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
                key,
                domain,
                &serde_json::to_vec(&payload).unwrap(),
            );
            serde_json::to_vec(&serde_json::json!({
                "payload": payload,
                "signature": signature,
                "signer_did": signer_did
            }))
            .unwrap()
        }

        fn compile_object_probe(data: &Path) -> PathBuf {
            use elastos_common::test_process::TestCommand as _;
            let source = data.join("object-probe.rs");
            let probe = data.join("bin/object-provider");
            fs::create_dir_all(probe.parent().unwrap()).unwrap();
            fs::write(&source, OBJECT_PROBE_SOURCE).unwrap();
            let built = Command::new("rustc")
                .args(["--edition", "2021", "-o"])
                .arg(&probe)
                .arg(&source)
                .test_output()
                .unwrap();
            assert!(
                built.status.success(),
                "object probe build failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
            let _ = fs::remove_file(&source);
            probe
        }

        const OBJECT_PROBE_SOURCE: &str = r##"
use std::io::{self, BufRead as _, Write as _};

fn main() {
    let mut stdout = io::stdout().lock();
    let reply = concat!(
        r#"{"status":"ok","data":{"provider":"object-provider","#,
        r#""protocol_version":"elastos.provider-stdio/v1"}}"#
    );
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else {
            break;
        };
        writeln!(stdout, "{reply}").unwrap();
        let _ = stdout.flush();
        if line.contains("shutdown") {
            break;
        }
    }
}
"##;

        fn pack_tree(dir: &Path, prefix: &str) -> Vec<u8> {
            let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut archive = tar::Builder::new(encoder);
            fn add(
                archive: &mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>,
                dir: &Path,
                prefix: &str,
            ) {
                let mut entries: Vec<_> = fs::read_dir(dir)
                    .unwrap()
                    .map(|entry| entry.unwrap())
                    .collect();
                entries.sort_by_key(|entry| entry.file_name());
                for entry in entries {
                    let path = entry.path();
                    let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
                    if path.is_dir() {
                        add(archive, &path, &name);
                    } else {
                        let bytes = fs::read(&path).unwrap();
                        let mut header = tar::Header::new_gnu();
                        header.set_size(bytes.len() as u64);
                        header.set_mode(0o644);
                        header.set_cksum();
                        archive
                            .append_data(&mut header, &name, bytes.as_slice())
                            .unwrap();
                    }
                }
            }
            add(&mut archive, dir, prefix);
            archive.into_inner().unwrap().finish().unwrap()
        }

        fn identity_of_file(path: &Path) -> (String, String, u64) {
            let mut file = File::open(path).unwrap();
            let mut hasher = sha2::Sha256::new();
            let mut buffer = [0u8; 1024 * 1024];
            let mut size = 0u64;
            loop {
                let read = file.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                size += read as u64;
            }
            let digest = hasher.finalize();
            (hex::encode(digest), cid_of_digest(digest.as_slice()), size)
        }

        fn identity_of_bytes(bytes: &[u8]) -> (String, String, u64) {
            let digest = sha2::Sha256::digest(bytes);
            (
                hex::encode(digest),
                cid_of_digest(digest.as_slice()),
                bytes.len() as u64,
            )
        }

        fn cid_of_digest(digest: &[u8]) -> String {
            cid::Cid::new_v1(
                0x55,
                cid::multihash::Multihash::<64>::wrap(0x12, digest).unwrap(),
            )
            .to_string()
        }

        fn write_claimed_journal(runtime: &Path, data: &Path) {
            use elastos_common::localhost::{
                publisher_release_head_path, publisher_release_manifest_path,
            };
            let data = fs::canonicalize(data).unwrap();
            let runtime_hash = identity_of_file(runtime).0;
            let runtime_mode = fs::metadata(runtime).unwrap().mode() & 0o777;
            let files = [
                ("components", data.join("components.json")),
                ("sources", data.join("sources.json")),
                ("release_head", publisher_release_head_path(&data)),
                ("release_manifest", publisher_release_manifest_path(&data)),
            ];
            let mut entries = vec![journal_entry("runtime_binary", &runtime_hash, runtime_mode)];
            for (id, path) in files {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
                let (hash, _, _) = identity_of_file(&path);
                entries.push(journal_entry(id, &hash, 0o600));
            }
            let journal = serde_json::json!({
                "schema": "elastos.install-transaction/v4",
                "transaction_id": "a".repeat(32),
                "data_dir": data.display().to_string(),
                "binary_basename": runtime.file_name().unwrap().to_string_lossy(),
                "phase": "committed",
                "entries": entries,
                "restart": {
                    "plan": {
                        "request_id": "c".repeat(32),
                        "controller_sha256": runtime_hash,
                        "launch_plan_sha256": runtime_hash,
                        "support_sha256": runtime_hash,
                        "previous_version": "0.7.0",
                        "candidate_version": "0.7.1",
                        "previous_binary_sha256": runtime_hash
                    },
                    "phase": "candidate_start_claimed",
                    "generation": GENERATION,
                    "pid": null,
                    "process_start": null
                }
            });
            let path = runtime
                .parent()
                .unwrap()
                .join(".elastos.update-journal.json");
            fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        fn journal_entry(id: &str, hash: &str, mode: u32) -> serde_json::Value {
            serde_json::json!({
                "id": id,
                "original_sha256": hash,
                "original_mode": mode,
                "staged_sha256": hash,
                "staged_mode": mode
            })
        }

        fn copy_tree(from: &Path, to: &Path) {
            fs::create_dir_all(to).unwrap();
            for entry in fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let dest = to.join(entry.file_name());
                if entry.path().is_dir() {
                    copy_tree(&entry.path(), &dest);
                } else {
                    fs::copy(entry.path(), dest).unwrap();
                }
            }
        }

        fn tighten_dirs(root: &Path) {
            if root.is_dir() {
                fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
                for entry in fs::read_dir(root).unwrap() {
                    tighten_dirs(&entry.unwrap().path());
                }
            }
        }
    }
}
