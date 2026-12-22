// Runtime owns a disposable installation. Only the Home end of the
// socket pair crosses exec. The child has its own empty Home directory.
use super::managed::{Endpoint, LocalRoots, ManagedStartup, VerifiedInstall};
use elastos_server::host_lock::FileLock;
use elastos_server::managed::{AdmittedIdentity, Peer, Role};
use std::fs;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const PROBE: &str = "server_infra::managed_tests::home_identity_probe";
const OWNER_PROBE: &str = "server_infra::managed_tests::home_owner_probe";
pub(super) const LIMIT: Duration = Duration::from_secs(10);

pub(super) const RUNTIME: Peer = Peer {
    install: NonZeroU64::MIN,
    generation: NonZeroU64::MIN,
    role: Role::Runtime,
};
pub(super) const HOME: Peer = Peer {
    role: Role::Home,
    ..RUNTIME
};

pub(super) fn admit(
    root: &Path,
    expected: &str,
    stream: UnixStream,
) -> anyhow::Result<ManagedStartup> {
    let install = VerifiedInstall {
        id: RUNTIME.install,
        root,
        did: expected,
    };
    ManagedStartup::admit(
        install,
        RUNTIME.generation,
        RUNTIME.role,
        Endpoint { peer: HOME, stream },
    )
}

fn receive(stream: UnixStream) -> anyhow::Result<AdmittedIdentity> {
    Endpoint {
        peer: RUNTIME,
        stream,
    }
    .request_identity(HOME)
}

fn home_identity() -> Option<AdmittedIdentity> {
    use std::os::fd::AsFd;
    std::env::var_os("ELASTOS_TEST_MANAGED_HOME")?;
    let home = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    Some(receive(home).unwrap())
}

#[test]
fn home_identity_probe() {
    let Some(identity) = home_identity() else {
        return;
    };
    let did = identity.did();
    assert!(!Path::new("identity").exists());
    fs::write("received", format!("{} {did}", std::process::id())).unwrap();
}

fn start(
    root: &Path,
    expected: &str,
    home_dir: &Path,
    children: &mut Vec<u32>,
    probe: &str,
) -> anyhow::Result<()> {
    let (runtime, home) = UnixStream::pair().unwrap();
    runtime.set_write_timeout(Some(LIMIT)).unwrap();
    home.set_read_timeout(Some(LIMIT)).unwrap();
    runtime.set_read_timeout(Some(LIMIT)).unwrap();
    home.set_write_timeout(Some(LIMIT)).unwrap();
    let startup = admit(root, expected, runtime)?;
    let child = spawn_home(home_dir, home, probe);
    children.push(child.id());
    let served = if probe == DECRYPT_PROBE {
        if home_dir.join("control").exists() {
            LegacyDecrypt::serve_decrypt(startup)
        } else {
            startup.serve_decrypt()
        }
        .map(|()| None)
    } else if probe == PREPARE_PROBE {
        // A legacy read on the readable install would produce the same marker.
        crate::localhost_file_migration::take_legacy_prepare_key_reads();
        startup
            .prepare("fixture")
            .and_then(|prepared| check_second_prepare(root, || prepared.serve_identity()))
            .map(Some)
    } else {
        startup.serve_identity().map(|()| None)
    };
    wait_child(child);
    if let Some((_host, plan)) = served.unwrap() {
        assert_eq!(
            crate::localhost_file_migration::take_legacy_prepare_key_reads(),
            0,
            "managed prepare read identity/device.key through the Home loader"
        );
        assert!(matches!(
            plan,
            LocalRoots::Ready(crate::localhost_file_migration::MarkerPlan::Write)
        ));
    }
    Ok(())
}

fn spawn_home(home_dir: &Path, home: UnixStream, probe: &str) -> std::process::Child {
    home_command(home_dir, home, probe).spawn().unwrap()
}

fn home_command(home_dir: &Path, home: UnixStream, probe: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.env_clear();
    if probe == CHECK_PROBE {
        if let Some(mode) = std::env::var_os(RESTORE_CHECK) {
            command.env(RESTORE_CHECK, mode);
        }
    }
    // The falsifier keeps both Runtime passes and restores Home's old read.
    if probe == PREPARE_PROBE && std::env::var_os("ELASTOS_TEST_RESTORE_HOME_PREPARE").is_none() {
        command.env("ELASTOS_TEST_RUNTIME_PREPARE", "1");
    }
    command
        .args(["--exact", probe, "--nocapture"])
        .env("HOME", home_dir)
        .env("XDG_DATA_HOME", home_dir)
        .env("ELASTOS_TEST_MANAGED_HOME", "1")
        .current_dir(home_dir)
        .stdin(Stdio::from(OwnedFd::from(home)));
    command
}

pub(super) fn wait_child(mut child: std::process::Child) {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("startup probe did not finish");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn missing_identity_preserves_root() {
    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let identity = root.join("identity");
    let lock = identity.join("identity.lock");
    let key = identity.join("device.key");
    let inode = fs::metadata(&lock).unwrap().ino();
    let mut children = vec![];

    start(root, &did, home.path(), &mut children, PROBE).unwrap();
    assert_eq!(children.len(), 1);
    assert_ne!(children[0], std::process::id());
    let received = home.path().join("received");
    assert_eq!(
        fs::read_to_string(&received).unwrap(),
        format!("{} {did}", children[0])
    );
    fs::remove_file(&received).unwrap();
    children.clear();

    assert!(!identity.join("credentials.json").try_exists().unwrap());
    fs::remove_file(&key).unwrap();
    assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
    let result = start(root, &did, home.path(), &mut children, PROBE);
    let recreated = key.try_exists().unwrap();
    assert!(
        result.is_err(),
        "first read: {result:?}, children: {}, key recreated: {recreated}",
        children.len()
    );
    assert!(children.is_empty());
    assert!(!received.try_exists().unwrap());
    assert!(!recreated);
    assert_eq!(fs::metadata(lock).unwrap().ino(), inode);
    assert_eq!(fs::read_dir(identity).unwrap().count(), 1);
}

#[tokio::test]
async fn home_owner_probe() {
    let Some(identity) = home_identity() else {
        return;
    };
    let did = identity.did();
    let root = Path::new(".");
    // Deny the key only after admission. The legacy loader creates the lock
    // before opening device.key, even if the caller discards the read error.
    fs::create_dir("identity").unwrap();
    std::os::unix::fs::symlink("device.key", "identity/device.key").unwrap();
    let lock = root.join("identity/identity.lock");
    assert!(!lock.try_exists().unwrap());

    let audit = std::sync::Arc::new(super::primitives::audit::AuditLog::new());
    let registry = super::managed::session_registry(&identity, audit).await;
    let session = registry
        .create_session(super::session::SessionType::Shell, None)
        .await;
    let owner = registry
        .validate_token(&session.token)
        .await
        .unwrap()
        .owner
        .unwrap();
    assert_eq!(owner, did);
    assert!(!lock.try_exists().unwrap(), "Home attempted a key read");
    fs::write("owner", format!("{} {owner}", std::process::id())).unwrap();

    // Reconnect the legacy call under the same denial to check the witness.
    assert!(super::local_session_owner(root).is_err());
    assert!(lock.is_file());
}

#[test]
fn owner_uses_admitted_did() {
    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    assert_eq!(super::local_session_owner(root).unwrap(), did);
    let mut children = vec![];
    start(root, &did, home.path(), &mut children, OWNER_PROBE).unwrap();
    assert_eq!(children.len(), 1);
    assert_ne!(children[0], std::process::id());
    assert_eq!(
        fs::read_to_string(home.path().join("owner")).unwrap(),
        format!("{} {did}", children[0])
    );
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
}

fn check_second_prepare<T>(root: &Path, second: impl FnOnce() -> T) -> T {
    let marker = root.join(MARKER);
    assert_eq!(elastos_server::local_apps::local_apps_refusal(root), None);
    let first = fs::read(&marker).unwrap();
    let inode = fs::metadata(&marker).unwrap().ino();
    let result = second();
    assert_eq!(elastos_server::local_apps::local_apps_refusal(root), None);
    assert_eq!(fs::read(&marker).unwrap(), first);
    assert_eq!(fs::metadata(&marker).unwrap().ino(), inode);
    result
}

// The block from PREPARE_PROBE through prepare_uses_runtime_identity also
// runs unchanged with the identity-only start helper on the parent.
const PREPARE_PROBE: &str = "server_infra::managed_tests::home_prepare_probe";
const MARKER: &str = "identity/localhost-file-key-v1";

fn assert_unmade(root: &Path) {
    for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
        assert!(!root.join(name).try_exists().unwrap(), "{name}");
    }
    assert!(!elastos_server::update_controller::update_can_roll_back(
        root
    ));
}

#[test]
fn home_prepare_probe() {
    let Some(identity) = home_identity() else {
        return;
    };
    let root = Path::new(".");
    assert_unmade(root);
    let lock = root.join("identity/identity.lock");
    assert!(!lock.try_exists().unwrap());
    // S02's identity-only start leaves preparation to Home. S03 delegates it
    // to Runtime. Reconnect the Home call with the same denial and assertions.
    if std::env::var_os("ELASTOS_TEST_RUNTIME_PREPARE").is_none() {
        crate::localhost_file_migration::prepare_localhost_files(root).unwrap();
    }
    // The Home loader creates the lock before opening the denied device.key.
    // The helper returns Ok even when it records a refusal.
    let refusal = elastos_server::local_apps::local_apps_refusal(root);
    assert!(
        !lock.try_exists().unwrap(),
        "Home attempted to read identity/device.key during prepare: {refusal:?}"
    );
    assert_eq!(refusal, None);
    assert!(!root.join(MARKER).try_exists().unwrap());
    fs::write(
        "prepared",
        format!("{} {}", std::process::id(), identity.did()),
    )
    .unwrap();
}

#[test]
fn prepare_uses_runtime_identity() {
    use crate::localhost_file_migration as migration;
    use elastos_server::{host_lock::active_host_process, local_apps::local_apps_refusal};

    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let expected = {
        let key = elastos_identity::load_existing_device_key(root).unwrap();
        migration::localhost_marker_record(&migration::localhost_file_key(&key).unwrap())
    };

    // Exercise the original entry with a readable key on a separate install.
    let control = tempfile::tempdir().unwrap();
    let readable = control.path();
    let key = elastos_identity::load_or_create_device_key(readable).unwrap();
    migration::prepare_localhost_files(readable).unwrap();
    assert_eq!(local_apps_refusal(readable), None);
    assert_eq!(
        fs::read(readable.join(MARKER)).unwrap(),
        migration::localhost_marker_record(&migration::localhost_file_key(&key).unwrap())
    );

    assert_unmade(root);
    assert!(!root.join(MARKER).try_exists().unwrap());
    fs::create_dir(home.path().join("identity")).unwrap();
    std::os::unix::fs::symlink("device.key", home.path().join("identity/device.key")).unwrap();
    let install = root.to_owned();
    let writers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let observed = writers.clone();
    struct ClearMarkerHook;
    impl Drop for ClearMarkerHook {
        fn drop(&mut self) {
            migration::set_localhost_migration_before_marker(None);
        }
    }
    let _clear = ClearMarkerHook;
    migration::set_localhost_migration_before_marker(Some(Box::new(move || {
        assert_unmade(&install);
        let host = active_host_process(&install).unwrap().unwrap();
        assert_eq!(host.pid, std::process::id());
        observed.borrow_mut().push(host.pid);
    })));
    let mut children = vec![];
    start(root, &did, home.path(), &mut children, PREPARE_PROBE).unwrap();
    assert_eq!(children.len(), 1);
    assert_ne!(children[0], std::process::id());
    assert_eq!(
        fs::read_to_string(home.path().join("prepared")).unwrap(),
        format!("{} {did}", children[0])
    );
    assert_eq!(*writers.borrow(), [std::process::id()]);
    assert_eq!(local_apps_refusal(root), None);
    assert_eq!(fs::read(root.join(MARKER)).unwrap(), expected);
    assert!(active_host_process(root).unwrap().is_none());
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
}

fn request_startup(root: &Path, did: &str) -> (ManagedStartup, UnixStream) {
    use elastos_server::managed::StartupRequest;
    use std::io::Write;

    let (stream, mut home) = UnixStream::pair().unwrap();
    home.set_read_timeout(Some(LIMIT)).unwrap();
    let startup = admit(root, did, stream).unwrap();
    let request = StartupRequest::Identity { home: HOME };
    home.write_all(&serde_json::to_vec(&request).unwrap())
        .unwrap();
    home.shutdown(std::net::Shutdown::Write).unwrap();
    (startup, home)
}

#[test]
fn prepare_preserves_a_deferred_move_and_clears_it_only_after_success() {
    use crate::localhost_file_migration::{MarkerPlan, LOCALHOST_FILES_PENDING_UPDATE};
    use elastos_server::{local_apps::local_apps_refusal, update_controller};

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let claim = update_controller::claim_file_move_for_update(root).unwrap();
    let (startup, _home) = request_startup(root, &did);
    let prepared = startup.prepare("fixture").unwrap();
    assert_eq!(
        local_apps_refusal(root).as_deref(),
        Some(LOCALHOST_FILES_PENDING_UPDATE)
    );
    assert!(!root.join(MARKER).try_exists().unwrap());
    drop(claim);
    let (host, marker) = prepared.serve_identity().unwrap();
    assert!(matches!(marker, LocalRoots::Ready(MarkerPlan::Write)));
    assert!(root.join(MARKER).is_file());
    assert_eq!(local_apps_refusal(root), None);
    drop(host);

    let (next, _home) = request_startup(root, &did);
    let (_host, marker) = next.prepare("fixture").unwrap().serve_identity().unwrap();
    assert!(matches!(marker, LocalRoots::Ready(MarkerPlan::Keep)));
}

#[test]
fn second_prepare_replies_with_the_admitted_identity() {
    use crate::localhost_file_migration::MarkerPlan;
    use elastos_server::managed::StartupResult;

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let (startup, home) = request_startup(root, &did);
    let prepared = startup.prepare("fixture").unwrap();
    let (host, plan) = check_second_prepare(root, || prepared.serve_identity()).unwrap();
    assert!(matches!(plan, LocalRoots::Ready(MarkerPlan::Write)));
    let reply: StartupResult = serde_json::from_reader(home).unwrap();
    assert_eq!(reply.public_did(RUNTIME).unwrap(), did);
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
    drop(host);
    assert!(elastos_server::host_lock::active_host_process(root)
        .unwrap()
        .is_none());
}

#[test]
fn second_prepare_rechecks_the_admitted_identity_before_replying() {
    use std::io::Read;

    for replace in [false, true] {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let (startup, mut home) = request_startup(root, &did);
        let prepared = startup.prepare("fixture").unwrap();
        let first = fs::read(root.join(MARKER)).unwrap();
        let key = root.join("identity/device.key");
        fs::remove_file(&key).unwrap();
        if replace {
            assert_ne!(elastos_identity::load_or_create_did(root).unwrap().1, did);
        }
        assert!(prepared.serve_identity().is_err());
        assert_eq!(home.read(&mut [0]).unwrap(), 0);
        assert_eq!(key.try_exists().unwrap(), replace);
        assert_eq!(fs::read(root.join(MARKER)).unwrap(), first);
        assert!(elastos_server::host_lock::active_host_process(root)
            .unwrap()
            .is_none());
    }
}

#[test]
fn startup_refuses_a_changed_identity_and_an_unusable_channel() {
    let root = tempfile::tempdir().unwrap();
    let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
    let (runtime, home) = UnixStream::pair().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (_, different) = elastos_identity::load_or_create_did(other.path()).unwrap();
    assert!(admit(root.path(), &different, runtime).is_err());
    assert_eq!(
        elastos_identity::load_existing_did(root.path()).unwrap().1,
        did
    );
    assert!(receive(home).is_err());

    let (runtime, home) = UnixStream::pair().unwrap();
    let startup = admit(root.path(), &did, runtime).unwrap();
    drop(home);
    assert!(startup.serve_identity().is_err());
}

#[test]
fn startup_checks_the_inherited_peer_and_the_actual_request() {
    use elastos_server::managed::StartupRequest;
    use std::io::{Read, Write};
    let root = tempfile::tempdir().unwrap();
    let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
    for wrong in [
        RUNTIME,
        Peer {
            generation: NonZeroU64::new(2).unwrap(),
            ..HOME
        },
        Peer {
            install: NonZeroU64::new(2).unwrap(),
            ..HOME
        },
    ] {
        let (stream, _other) = UnixStream::pair().unwrap();
        let install = VerifiedInstall {
            id: RUNTIME.install,
            root: root.path(),
            did: &did,
        };
        assert!(ManagedStartup::admit(
            install,
            RUNTIME.generation,
            RUNTIME.role,
            Endpoint {
                peer: wrong,
                stream
            }
        )
        .is_err());

        let (runtime, mut home) = UnixStream::pair().unwrap();
        let startup = admit(root.path(), &did, runtime).unwrap();
        let request = StartupRequest::Identity { home: wrong };
        home.write_all(&serde_json::to_vec(&request).unwrap())
            .unwrap();
        home.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(startup.serve_identity().is_err());
        assert_eq!(home.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn legacy_startup_still_bootstraps_its_own_root() {
    let root = tempfile::tempdir().unwrap();
    let key = elastos_identity::load_or_create_device_key(root.path()).unwrap();
    let did = elastos_identity::derive_did(&key).1;
    assert_eq!(
        elastos_identity::load_existing_did(root.path()).unwrap().1,
        did
    );
}

/// The controller's lock. A child that another test is starting can hold this
/// descriptor until exec, so closing it is not enough. Unlock like FileLock.
struct Lease(fs::File);

impl std::ops::Deref for Lease {
    type Target = fs::File;

    fn deref(&self) -> &fs::File {
        &self.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn rollback(root: &Path) -> Lease {
    let controller = root.join("update-controller");
    fs::create_dir(&controller).unwrap();
    let lease = fs::File::create(controller.join("controller.lock")).unwrap();
    lease.try_lock().unwrap();
    fs::write(controller.join("active-request.json"), b"{}").unwrap();
    assert!(elastos_server::update_controller::update_can_roll_back(
        root
    ));
    Lease(lease)
}

cli_only! {
#[tokio::test]
async fn legacy_browser_and_standalone_still_check_identity_first() {
    for setup in [
        super::setup_control_plane_infrastructure,
        super::setup_gateway_infrastructure,
    ] {
        let root = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(root.path()).unwrap();
        let key = root.path().join("identity/device.key");
        fs::write(&key, b"incomplete").unwrap();
        super::set_startup_data_dir(Some(root.path().to_owned()));
        let result = setup().await;
        super::set_startup_data_dir(None);
        let error = result.err().expect("startup accepted an incomplete key");
        assert!(error
            .to_string()
            .starts_with("identity/device.key cannot be read"));
        assert_eq!(fs::metadata(key).unwrap().len(), 10);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

#[test]
fn home_marker_probe() {
    use std::os::fd::AsFd;
    if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
        return;
    }
    let home = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    home.set_read_timeout(Some(LIMIT)).unwrap();
    let admitted = match receive(home) {
        Ok(_) => true,
        Err(err) => {
            assert!(
                err.downcast_ref::<serde_json::Error>()
                    .is_some_and(|e| e.is_eof()),
                "{err}"
            );
            false
        }
    };
    assert_unmade(Path::new("."));
    assert!(!Path::new("identity").exists());
    fs::write("result", format!("{} {admitted}", std::process::id())).unwrap();
}

// On S03 bind marker_start to legacy_marker_start. The probe, read fault and
// assertions below are identical on both sides of the change.
fn marker_start(_root: &Path, startup: ManagedStartup) -> bool {
    matches!(
        startup
            .prepare("fixture")
            .and_then(|prepared| prepared.serve_identity()),
        Ok((_, LocalRoots::Ready(_)))
    )
}

fn legacy_marker_start(root: &Path, startup: ManagedStartup) -> bool {
    // Run the actual pending && localhost_marker_mismatches gate, including
    // ensure_file_backed_roots and Auth. An empty install stops at the next
    // required provider, before any helper can start.
    super::set_startup_data_dir(Some(root.to_owned()));
    let error = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(super::setup_server_infrastructure_impl(
            true,
            elastos_server::ipfs::IpfsHostRole::User,
            None,
        ))
        .err()
        .expect("fixture has no localhost-provider");
    super::set_startup_data_dir(None);
    assert!(
        error
            .to_string()
            .contains("Home does not start without localhost-provider"),
        "{error:#}"
    );
    startup.serve_identity().unwrap();
    !elastos_server::local_apps::refusal_leaves_elastos_unmade(root)
}

#[test]
fn unknown_marker_keeps_roots_absent() {
    // Provider resolution uses the process data directory even with a startup
    // root override. Isolate Runtime as well as the Home peer.
    const PROBE: &str = "ELASTOS_TEST_MARKER_RUNTIME";
    const RESTORE: &str = "ELASTOS_TEST_RESTORE_BOOLEAN_MARKER";
    if let Some(dir) = std::env::var_os(PROBE) {
        assert!(super::default_data_dir().starts_with(&dir));
        marker_case(false, legacy_marker_start);
        if std::env::var_os(RESTORE).is_some() {
            marker_case(true, legacy_marker_start);
        } else {
            marker_case(false, marker_start);
            marker_case(true, marker_start);
        }
        fs::File::create_new(Path::new(&dir).join("complete")).unwrap();
        return;
    }
    let runtime = tempfile::tempdir().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.env_clear();
    if std::env::var_os(RESTORE).is_some() {
        command.env(RESTORE, "1");
    }
    let child = command
        .args([
            "--exact",
            "server_infra::managed_tests::unknown_marker_keeps_roots_absent",
            "--nocapture",
        ])
        .env("HOME", runtime.path())
        .env("XDG_DATA_HOME", runtime.path())
        .env(PROBE, runtime.path())
        .current_dir(runtime.path())
        .spawn()
        .unwrap();
    wait_child(child);
    assert!(runtime.path().join("complete").is_file());
}

fn marker_case(deny: bool, gate: fn(&Path, ManagedStartup) -> bool) {
    use crate::localhost_file_migration::{FAIL_PENDING_MARKER, LOCALHOST_FILES_PENDING_UPDATE};
    use elastos_server::local_apps::{local_apps_health_line, local_apps_refusal};
    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let marker = root.join(MARKER);
    let old = b"elastos-localhost-file-v1\n";
    fs::write(&marker, old).unwrap();
    assert_unmade(root);
    let lease = rollback(root);
    let (stream, peer) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    let startup = admit(root, &did, stream).unwrap();
    let child = spawn_home(
        home.path(),
        peer,
        "server_infra::managed_tests::home_marker_probe",
    );
    let pid = child.id();
    assert_ne!(pid, std::process::id());
    FAIL_PENDING_MARKER.set(deny.then_some(0));
    let eligible = gate(root, startup);
    let reader = FAIL_PENDING_MARKER.take();
    wait_child(child);
    assert_eq!(reader, deny.then(std::process::id));
    assert_eq!(fs::read(&marker).unwrap(), old);
    assert!(elastos_server::update_controller::update_can_roll_back(
        root
    ));
    let present: Vec<_> = ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"]
        .into_iter()
        .filter(|name| root.join(name).try_exists().unwrap())
        .collect();
    let refusal = local_apps_refusal(root).unwrap();
    if deny {
        assert!(
            present.is_empty(),
            "created {present:?}, object eligible {eligible}, refusal {refusal}"
        );
        assert!(!eligible);
        assert!(elastos_server::local_apps::refusal_leaves_elastos_unmade(
            root
        ));
        for public in ["Public", "MyWebSite"] {
            assert!(!root.join(public).try_exists().unwrap());
        }
        assert!(local_apps_health_line(&refusal)
            .contains("identity/localhost-file-key-v1 is not readable."));
    } else {
        assert_eq!(present.len(), 5);
        assert!(eligible);
        assert!(root.join("ElastOS/System/Auth").is_dir());
        assert_eq!(refusal, LOCALHOST_FILES_PENDING_UPDATE);
    }
    assert_eq!(
        fs::read_to_string(home.path().join("result")).unwrap(),
        format!("{pid} {}", !deny)
    );
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
    assert_eq!(
        fs::read(root.join("update-controller/active-request.json")).unwrap(),
        b"{}"
    );
    drop(lease);
}
}

#[test]
fn pending_foreign_marker_waits_for_replacement_before_creating_roots() {
    use crate::localhost_file_migration as migration;
    use elastos_server::local_apps::local_apps_refusal;

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let marker = root.join(MARKER);
    let foreign = migration::localhost_marker_record(&[7; 32]);
    fs::write(&marker, &foreign).unwrap();
    let lease = rollback(root);
    let (startup, _home) = request_startup(root, &did);
    let (host, roots) = startup
        .prepare("fixture")
        .unwrap()
        .serve_identity()
        .unwrap();
    assert!(matches!(roots, LocalRoots::Deferred));
    assert_eq!(fs::read(&marker).unwrap(), foreign);
    assert_eq!(
        local_apps_refusal(root).as_deref(),
        Some(migration::LOCALHOST_FILES_PENDING_UPDATE)
    );
    drop(host);
    drop(lease);
    assert_unmade(root);
    for public in ["Public", "MyWebSite"] {
        assert!(!root.join(public).try_exists().unwrap());
    }

    let (next, _home) = request_startup(root, &did);
    let (_host, roots) = next.prepare("fixture").unwrap().serve_identity().unwrap();
    assert!(matches!(
        roots,
        LocalRoots::Ready(migration::MarkerPlan::Write)
    ));
    let key = elastos_identity::load_existing_device_key(root).unwrap();
    assert_eq!(
        fs::read(marker).unwrap(),
        migration::localhost_marker_record(&migration::localhost_file_key(&key).unwrap())
    );
    assert_eq!(local_apps_refusal(root), None);
    assert!(root.join("ElastOS/System/Auth").is_dir());
}

struct ClearPublicationHooks;
impl Drop for ClearPublicationHooks {
    fn drop(&mut self) {
        crate::localhost_file_migration::set_localhost_migration_before_marker(None);
        crate::localhost_file_migration::set_localhost_migration_before_rename(None);
    }
}

#[test]
fn managed_marker_survives_interrupted_startup() {
    use crate::localhost_file_migration::{localhost_marker_record, MarkerPlan};

    for reset in [false, true] {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        if reset {
            fs::write(root.join(MARKER), localhost_marker_record(&[7; 32])).unwrap();
        }
        let (startup, _home) = request_startup(root, &did);
        let prepared = {
            let _clear = ClearPublicationHooks;
            let install = root.to_owned();
            // Observe the actual rename. A check after prepare alone would
            // also pass if the folders were made just after publication.
            crate::localhost_file_migration::set_localhost_migration_before_rename(Some(Box::new(
                move |path| {
                    if path == install.join(MARKER) && !reset {
                        for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
                            assert!(install.join(name).is_dir(), "{name} missing before rename");
                        }
                    }
                },
            )));
            startup.prepare("fixture").unwrap()
        };
        let published = fs::read(root.join(MARKER)).unwrap();
        if reset {
            let key = root.join("identity/device.key");
            let saved = root.join("saved.key");
            fs::rename(&key, &saved).unwrap();
            let err = prepared.serve_identity().err().unwrap();
            assert_eq!(
                err.to_string(),
                "Runtime cannot read the installed identity. Restore it and restart."
            );
            fs::rename(saved, key).unwrap();
        } else {
            drop(prepared);
        }
        let (next, _home) = request_startup(root, &did);
        let (_host, roots) = next.prepare("fixture").unwrap().serve_identity().unwrap();
        assert!(matches!(roots, LocalRoots::Ready(MarkerPlan::Keep)));
        assert_eq!(fs::read(root.join(MARKER)).unwrap(), published);
        assert!(root.join("ElastOS/System/Auth").is_dir());
    }
}

#[test]
fn managed_retry_reports_pending_update_after_identity_repair() {
    use crate::localhost_file_migration::{
        localhost_marker_record, LOCALHOST_FILES_PENDING_UPDATE,
    };
    use elastos_server::{host_lock::active_host_process, local_apps::local_apps_refusal};

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let foreign = localhost_marker_record(&[7; 32]);
    fs::write(root.join(MARKER), &foreign).unwrap();
    let (startup, _home) = request_startup(root, &did);
    let key = root.join("identity/device.key");
    let saved = root.join("saved.key");
    fs::rename(&key, &saved).unwrap();
    let err = startup.prepare("fixture").err().unwrap();
    let reason = "Runtime cannot read the installed identity. Restore it and restart.";
    assert_eq!(err.to_string(), reason);
    assert_eq!(local_apps_refusal(root).as_deref(), Some(reason));
    assert!(active_host_process(root).unwrap().is_none());
    assert_unmade(root);

    fs::rename(saved, key).unwrap();
    let lease = rollback(root);
    let (next, _home) = request_startup(root, &did);
    let prepared = next.prepare("fixture").unwrap();
    let pending = Some(LOCALHOST_FILES_PENDING_UPDATE);
    assert_eq!(local_apps_refusal(root).as_deref(), pending);
    let (_host, roots) = prepared.serve_identity().unwrap();
    assert!(matches!(roots, LocalRoots::Deferred));
    assert_eq!(local_apps_refusal(root).as_deref(), pending);
    assert_eq!(fs::read(root.join(MARKER)).unwrap(), foreign);
    let _inherited = lease.try_clone().unwrap();
    drop(lease);
    assert_unmade(root);
}

#[test]
fn managed_recheck_preserves_this_starts_pending_update() {
    use crate::localhost_file_migration::{MarkerPlan, LOCALHOST_FILES_PENDING_UPDATE};
    use elastos_server::local_apps::local_apps_refusal;

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let _lease = rollback(root);
    let (startup, _home) = request_startup(root, &did);
    let prepared = startup.prepare("fixture").unwrap();
    let pending = Some(LOCALHOST_FILES_PENDING_UPDATE);
    assert_eq!(local_apps_refusal(root).as_deref(), pending);
    // With an existing root the recheck leaves migration to provider bringup.
    fs::create_dir(root.join("Local")).unwrap();
    let (_host, roots) = prepared.serve_identity().unwrap();
    assert!(matches!(roots, LocalRoots::Ready(MarkerPlan::Write)));
    assert_eq!(local_apps_refusal(root).as_deref(), pending);
    assert!(!root.join(MARKER).try_exists().unwrap());
}

#[test]
fn managed_folder_failure_retries_without_a_matching_marker() {
    use crate::localhost_file_migration::{localhost_marker_record, MarkerPlan};
    use elastos_server::{host_lock::active_host_process, local_apps::local_apps_refusal};

    for reset in [false, true] {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        if reset {
            fs::write(root.join(MARKER), localhost_marker_record(&[7; 32])).unwrap();
        }
        // Public comes after Local and before Users in the real root creator.
        let obstacle = root.join("Public");
        fs::write(&obstacle, b"keep").unwrap();
        let (startup, _home) = request_startup(root, &did);
        let err = startup
            .prepare("fixture")
            .and_then(|prepared| prepared.serve_identity())
            .err()
            .unwrap();
        let reason = "Runtime cannot prepare local app folders. Check permissions and restart.";
        assert_eq!(err.to_string(), reason);
        assert_eq!(local_apps_refusal(root).as_deref(), Some(reason));
        assert!(active_host_process(root).unwrap().is_none());
        assert_eq!(fs::read(&obstacle).unwrap(), b"keep");
        assert!(root.join("Local").is_dir());
        assert!(!root.join("Users").try_exists().unwrap());
        assert!(!root.join("ElastOS/System/Auth").try_exists().unwrap());
        if reset {
            assert_eq!(
                fs::read(root.join(MARKER)).unwrap(),
                b"elastos-localhost-file-v1\n"
            );
        } else {
            assert!(!root.join(MARKER).try_exists().unwrap());
        }
        fs::remove_file(obstacle).unwrap();
        let (next, _home) = request_startup(root, &did);
        let (_host, roots) = next.prepare("fixture").unwrap().serve_identity().unwrap();
        assert!(matches!(roots, LocalRoots::Ready(MarkerPlan::Write)));
        assert_eq!(local_apps_refusal(root), None);
        assert!(root.join("UsersAI").is_dir());
        assert!(root.join("ElastOS/System/Auth").is_dir());
        // With existing roots, normal provider bringup finishes the walk.
        let key = elastos_identity::load_existing_device_key(root).unwrap();
        crate::localhost_file_migration::localhost_provider_bridge_config(root, &key).unwrap();
        let file_key = crate::localhost_file_migration::localhost_file_key(&key).unwrap();
        assert_eq!(
            fs::read(root.join(MARKER)).unwrap(),
            localhost_marker_record(&file_key)
        );
    }
}

#[test]
fn managed_publication_rechecks_the_empty_install() {
    use crate::localhost_file_migration as migration;

    for add_root in [true, false] {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let key = elastos_identity::load_existing_device_key(root).unwrap();
        let matching =
            migration::localhost_marker_record(&migration::localhost_file_key(&key).unwrap());
        let foreign = migration::localhost_marker_record(&[7; 32]);
        fs::write(root.join(MARKER), &foreign).unwrap();
        let install = root.to_owned();
        let replacement = matching.clone();
        let _clear = ClearPublicationHooks;
        migration::set_localhost_migration_before_marker(Some(Box::new(move || {
            if add_root {
                fs::create_dir(install.join("Local")).unwrap();
            } else {
                fs::write(install.join(MARKER), &replacement).unwrap();
            }
        })));
        let (startup, _home) = request_startup(root, &did);
        let result = startup.prepare("fixture");
        let reason = if add_root {
            "Local app folders changed during startup. Restart Home."
        } else {
            "identity/localhost-file-key-v1 is changed while read. Leave it unchanged, then restart."
        };
        assert_eq!(result.err().unwrap().to_string(), reason);
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(root).as_deref(),
            Some(reason)
        );
        assert_eq!(
            fs::read(root.join(MARKER)).unwrap(),
            if add_root { foreign } else { matching }
        );
        assert_eq!(root.join("Local").is_dir(), add_root);
        assert!(!root.join("AppCapsules").try_exists().unwrap());
        assert!(!root.join("ElastOS").try_exists().unwrap());
    }
}

#[test]
fn managed_published_marker_cannot_recreate_a_removed_folder() {
    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let (startup, _home) = request_startup(root, &did);
    let prepared = startup.prepare("fixture").unwrap();
    let local = root.join("Local");
    if local.try_exists().unwrap() {
        fs::remove_dir(&local).unwrap();
    }
    let err = prepared.serve_identity().err().unwrap();
    assert_eq!(
        err.to_string(),
        "Local is unavailable. Restore the folder and restart."
    );
    assert!(!local.try_exists().unwrap());
}

#[test]
fn matching_marker_cannot_repair_missing_roots_or_bypass_auth() {
    use crate::localhost_file_migration as migration;

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    migration::prepare_localhost_files(root).unwrap();
    let marker = root.join(MARKER);
    let original = fs::read(&marker).unwrap();
    let (startup, _home) = request_startup(root, &did);
    assert!(startup.prepare("fixture").is_err());
    assert_unmade(root);

    for name in ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let (next, _home) = request_startup(root, &did);
    let prepared = next.prepare("fixture").unwrap();
    // The prototype spend audit can open its lock during prepare. Remove only
    // that lock so any other Auth write fails before the second root check.
    let auth_dir = root.join("ElastOS/System/Auth");
    if cfg!(feature = "prototype-agents") && auth_dir.try_exists().unwrap() {
        fs::remove_file(auth_dir.join("audit-chain-required.json.lock")).unwrap();
        fs::remove_dir(&auth_dir).unwrap();
    }
    fs::remove_dir(root.join("Local")).unwrap();
    assert!(!auth_dir.try_exists().unwrap());
    assert!(prepared.serve_identity().is_err());
    assert!(!root.join("Local").try_exists().unwrap());
    assert!(!root.join("ElastOS/System/Auth").try_exists().unwrap());

    fs::create_dir(root.join("Local")).unwrap();
    let auth = elastos_server::auth::auth_state_path(root).unwrap();
    fs::create_dir_all(auth.parent().unwrap()).unwrap();
    fs::write(&auth, b"incomplete").unwrap();
    let (next, _home) = request_startup(root, &did);
    let prepared = next.prepare("fixture").unwrap();
    assert!(prepared.serve_identity().is_err());
    assert_eq!(fs::read(&auth).unwrap(), b"incomplete");
    fs::remove_file(auth).unwrap();
    let (next, _home) = request_startup(root, &did);
    let (_host, roots) = next.prepare("fixture").unwrap().serve_identity().unwrap();
    assert!(matches!(
        roots,
        LocalRoots::Ready(migration::MarkerPlan::Keep)
    ));
    assert_eq!(elastos_server::local_apps::local_apps_refusal(root), None);
    assert_eq!(fs::read(marker).unwrap(), original);
    for public in ["Public", "MyWebSite"] {
        assert!(!root.join(public).try_exists().unwrap());
    }
}

#[test]
fn an_existing_root_preserves_a_foreign_or_malformed_marker() {
    use crate::localhost_file_migration::localhost_marker_record;
    for record in [localhost_marker_record(&[9; 32]), b"invalid".to_vec()] {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        fs::create_dir(root.join("Local")).unwrap();
        fs::write(root.join(MARKER), &record).unwrap();
        let (startup, _home) = request_startup(root, &did);
        assert!(startup.prepare("fixture").is_err());
        assert_eq!(fs::read(root.join(MARKER)).unwrap(), record);
        assert!(!root.join("ElastOS").try_exists().unwrap());
        assert!(elastos_server::local_apps::local_apps_refusal(root)
            .unwrap()
            .contains(MARKER));
    }
}

#[test]
fn pending_local_write_keeps_library_reads_available_without_publishing() {
    use crate::localhost_file_migration::MarkerPlan;
    use elastos_server::library::handle_object_provider_raw_request;
    use serde_json::json;

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let _lease = rollback(root);
    let (startup, _home) = request_startup(root, &did);
    let (_host, roots) = startup
        .prepare("fixture")
        .unwrap()
        .serve_identity()
        .unwrap();
    assert!(matches!(roots, LocalRoots::Ready(MarkerPlan::Write)));
    let device = handle_object_provider_raw_request(
        root,
        &json!({"op": "roots", "principal_id": format!("device:{did}")}),
    );
    assert_eq!(device["status"], "ok", "{device}");
    assert!(device["data"]["roots"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty()));
    let unknown = handle_object_provider_raw_request(
        root,
        &json!({"op": "list", "principal_id": "person:local:missing"}),
    );
    assert!(
        unknown.to_string().contains("has no stored record"),
        "{unknown}"
    );
    assert!(!root.join(MARKER).try_exists().unwrap());
}

use super::provider::ProviderRegistry;
use std::sync::Arc;

type Selection = (Arc<ProviderRegistry>, Option<String>);
const CHECK_PROBE: &str = "server_infra::managed_tests::home_check_probe";
const FIXTURE_PROVIDER: &[u8] = b"#!/bin/sh\nexit 1\n";

pub(super) fn provider_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("sha256:{:x}", sha2::Sha256::digest(bytes))
}

fn readable_install(root: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let binary = root.join("bin/localhost-provider");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, FIXTURE_PROVIDER).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = serde_json::json!({
        "external": {"localhost-provider": {
            "version": "test", "install_path": "bin/localhost-provider",
            "provider_runtime": {
                "role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider", "provides": "localhost://*"
            },
            "platforms": {elastos_server::setup::detect_platform(): {
                "checksum": provider_digest(FIXTURE_PROVIDER),
                "source": binary, "strategy": "local-copy"
            }}
        }},
        "capsules": {}, "profiles": {"home": {"components": ["localhost-provider"]}}
    });
    fs::write(root.join("components.json"), manifest.to_string()).unwrap();
    did
}

async fn assert_checking(root: &Path, registry: &ProviderRegistry) {
    use elastos_server::local_apps::{local_apps_refusal, marked_local_apps_refusal};
    let checking = crate::localhost_file_migration::LOCALHOST_FILES_CHECKING;
    assert_eq!(local_apps_refusal(root).as_deref(), Some(checking));
    let claim = registry.get("localhost").await.unwrap();
    let err = claim
        .send_raw(&serde_json::json!({"op": "roots"}))
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains(&marked_local_apps_refusal(checking)),
        "{err}"
    );
}

use elastos_server::managed::LocalhostProfile;

const RESTORE_CHECK: &str = "ELASTOS_TEST_RESTORE_HOME_CHECK";

pub(super) fn profile(full: bool) -> LocalhostProfile {
    if full {
        LocalhostProfile::CheckedHelper
    } else {
        LocalhostProfile::NoHelper
    }
}

async fn initial_check(stream: UnixStream, full: bool) -> (AdmittedIdentity, Selection) {
    let (identity, registry, cid) = Endpoint {
        peer: RUNTIME,
        stream,
    }
    .request_check(HOME, profile(full), &super::default_data_dir())
    .await
    .unwrap();
    (identity, (registry, cid))
}

cli_only! {
use super::provider::CheckedExecutable;

thread_local! {
    static ARGUMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static STOP_AFTER_COPY: std::cell::Cell<Option<tokio::sync::oneshot::Sender<Selection>>> =
        const { std::cell::Cell::new(None) };
}

pub(super) fn observe_check_argument(_: &[u8; 32]) {
    ARGUMENTS.set(ARGUMENTS.get() + 1);
}

pub(super) async fn observe_check_copy(
    _: &zeroize::Zeroizing<[u8; 32]>,
    registry: &Arc<ProviderRegistry>,
    helper: Option<&CheckedExecutable>,
) {
    COPIES.set(COPIES.get() + 1);
    if let Some(tx) = STOP_AFTER_COPY.take() {
        let cid = helper.map(|binary| provider_digest(&fs::read(binary.path()).unwrap()));
        assert!(tx.send((registry.clone(), cid)).is_ok());
        // Stop at the real copy, before the task can run a tick or spawn a helper.
        std::future::pending::<()>().await;
    }
}

// Drive both inline calls on 6414c6ec4 (server_infra.rs:1732 and :1771).
async fn legacy_check(full: bool) -> Selection {
    let (tx, rx) = tokio::sync::oneshot::channel();
    STOP_AFTER_COPY.set(Some(tx));
    let setup = async {
        if Path::new("standalone").exists() {
            super::setup_gateway_infrastructure().await
        } else {
            super::setup_server_infrastructure_impl(
                full,
                elastos_server::ipfs::IpfsHostRole::User,
                None,
            )
            .await
        }
    };
    tokio::select! {
        result = setup => panic!("startup missed lc_check: {:?}", result.err()),
        observed = rx => observed.unwrap(),
    }
}

// Replace just the Home claim installation. The managed request, Runtime
// checks, reply and observations still run for both profiles.
pub(super) async fn restore_check() -> Option<Arc<ProviderRegistry>> {
    std::env::var_os("ELASTOS_TEST_MANAGED_HOME")?;
    let full = Path::new("full").exists();
    let mode = if full { "full" } else { "browser" };
    if std::env::var(RESTORE_CHECK).as_deref() == Ok(mode) {
        return Some(legacy_check(full).await.0);
    }
    None
}

fn serve_check(startup: ManagedStartup, full: bool, root: &Path, did: &str) {
    use elastos_server::host_lock::active_host_process;
    let check = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(startup.start_check("fixture", profile(full)))
        .unwrap();
    let host = active_host_process(root).unwrap().unwrap();
    assert_eq!(host.pid, std::process::id());
    assert_eq!(host.role, if full { "serve" } else { "gateway" });
    assert_eq!(check.owner_did(), did);
    assert!(matches!(check.roots, LocalRoots::Ready(_)));
    assert_eq!(
        check.helper.as_ref().map(|binary| binary.path().to_owned()),
        full.then(|| root.join("bin/localhost-provider"))
    );
    drop(check.host);
    assert!(active_host_process(root).unwrap().is_none());
}

#[tokio::test]
async fn home_check_probe() {
    use std::os::fd::AsFd;
    if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
        return;
    }
    let root = super::default_data_dir();
    assert!(root.starts_with(std::env::var_os("HOME").unwrap()));
    let did = readable_install(&root);
    let full = Path::new("full").exists();
    let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    let (identity, (registry, cid)) =
        if Path::new("control").exists() || Path::new("standalone").exists() {
            (receive(stream).unwrap(), legacy_check(full).await)
        } else {
            initial_check(stream, full).await
        };
    assert_checking(&root, &registry).await;
    assert_ne!(identity.did(), did);
    assert_eq!(cid, full.then(|| provider_digest(FIXTURE_PROVIDER)));
    assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
    let report = (
        std::process::id(),
        ARGUMENTS.get(),
        COPIES.get(),
        identity.did(),
    );
    fs::write("counts", serde_json::to_vec(&report).unwrap()).unwrap();
}

fn checking_case(control: Option<&str>, full: bool) -> (usize, usize) {
    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let did = readable_install(root);
    if full {
        fs::File::create_new(home.path().join("full")).unwrap();
    }
    if let Some(name) = control {
        fs::File::create_new(home.path().join(name)).unwrap();
    }
    let (stream, peer) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    peer.set_read_timeout(Some(LIMIT)).unwrap();
    let startup = admit(root, &did, stream).unwrap();
    let child = spawn_home(home.path(), peer, CHECK_PROBE);
    let pid = child.id();
    assert_ne!(pid, std::process::id());
    if control.is_some() {
        startup.serve_identity().unwrap();
    } else {
        serve_check(startup, full, root, &did);
    }
    wait_child(child);
    let (observer, args, copies, admitted): (u32, usize, usize, String) =
        serde_json::from_slice(&fs::read(home.path().join("counts")).unwrap()).unwrap();
    assert_eq!(observer, pid);
    assert_eq!(admitted, did);
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
    (args, copies)
}

#[test]
fn standalone_checks_without_a_helper_on_its_own_root() {
    assert_eq!(checking_case(Some("standalone"), false), (1, 1));
}

#[test]
fn checking_keeps_key_in_runtime() {
    let profiles = [false, true];
    assert_eq!(
        profiles.map(|full| checking_case(Some("control"), full)),
        [(1, 1); 2]
    );
    assert_eq!(
        profiles.map(|full| checking_case(None, full)),
        [(0, 0); 2],
        "Home key (arguments, copies) for [browser, full server]"
    );
}
}

// Hold the reply open. Home must already refuse local requests while
// Runtime is still deciding which executable, if any, it can admit.
#[tokio::test]
async fn checking_precedes_the_runtime_reply_and_survives_channel_loss() {
    use elastos_server::{local_apps, managed::CheckLocalhost};
    let home = tempfile::tempdir().unwrap();
    let root = home.path().to_owned();
    let (mut runtime, stream) = UnixStream::pair().unwrap();
    runtime.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    let peer = std::thread::spawn(move || {
        let request: CheckLocalhost = serde_json::from_reader(&mut runtime).unwrap();
        assert_eq!(request.home, HOME);
        assert_eq!(request.profile, LocalhostProfile::NoHelper);
        assert_eq!(
            local_apps::local_apps_refusal(&root).as_deref(),
            Some(crate::localhost_file_migration::LOCALHOST_FILES_CHECKING)
        );
    });
    let endpoint = Endpoint {
        peer: RUNTIME,
        stream,
    };
    assert!(endpoint
        .request_check(HOME, profile(false), home.path())
        .await
        .is_err());
    peer.join().unwrap();
    assert!(!home.path().join("identity").exists());
    local_apps::set_local_apps_refusal(home.path(), None);
}

#[tokio::test]
async fn checking_binds_the_profile_and_validates_only_the_selected_helper() {
    use elastos_server::managed::CheckLocalhost;
    use std::io::Write;
    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let did = readable_install(root);
    fs::write(root.join("bin/localhost-provider"), b"changed").unwrap();
    let request = |home, full| {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, stream).unwrap();
        let message = CheckLocalhost {
            home,
            profile: profile(full),
        };
        peer.write_all(&serde_json::to_vec(&message).unwrap())
            .unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        (startup, peer)
    };
    for (home, full) in [(RUNTIME, false), (HOME, true)] {
        let (startup, _peer) = request(home, full);
        assert!(startup
            .start_check("fixture", profile(false))
            .await
            .is_err());
        assert_unmade(root);
    }
    let (startup, _peer) = request(HOME, true);
    let error = startup
        .start_check("fixture", profile(true))
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("checksum verification"),
        "{error}"
    );
    assert!(elastos_server::host_lock::active_host_process(root)
        .unwrap()
        .is_none());
    let (startup, _peer) = request(HOME, false);
    let check = startup
        .start_check("fixture", profile(false))
        .await
        .unwrap();
    // Without its file helper Home gets no Library helper either.
    assert!(check.helper.is_none() && !check.library);
    drop(check);

    let binary = root.join("bin/localhost-provider");
    fs::remove_file(&binary).unwrap();
    let (startup, _peer) = request(HOME, true);
    let error = startup
        .start_check("fixture", profile(true))
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        concat!(
            "Home does not start without localhost-provider. ",
            "Run `elastos setup --with localhost-provider`."
        )
    );
    assert!(elastos_server::host_lock::active_host_process(root)
        .unwrap()
        .is_none());

    fs::write(&binary, FIXTURE_PROVIDER).unwrap();
    let (startup, peer) = request(HOME, true);
    let check = startup.start_check("fixture", profile(true)).await.unwrap();
    assert!(check.library);
    assert_eq!(check.helper.unwrap().path(), binary);
    let reply: elastos_server::managed::LocalhostChecking = serde_json::from_reader(peer).unwrap();
    assert_eq!(reply.helper_cid, Some(provider_digest(FIXTURE_PROVIDER)));
    if let Some(dir) = std::env::var_os("ELASTOS_TEST_LOCALHOST_OVERRIDE_PROBE") {
        fs::File::create_new(Path::new(&dir).join("passed")).unwrap();
    }
}

#[tokio::test]
async fn checking_uses_installed_helper_despite_bin_override() {
    // Keep the empty override private to one process. The named test runs
    // both profiles against a damaged helper and then the restored helper.
    let empty = tempfile::tempdir().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    let probe = "server_infra::managed_tests::checking_binds_the_profile_and_validates_only_the_selected_helper";
    command
        .args(["--exact", probe])
        .env("ELASTOS_TEST_LOCALHOST_OVERRIDE_PROBE", empty.path())
        .env("ELASTOS_CAPSULE_BIN_DIR", empty.path());
    run_override_probe(command).await.unwrap();
    assert!(empty.path().join("passed").is_file(), "{probe} did not run");
}

async fn run_override_probe(mut command: Command) -> Result<(), &'static str> {
    use nix::sys::signal::{killpg, Signal};
    use nix::unistd::Pid;
    use std::os::unix::process::CommandExt;
    command.process_group(0);
    let mut child = tokio::process::Command::from(command)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    match tokio::time::timeout(LIMIT, child.wait()).await {
        Ok(status) => {
            assert!(status.unwrap().success());
            Ok(())
        }
        Err(_) => {
            // The child's group is private and its PID is held until wait.
            let group = Pid::from_raw(child.id().unwrap().try_into().unwrap());
            killpg(group, Signal::SIGKILL).unwrap();
            child.wait().await.unwrap();
            Err("localhost override probe exceeded 10 seconds")
        }
    }
}

#[tokio::test(start_paused = true)]
async fn override_probe_stops_after_ten_seconds() {
    // Keep the identity request open. Advance the test clock past the limit
    // without waiting for a real startup or leaving a child behind.
    let (_runtime, home) = UnixStream::pair().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", PROBE])
        .env("ELASTOS_TEST_MANAGED_HOME", "1")
        .stdin(Stdio::from(OwnedFd::from(home)));
    let probe = tokio::spawn(run_override_probe(command));
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(11)).await;
    assert_eq!(
        probe.await.unwrap(),
        Err("localhost override probe exceeded 10 seconds")
    );
}

pub(super) async fn observe_tick(root: &Path, registry: &ProviderRegistry, pending: bool) -> bool {
    use crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE as PENDING;
    use elastos_server::local_apps::{local_apps_refusal, marked_local_apps_refusal};
    let claim = registry.get("localhost").await;
    let Some(sentence) = local_apps_refusal(root) else {
        assert!(!pending && claim.is_none());
        return false;
    };
    assert_eq!(sentence == PENDING, pending, "{sentence}");
    assert_ne!(
        sentence,
        crate::localhost_file_migration::LOCALHOST_FILES_CHECKING
    );
    let error = claim
        .unwrap()
        .send_raw(&serde_json::json!({"op": "roots"}))
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains(&marked_local_apps_refusal(&sentence)));
    true
}

cli_only! {
const TICK_PROBE: &str = "server_infra::managed_tests::home_tick_probe";
const OLD_MARKER: &[u8] = b"elastos-localhost-file-v1\n";
// Run the real first check and retry in refuse_localhost (15254ef42,
// server_infra.rs:944–986). The waiting signal follows the pending claim.
async fn legacy_ticks(root: &Path) -> bool {
    let registry = Arc::new(ProviderRegistry::new());
    let key = elastos_identity::load_existing_device_key(root).unwrap();
    super::lc_check(&registry, root, &key, None).await;
    drop(key);
    let mut check = super::LOCALHOST_CHECK_TASK.with(|slot| slot.borrow_mut().take().unwrap());
    assert_eq!(check.waiting.recv().await, Some(()));
    observe_tick(root, &registry, true).await;
    fs::write("pending", std::process::id().to_string()).unwrap();
    check.task.await.unwrap();
    observe_tick(root, &registry, false).await
}

#[tokio::test]
async fn home_tick_probe() {
    use std::os::fd::AsFd;
    if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
        return;
    }
    let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    let (_, (registry, cid)) = initial_check(stream, false).await;
    assert!(cid.is_none());
    assert_checking(&super::default_data_dir(), &registry).await;
    let refused = tokio::time::timeout(LIMIT, async {
        if Path::new("legacy").exists() {
            return legacy_ticks(&fs::canonicalize("legacy").unwrap()).await;
        }
        let root = super::default_data_dir();
        use std::os::fd::FromRawFd;
        let fd = std::env::var("TICK_FD").unwrap().parse().unwrap();
        // The parent passes ownership of this one descriptor across exec.
        let stream = unsafe { UnixStream::from_raw_fd(fd) };
        let channel = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let watch = async {
            elastos_server::local_apps::await_local_apps_decision(&root).await;
            observe_tick(&root, &registry, true).await;
            fs::write("pending", std::process::id().to_string()).unwrap();
        };
        let (result, ()) = tokio::join!(channel.follow_check(HOME, &root, &registry), watch);
        result.unwrap();
        assert!(!root.join("identity").exists());
        observe_tick(&root, &registry, false).await
    })
    .await
    .unwrap();
    fs::write("terminal", serde_json::to_vec(&refused).unwrap()).unwrap();
}

async fn pending_case(legacy: bool, remove: bool) {
    let runtime = tempfile::tempdir().unwrap();
    pending_case_at(runtime.path(), legacy, remove, || {}).await;
}

async fn pending_case_at(root: &Path, legacy: bool, remove: bool, while_pending: impl FnOnce()) {
    let home = tempfile::tempdir().unwrap();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let marker = root.join(MARKER);
    let key = root.join("identity/device.key");
    let credentials = root.join("identity/credentials.json");
    fs::write(&marker, OLD_MARKER).unwrap();
    let lease = rollback(root);
    let (stream, peer) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    peer.set_read_timeout(Some(LIMIT)).unwrap();
    let startup = admit(root, &did, stream).unwrap();
    if legacy {
        std::os::unix::fs::symlink(root, home.path().join("legacy")).unwrap();
    }
    let (child, stream) = tick_child(home_command(home.path(), peer, TICK_PROBE));
    let pid = child.id();
    let check = startup
        .start_check("fixture", profile(false))
        .await
        .unwrap();
    let ticks = if legacy {
        drop(check);
        None
    } else {
        Some(tokio::spawn(
            check.run_ticks(Endpoint { peer: HOME, stream }),
        ))
    };
    let pending = home.path().join("pending");
    let deadline = Instant::now() + LIMIT;
    while fs::read_to_string(&pending).ok() != Some(pid.to_string()) {
        assert!(Instant::now() < deadline, "missing pending observation");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fs::read(&marker).unwrap(), OLD_MARKER);
    while_pending();
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
    assert!(!credentials.try_exists().unwrap());
    if remove {
        fs::remove_file(&key).unwrap();
    }
    drop(lease);
    let result = if let Some(ticks) = ticks {
        Some(tokio::time::timeout(LIMIT, ticks).await.unwrap().unwrap())
    } else {
        None
    };
    wait_child(child);
    let refused: bool =
        serde_json::from_slice(&fs::read(home.path().join("terminal")).unwrap()).unwrap();
    assert!(!credentials.try_exists().unwrap());
    if remove {
        assert!(
            !key.try_exists().unwrap(),
            "retry recreated identity/device.key"
        );
        assert_eq!(fs::read(marker).unwrap(), OLD_MARKER);
        assert!(refused, "Home must retain a terminal refusal");
    } else {
        assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
        let key = elastos_identity::load_existing_device_key(root).unwrap();
        use crate::localhost_file_migration::{localhost_file_key, localhost_marker_record};
        assert_eq!(
            fs::read(marker).unwrap(),
            localhost_marker_record(&localhost_file_key(&key).unwrap())
        );
        assert!(!refused);
    }
    if let Some(result) = result {
        let (host, result) = result.unwrap();
        assert_host_exclusive(root);
        assert_eq!(result.is_err(), remove);
        drop(result);
        drop(host);
        assert!(elastos_server::host_lock::active_host_process(root)
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn pending_tick_cannot_rekey() {
    pending_case(true, false).await;
    pending_case(false, true).await;
}

#[tokio::test]
async fn pending_tick_with_readable_identity_withdraws_the_refusal() {
    pending_case(false, false).await;
}

#[tokio::test]
async fn pending_tick_migrates_a_sealed_user_file_after_rollback() {
    use crate::localhost_file_migration::localhost_file_key;

    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let key = elastos_identity::load_or_create_device_key(root).unwrap();
    let path = root.join("Users/message");
    fs::create_dir(root.join("Users")).unwrap();
    let sealed = localhost_provider::encrypt_bytes(&key, b"kept through update").unwrap();
    fs::write(&path, &sealed).unwrap();
    pending_case_at(root, false, false, || {
        assert_eq!(fs::read(&path).unwrap(), sealed);
    })
    .await;
    let migrated = fs::read(path).unwrap();
    let file_key = localhost_file_key(&key).unwrap();
    assert_eq!(
        localhost_provider::decrypt_bytes(&file_key, &migrated).unwrap(),
        b"kept through update"
    );
    assert!(localhost_provider::decrypt_bytes(&key, &migrated).is_err());
}
}

#[tokio::test]
async fn tick_requires_the_completed_marker_without_repairing_roots() {
    use crate::localhost_file_migration::MarkerPlan;

    for existing in [false, true] {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        if existing {
            let (startup, _peer) = request_startup(root, &did);
            drop(startup.prepare("fixture").unwrap());
        }
        let home = tempfile::tempdir().unwrap();
        let (stream, peer) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, stream).unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let (check, reply) = tokio::join!(
            startup.start_check("fixture", profile(false)),
            client.request_check(HOME, profile(false), home.path())
        );
        reply.unwrap();
        let check = check.unwrap();
        assert!(matches!(
            (existing, &check.roots),
            (false, LocalRoots::Ready(MarkerPlan::Write))
                | (true, LocalRoots::Ready(MarkerPlan::Keep))
        ));
        let marker = root.join(MARKER);
        let local = root.join("Local");
        let auth = root.join("ElastOS/System/Auth");
        if auth.try_exists().unwrap() {
            fs::rename(&auth, root.join("saved-auth")).unwrap();
        }
        fs::remove_file(&marker).unwrap();
        fs::remove_dir(&local).unwrap();
        let (stream, _events) = UnixStream::pair().unwrap();
        let (_host, result) =
            tokio::time::timeout(LIMIT, check.run_ticks(Endpoint { peer: HOME, stream }))
                .await
                .unwrap()
                .unwrap();
        assert_host_exclusive(root);
        assert!(
            !marker.try_exists().unwrap(),
            "tick replaced a completed marker"
        );
        assert!(!local.try_exists().unwrap());
        assert!(!auth.try_exists().unwrap());
        assert!(result
            .err()
            .unwrap()
            .to_string()
            .contains("changed during startup"));
    }
}

#[tokio::test]
async fn pending_root_failure_leaves_the_next_start_free_to_finish() {
    check_pending_root_failure(false).await;
}

#[tokio::test]
async fn closed_home_socket_preserves_the_root_failure() {
    check_pending_root_failure(true).await;
}

fn assert_host_exclusive(root: &Path) {
    use elastos_server::host_lock::active_host_process;

    let owner = active_host_process(root)
        .unwrap()
        .expect("Home lost its host lock");
    assert_eq!(owner.pid, std::process::id());
    assert_eq!(owner.addr, "fixture");
    let second = fs::File::open(root.join("host-process.lock")).unwrap();
    assert!(matches!(
        second.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
}

async fn check_pending_root_failure(close_home: bool) {
    use crate::localhost_file_migration as migration;

    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let marker = root.join(MARKER);
    let foreign = migration::localhost_marker_record(&[7; 32]);
    fs::write(&marker, &foreign).unwrap();
    let lease = rollback(root);

    let start = || async {
        let (stream, peer) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, stream).unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let (check, reply) = tokio::join!(
            startup.start_check("fixture", profile(false)),
            client.request_check(HOME, profile(false), home.path())
        );
        reply.unwrap();
        check.unwrap()
    };
    let check = start().await;
    assert!(matches!(check.roots, LocalRoots::Deferred));
    assert_eq!(fs::read(&marker).unwrap(), foreign);
    // Public comes after Local and before Users in ensure_file_backed_roots.
    fs::write(root.join("Public"), b"kept").unwrap();
    // A concurrent child can retain the descriptor until exec. Like FileLock,
    // unlock explicitly so the first tick reaches Public instead of sending Pending.
    let _inherited = lease.try_clone().unwrap();
    lease.unlock().unwrap();
    drop(lease);
    let (stream, peer) = UnixStream::pair().unwrap();
    if close_home {
        drop(peer);
    }
    let result = tokio::time::timeout(LIMIT, check.run_ticks(Endpoint { peer: HOME, stream }))
        .await
        .unwrap();
    let err = if close_home {
        result.err().unwrap()
    } else {
        let (_host, outcome) = result.unwrap();
        assert_host_exclusive(root);
        outcome.err().unwrap()
    };
    assert!(elastos_server::host_lock::active_host_process(root)
        .unwrap()
        .is_none());
    assert!(
        err.to_string().contains("cannot prepare local app folders"),
        "{err}"
    );
    assert!(root.join("Local").is_dir());
    assert!(!root.join("Users").try_exists().unwrap());
    assert!(!marker.try_exists().unwrap());
    assert_eq!(fs::read(root.join("Public")).unwrap(), b"kept");

    fs::remove_file(root.join("Public")).unwrap();
    let check = start().await;
    assert!(matches!(check.roots, LocalRoots::Ready(_)));
    let (stream, _peer) = UnixStream::pair().unwrap();
    let (_host, outcome) =
        tokio::time::timeout(LIMIT, check.run_ticks(Endpoint { peer: HOME, stream }))
            .await
            .unwrap()
            .unwrap();
    assert!(outcome.unwrap().is_none());
    assert_host_exclusive(root);
    let key = elastos_identity::load_existing_device_key(root).unwrap();
    assert_eq!(
        fs::read(&marker).unwrap(),
        migration::localhost_marker_record(&migration::localhost_file_key(&key).unwrap())
    );
    assert!(root.join("Users").is_dir());
}

#[tokio::test]
async fn pending_rechecks_after_another_wait_and_stops_on_channel_loss() {
    use crate::localhost_file_migration::LOCALHOST_FILES_PENDING_UPDATE;
    use elastos_server::local_apps::await_local_apps_decision;
    for fault in ["identity", "channel", "roots"] {
        let runtime = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let lease = rollback(root);
        let (stream, peer) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, stream).unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let (check, response) = tokio::join!(
            startup.start_check("fixture", profile(false)),
            client.request_check(HOME, profile(false), home.path())
        );
        let (_, registry, _) = response.unwrap();
        let (stream, peer) = UnixStream::pair().unwrap();
        let ticks = tokio::spawn(check.unwrap().run_ticks(Endpoint { peer: HOME, stream }));
        let channel = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let path = home.path().to_owned();
        let claims = registry.clone();
        let follow = tokio::spawn(async move { channel.follow_check(HOME, &path, &claims).await });
        assert_eq!(
            tokio::time::timeout(LIMIT, await_local_apps_decision(home.path()))
                .await
                .unwrap()
                .as_deref(),
            Some(LOCALHOST_FILES_PENDING_UPDATE)
        );
        match fault {
            "identity" => {
                // Keep rollback through one reload. Home rejects duplicate notifications.
                tokio::time::sleep(super::LOCALHOST_UPDATE_TICK + Duration::from_millis(200)).await;
                assert!(!follow.is_finished());
                fs::write(root.join("identity/device.key"), [17; 32]).unwrap();
            }
            "channel" => {
                follow.abort();
                assert!(follow.await.unwrap_err().is_cancelled());
                let result = tokio::time::timeout(LIMIT, ticks).await.unwrap().unwrap();
                assert!(result.err().unwrap().to_string().contains("channel closed"));
                assert!(!root.join(MARKER).exists());
                assert!(elastos_server::host_lock::active_host_process(root)
                    .unwrap()
                    .is_none());
                continue;
            }
            _ => {
                fs::remove_dir(root.join("Public")).unwrap();
                fs::write(root.join("Public"), b"kept").unwrap();
            }
        }
        drop(lease);
        let (host, result) = tokio::time::timeout(LIMIT, ticks)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let err = result.err().unwrap().to_string();
        if fault == "identity" {
            assert_eq!(err, "installed identity changed");
            assert!(!root.join(MARKER).exists());
        } else {
            assert!(err.contains("cannot prepare local app folders"), "{err}");
            assert_eq!(fs::read(root.join("Public")).unwrap(), b"kept");
        }
        tokio::time::timeout(LIMIT, follow)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(observe_tick(home.path(), &registry, false).await);
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(home.path()).as_deref(),
            Some("Runtime could not verify local app files. Restore the installed identity and folders, then restart Home.")
        );
        assert_host_exclusive(root);
        drop(host);
        assert!(elastos_server::host_lock::active_host_process(root)
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn checked_helper_keeps_the_derived_configuration_in_runtime() {
    use crate::localhost_file_migration::localhost_file_key;
    use zeroize::Zeroize;

    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let did = readable_install(root);
    let (stream, peer) = UnixStream::pair().unwrap();
    let startup = admit(root, &did, stream).unwrap();
    let client = Endpoint {
        peer: RUNTIME,
        stream: peer,
    };
    let (check, response) = tokio::join!(
        startup.start_check("fixture", profile(true)),
        client.request_check(HOME, profile(true), home.path())
    );
    let (_, registry, cid) = response.unwrap();
    assert_eq!(cid, Some(provider_digest(FIXTURE_PROVIDER)));
    let (stream, mut peer) = UnixStream::pair().unwrap();
    let (_host, config) = tokio::time::timeout(
        LIMIT,
        check.unwrap().run_ticks(Endpoint { peer: HOME, stream }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_host_exclusive(root);
    let (mut config, _events) = config.unwrap().unwrap();
    let key = elastos_identity::load_existing_device_key(root).unwrap();
    assert!(config.encryption_key.as_str() == hex::encode(localhost_file_key(&key).unwrap()));
    config.encryption_key.zeroize();
    assert_eq!(config.extra["file_key"], true);
    assert_eq!(config.base_path, root.to_string_lossy());
    peer.set_nonblocking(true).unwrap();
    assert_eq!(
        std::io::Read::read(&mut peer, &mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_checking(home.path(), &registry).await;
    assert!(!home.path().join("identity").exists());
}

#[tokio::test]
async fn stale_or_lost_tick_channel_cannot_withdraw_the_claim() {
    use elastos_server::managed::LocalhostEvent;
    use std::io::Write;
    for stale in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let registry = Arc::new(ProviderRegistry::new());
        let provider = elastos_server::local_apps::RefusingLocalhostProvider::new(
            crate::localhost_file_migration::LOCALHOST_FILES_CHECKING.into(),
        );
        elastos_server::provider_claims::register_builtin(
            &registry,
            "localhost",
            Arc::new(provider),
        )
        .await
        .unwrap();
        let (stream, mut peer) = UnixStream::pair().unwrap();
        if stale {
            let old = Peer {
                generation: NonZeroU64::new(2).unwrap(),
                ..RUNTIME
            };
            let frame = serde_json::to_vec(&(old, LocalhostEvent::Withdraw)).unwrap();
            peer.write_all(&[frame.len().try_into().unwrap()]).unwrap();
            peer.write_all(&frame).unwrap();
        }
        drop(peer);
        let channel = Endpoint {
            peer: RUNTIME,
            stream,
        };
        assert!(channel.follow_check(HOME, root, &registry).await.is_err());
        assert!(observe_tick(root, &registry, false).await);
    }
}

const CLEAN_STOP: &str = "The local file service stopped normally.";
const VERIFY_FAILED: &str = "Runtime could not verify local app files. Restore the installed identity and folders, then restart Home.";

const START_PROBE: &str = "server_infra::managed_tests::home_start_probe";

// Like the full-server fence fixture, sign a native stdio helper. Record
// ownership during Init and read the original file after Init.
pub(super) fn start_install(root: &Path) -> String {
    let did = readable_install(root);
    let binary = root.join("bin/localhost-provider");
    let source = root.join("probe.rs");
    fs::write(
        &source,
        r#"
use std::{fs, io::{self, BufRead, Write}};
#[cfg(not(target_os = "linux"))]
fn record_spawn(mut log: fs::File) {
    extern "C" { fn getppid() -> i32; }
    writeln!(log, "{} {}", std::process::id(), unsafe { getppid() }).unwrap();
}
#[cfg(target_os = "linux")]
fn record_spawn(mut log: fs::File) {
    // Localhost has readlink but neither getpid nor getppid. Keep the helper
    // alive until the test appends the kernel's PPid to the same file.
    extern "C" { fn poll(fds: *mut std::ffi::c_void, count: usize, timeout: i32) -> i32; }
    let pid = fs::read_link("/proc/self").unwrap();
    let pid = pid.to_str().unwrap().parse::<u32>().unwrap();
    let line = format!("{pid}\n");
    log.write_all(line.as_bytes()).unwrap();
    for _ in 0..2000 {
        if log.metadata().unwrap().len() > line.len() as u64 {
            return;
        }
        unsafe { poll(std::ptr::null_mut(), 0, 5); }
    }
    panic!("missing parent observation");
}
fn main() {
    let mut lines = io::stdin().lock().lines().map(Result::unwrap);
    let init = lines.next().unwrap();
    assert!(init.contains("\"op\":\"init\"") && init.contains("\"file_key\":true"));
    let key = init.split("\"encryption_key\":\"").nth(1).unwrap().split('"').next().unwrap();
    assert_eq!(key.len(), 64);
    let root = init.split("\"base_path\":\"").nth(1).unwrap().split('"').next().unwrap();
    let public = std::path::Path::new(root).join("Public");
    let log = fs::OpenOptions::new().create(true).append(true).open(public.join("spawn")).unwrap();
    record_spawn(log);
    println!("{{\"status\":\"ok\"}}");
    for line in lines {
        if line.contains("\"op\":\"shutdown\"") {
            println!("{{\"status\":\"ok\"}}");
            break;
        }
        // No check of its own: it opens what the name leads to, like a link
        // that appears after a check. Only the fence can stop it.
        let path = line.split("\"path\":\"").nth(1).unwrap().split('"').next().unwrap();
        let path = std::path::Path::new(root).join(path.trim_start_matches("localhost://"));
        let result = if line.contains("\"op\":\"write\"") {
            fs::write(&path, b"changed").map(|()| Vec::new())
        } else if line.contains("\"op\":\"list\"") {
            fs::read_dir(&path).map(|entries| entries.count().to_string().into_bytes())
        } else {
            fs::read(&path)
        };
        match result {
            Ok(bytes) => println!("{{\"status\":\"ok\",\"data\":{{\"content\":{:?}}}}}", bytes),
            Err(_) => println!("{{\"status\":\"error\",\"code\":\"denied\",\"message\":\"Permission denied\"}}"),
        }
    }
}
"#,
    )
    .unwrap();
    assert!(Command::new("rustc")
        .arg(source)
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap()
        .success());
    sign_probe(root, &binary);
    fs::create_dir_all(root.join("Public")).unwrap();
    fs::write(root.join("Public/original"), b"original bytes").unwrap();
    did
}

pub(super) fn sign_probe(root: &Path, binary: &Path) {
    sign_probe_as(root, binary, provider_digest(&fs::read(binary).unwrap()));
}

/// A signed row can name the same bytes in capitals or with SHA-512.
pub(super) fn sign_probe_as(root: &Path, binary: &Path, checksum: String) {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    use elastos_server::crypto::{domain_separated_sign, encode_signing_key_did};
    use serde_json::json;
    use sha2::{Digest, Sha256};

    let manifest = root.join("components.json");
    let mut rows: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let name = binary.file_name().unwrap().to_str().unwrap();
    rows["external"][name]["platforms"][elastos_server::setup::detect_platform()]["checksum"] =
        checksum.into();
    let components = serde_json::to_vec(&rows).unwrap();
    fs::write(manifest, &components).unwrap();
    let runtime = root.join("runtime");
    let runtime_bytes = b"fixture runtime";
    fs::write(&runtime, runtime_bytes).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&rand::random());
    let sign = |payload: serde_json::Value, domain: &str| {
        let (signature, signer_did) =
            domain_separated_sign(&key, domain, &serde_json::to_vec(&payload).unwrap());
        serde_json::to_vec(
            &json!({ "payload": payload, "signature": signature, "signer_did": signer_did }),
        )
        .unwrap()
    };
    let cid = |bytes: &[u8]| {
        cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
        )
        .to_string()
    };
    let descriptor = |bytes: &[u8]| {
        json!({
            "cid": cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()
        })
    };
    let release = sign(
        json!({
            "schema": "elastos.release/v1", "version": "0.7.0", "channel": "stable",
            "capsule_records": [], "capsule_records_v2": [],
            "platforms": {(elastos_server::update::detect_release_platform()): {
                "binary": descriptor(runtime_bytes), "components": descriptor(&components)
            }}
        }),
        "elastos.release.v1",
    );
    let head = sign(
        json!({
            "schema": "elastos.release.head/v1", "version": "0.7.0", "channel": "stable",
            "latest_release_cid": cid(&release), "release_sha256": hex::encode(Sha256::digest(&release))
        }),
        "elastos.release.head.v1",
    );
    let head_path = publisher_release_head_path(root);
    fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    fs::write(head_path, &head).unwrap();
    fs::write(publisher_release_manifest_path(root), release).unwrap();
    fs::write(
        root.join("sources.json"),
        json!({
            "schema": "elastos.trusted-sources/v1", "default_source": "fixture", "sources": [{
                "name": "fixture", "publisher_dids": [encode_signing_key_did(&key)],
                "channel": "stable", "installed_version": "0.7.0",
                "install_path": runtime, "head_cid": cid(&head)
            }]
        })
        .to_string(),
    )
    .unwrap();
}

cli_only! {
// 89aad3d54: lc_check -> refuse_localhost::apply, server_infra.rs:917.
// Wait for the real admission, spawn and replacement, not just the initial claim.
async fn home_spawn(root: &Path) -> Arc<ProviderRegistry> {
    let helper =
        elastos_server::binaries::resolve_verified_native_provider_binary("localhost-provider")
            .unwrap()
            .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    let key = elastos_identity::load_existing_device_key(root).unwrap();
    super::lc_check(&registry, root, &key, Some(helper)).await;
    drop(key);
    let check = super::LOCALHOST_CHECK_TASK.with(|slot| slot.borrow_mut().take().unwrap());
    check.task.await.unwrap();
    assert_eq!(elastos_server::local_apps::local_apps_refusal(root), None);
    registry
}
}

// S06 has only the Home start. The control calls it explicitly. Applying
// this fixture alone to S06 selects it for the ownership assertion too.
// S07's inherent Endpoint methods take precedence for the managed case.
trait LegacyStart {
    async fn start_full(self, startup: ManagedStartup) -> anyhow::Result<FileLock>;
    async fn follow_full(self, root: &Path, registry: Arc<ProviderRegistry>);
}

impl LegacyStart for Endpoint {
    async fn start_full(self, startup: ManagedStartup) -> anyhow::Result<FileLock> {
        let check = startup.start_check("fixture", profile(true)).await?;
        let (host, input) = check.run_ticks(self).await?;
        let (mut config, mut events) = input.unwrap().unwrap();
        zeroize::Zeroize::zeroize(&mut config.encryption_key);
        tokio::io::AsyncWriteExt::write_u8(&mut events, 0).await?;
        Ok(host)
    }

    async fn follow_full(mut self, root: &Path, registry: Arc<ProviderRegistry>) {
        let mut signal = [1];
        std::io::Read::read_exact(&mut self.stream, &mut signal).unwrap();
        assert_eq!(signal, [0]);
        drop(registry);
        read_original(home_spawn(root).await.as_ref()).await;
    }
}

#[tokio::test]
async fn home_start_probe() {
    use std::os::fd::AsFd;
    if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
        return;
    }
    let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    let root = super::default_data_dir();
    fs::create_dir_all(&root).unwrap();
    let (_, (registry, cid)) = initial_check(stream, true).await;
    assert!(cid.is_some());
    assert_checking(&root, &registry).await;
    use std::os::fd::FromRawFd;
    let fd = std::env::var("TICK_FD").unwrap().parse().unwrap();
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    let channel = Endpoint {
        peer: RUNTIME,
        stream,
    };
    if std::env::var_os("HOME_SPAWN").is_some() {
        LegacyStart::follow_full(channel, &root, registry).await;
    } else {
        channel.follow_full(&root, registry).await;
    }
}

pub(super) async fn observe_full(
    root: &Path,
    registry: &ProviderRegistry,
    follow: impl std::future::Future<Output = anyhow::Result<()>>,
) {
    use elastos_server::{local_apps, provider_claims as claims};
    if Path::new("conflict").exists() {
        claims::unregister(
            registry,
            &claims::ClaimOwner::Builtin("localhost"),
            "localhost",
        )
        .await
        .unwrap();
        let other = Arc::new(local_apps::RefusingLocalhostProvider::new(
            "other owner".into(),
        ));
        claims::register_builtin(registry, "other", other)
            .await
            .unwrap();
        let held = registry.get("localhost").await.unwrap();
        let err = tokio::time::timeout(LIMIT, follow)
            .await
            .unwrap()
            .unwrap_err();
        assert!(err.to_string().contains("builtin:other"), "{err}");
        assert!(Arc::ptr_eq(
            &held,
            &registry.get("localhost").await.unwrap()
        ));
        assert_eq!(
            local_apps::local_apps_refusal(root).as_deref(),
            Some(VERIFY_FAILED)
        );
        return;
    }
    let pending = Path::new("wait").exists();
    let observe = async {
        if pending {
            fs::create_dir_all(root.join("identity")).unwrap();
            std::os::unix::fs::symlink("device.key", root.join("identity/device.key")).unwrap();
            assert!(fs::File::open(root.join("identity/device.key")).is_err());
            local_apps::await_local_apps_decision(root).await;
            observe_tick(root, registry, true).await;
            fs::write("pending", std::process::id().to_string()).unwrap();
        }
        while let Some(status) = local_apps::local_apps_refusal(root) {
            assert_ne!(
                status, VERIFY_FAILED,
                "localhost startup refused before Ready"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if pending {
            typed_localhost_calls(registry).await;
            assert!(!root.join("identity/identity.lock").exists());
        }
        if Path::new("disconnect").exists() {
            fs::write("read", std::process::id().to_string()).unwrap();
            return;
        }
        read_original(registry).await;
    };
    tokio::time::timeout(LIMIT, async {
        if Path::new("disconnect").exists() {
            tokio::select! {
                result = follow => panic!(
                    "localhost ended before disconnect: {result:?}, status: {:?}",
                    local_apps::local_apps_refusal(root)
                ),
                () = observe => (),
            }
        } else {
            let (result, ()) = tokio::join!(follow, observe);
            result.unwrap();
            assert!(registry.schemes().await.is_empty());
            assert_eq!(
                local_apps::local_apps_refusal(root).as_deref(),
                Some(CLEAN_STOP)
            );
        }
    })
    .await
    .unwrap();
}

pub(super) async fn typed_localhost_calls(registry: &ProviderRegistry) {
    use super::provider::{ResourceAction, ResourceRequest, ResourceResponse};
    use serde_json::json;
    let claim = registry.get("localhost").await.unwrap();
    assert_eq!(claim.schemes(), ["localhost"]);
    for incompatible in [
        json!({"op":"init","config":{}}),
        json!({"op":"read","path":"Public/original","root":"/"}),
        json!({"op":"read","path":"Public/private-fixture","new_field":true}),
    ] {
        let reply = claim.send_raw(&incompatible).await.unwrap();
        assert_eq!(reply["code"], "localhost_schema_mismatch");
        assert_eq!(reply["message"], "LocalhostCall schema mismatch.");
    }
    for denied in [
        json!({"op":"read","path":"chain://Public/original"}),
        json!({"op":"read","path":"Public/../identity/device.key"}),
        json!({"op":"read","path":"identity/device.key"}),
        // Runtime keeps its own state: sign-in records, wallets and settings.
        json!({"op":"read","path":"ElastOS/System/Auth/recovery-archive.key"}),
        json!({"op":"read","path":"localhost://ElastOS/System/Auth/auth-state.json"}),
        json!({"op":"list","path":"localhost://ElastOS"}),
        json!({"op":"write","path":"ElastOS/System/Auth/auth-state.json","content":[],"append":false}),
        json!({"op":"delete","path":"ElastOS/System/Auth/auth-state.json","recursive":false}),
        json!({"op":"list","path":"ElastOS/SystemServices/Wallet"}),
        json!({"op":"list","path":"AppCapsules"}),
    ] {
        assert_eq!(
            claim.send_raw(&denied).await.unwrap()["code"],
            "localhost_refused"
        );
    }
    let request = ResourceRequest {
        uri: "localhost://Public/original".into(),
        _scheme: "localhost".into(),
        path: "Public/original".into(),
        _capsule_id: "fixture".into(),
        action: ResourceAction::Read,
        content: None,
        recursive: false,
    };
    let ResourceResponse::Data(bytes) = claim.handle(request).await.unwrap() else {
        panic!("missing typed file response")
    };
    assert_eq!(bytes, b"original bytes");
}

async fn read_original(registry: &ProviderRegistry) {
    assert_eq!(registry.schemes().await, ["localhost"]);
    let claim = registry.get("localhost").await.unwrap();
    let answer = claim
        .send_raw(&serde_json::json!({"op":"read", "path":"localhost://Public/original"}))
        .await
        .unwrap();
    assert_eq!(
        answer["data"]["content"],
        serde_json::json!(b"original bytes")
    );
    claim.shutdown().await.unwrap();
    fs::write("read", std::process::id().to_string()).unwrap();
}

#[derive(Clone, Copy, PartialEq)]
enum StartCase {
    Control,
    Managed,
    Conflict,
    Pending,
    Disconnect,
}

#[cfg(target_os = "linux")]
pub(super) async fn record_parent(root: &Path) {
    use std::io::Write;

    let path = root.join("Public/spawn");
    let pid = loop {
        match fs::read_to_string(&path) {
            Ok(line) if line.ends_with('\n') => break line.trim().parse::<u32>().unwrap(),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("read helper PID: {err}"),
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let parent = kernel_parent(pid);
    let mut log = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(log, "{parent}").unwrap();
}

#[cfg(target_os = "linux")]
fn kernel_parent(pid: u32) -> u32 {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap()
}

async fn start_case(case: StartCase) {
    let control = case == StartCase::Control;
    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let base = runtime.path();
    let root = base.join(if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        "elastos"
    });
    let did = start_install(&root);
    let (stream, peer) = UnixStream::pair().unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    let startup = admit(&root, &did, stream).unwrap();
    let mut command = home_command(home.path(), peer, START_PROBE);
    if control || std::env::var_os("ELASTOS_TEST_RESTORE_HOME_SPAWN").is_some() {
        command.env("HOME_SPAWN", "1");
    }
    if case == StartCase::Conflict {
        fs::write(home.path().join("conflict"), []).unwrap();
    }
    if case == StartCase::Disconnect {
        fs::write(home.path().join("disconnect"), []).unwrap();
    }
    let lease = if case == StartCase::Pending {
        fs::write(home.path().join("wait"), []).unwrap();
        Some(rollback(&root))
    } else {
        command.env("HOME", base).env("XDG_DATA_HOME", base);
        None
    };
    let (child, stream) = tick_child(command);
    let home_pid = child.id();
    let channel = Endpoint { peer: HOME, stream };
    let release = async {
        if let Some(lease) = lease {
            while fs::read_to_string(home.path().join("pending")).ok() != Some(home_pid.to_string())
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(!root.join("Public/spawn").exists());
            drop(lease);
        }
        #[cfg(target_os = "linux")]
        record_parent(&root).await;
    };
    let start = async {
        if control {
            LegacyStart::start_full(channel, startup).await
        } else {
            channel.start_full(startup).await
        }
    };
    let (result, ()) = tokio::time::timeout(LIMIT, async { tokio::join!(start, release) })
        .await
        .unwrap();
    if let Err(error) = &result {
        eprintln!("Runtime localhost result: {error:#}");
    }
    wait_child(child);
    assert_eq!(
        result.is_err(),
        matches!(case, StartCase::Conflict | StartCase::Disconnect),
        "{:?}",
        result.as_ref().err()
    );
    if case != StartCase::Conflict {
        assert_eq!(
            fs::read_to_string(home.path().join("read")).unwrap(),
            home_pid.to_string()
        );
    }
    assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
    let log = fs::read_to_string(root.join("Public/spawn")).unwrap();
    let pids: Vec<_> = log
        .split_whitespace()
        .map(|p| p.parse::<u32>().unwrap())
        .collect();
    assert_eq!(pids.len(), 2, "expected exactly one helper");
    assert_eq!(
        unsafe { libc::kill(pids[0] as i32, 0) },
        -1,
        "unreaped helper"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    eprintln!(
        "localhost parent {} Home {home_pid} Runtime {}",
        pids[1],
        std::process::id()
    );
    assert_eq!(
        pids[1],
        if control {
            home_pid
        } else {
            std::process::id()
        },
        "localhost helper parent"
    );
    if !control {
        let stop = if result.is_ok() {
            CLEAN_STOP
        } else {
            VERIFY_FAILED
        };
        assert_eq!(
            elastos_server::local_apps::local_apps_refusal(&root).as_deref(),
            Some(stop)
        );
    }
}

#[tokio::test]
async fn localhost_start_owner() {
    start_case(StartCase::Control).await;
    start_case(StartCase::Managed).await;
    start_case(StartCase::Conflict).await;
}

#[tokio::test]
async fn localhost_proxy_reaps_the_helper_on_channel_loss() {
    start_case(StartCase::Disconnect).await;
}

#[tokio::test]
async fn localhost_pending_to_ready_without_home_key_or_restart() {
    start_case(StartCase::Pending).await;
}

fn tick_child(mut command: Command) -> (std::process::Child, UnixStream) {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let (stream, events) = UnixStream::pair().unwrap();
    let fd = events.as_raw_fd();
    command.env("TICK_FD", fd.to_string());
    // Only change the child's descriptor flags. fcntl is async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().unwrap();
    drop(command);
    drop(events);
    (child, stream)
}

const OBJECT_PROBE: &str = "server_infra::managed_tests::home_object_probe";

thread_local! {
    static OBJECT_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn observe_object_key(_: &[u8; 32]) {
    OBJECT_KEYS.set(OBJECT_KEYS.get() + 1);
}

// S07 server_infra.rs:1825, after the device key load at :1589.
// To falsify, restore this load and call inside object_config_for_did.
fn legacy_object_config(root: &Path) -> anyhow::Result<super::provider::BridgeProviderConfig> {
    let key = elastos_identity::load_or_create_device_key(root)?;
    super::object::object_provider_bridge_config(root, &key)
}

#[test]
fn home_object_probe() {
    let Some(identity) = home_identity() else {
        return;
    };
    let root = std::env::current_dir().unwrap();
    let denied = root.join("identity").is_symlink();
    let config = if root.join("control").exists() {
        legacy_object_config(&root)
    } else {
        super::object::object_config_for_did(&root, identity.did())
    };
    let extra = config.as_ref().ok().map(|c| c.extra.clone());
    if let Ok(config) = config {
        assert!(config.encryption_key.is_empty());
        if denied {
            assert_eq!(config.extra["runtime_did"], identity.did());
            read_device_object(config, identity.did());
        }
    }
    let report = (std::process::id(), OBJECT_KEYS.get(), extra);
    fs::write("object", serde_json::to_vec(&report).unwrap()).unwrap();
}

// Exercise the real helper's Init and read protocol in the key-denied Home.
fn read_device_object(config: super::provider::BridgeProviderConfig, did: &str) {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Write};
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/provider-fence-tests/debug/object-provider");
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("build object-provider with just prepare-providers");
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut ask = |request: Value| {
        writeln!(input, "{request}").unwrap();
        let reply: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
        assert_eq!(reply["status"], "ok", "{reply}");
        reply["data"].clone()
    };
    ask(serde_json::to_value(super::provider::bridge::ProviderRequest::Init { config }).unwrap());
    let id = format!("device:{did}");
    let list = ask(json!({"op":"list", "principal_id":id}));
    let uri = format!("{}/note.txt", list["uri"].as_str().unwrap());
    ask(json!({"op":"write", "principal_id":id, "uri":uri, "data":"aGVsbG8="}));
    let read = ask(json!({"op":"read", "principal_id":id, "uri":uri}));
    assert_eq!(read["data"], "aGVsbG8=");
    ask(json!({"op":"shutdown"}));
    wait_child(child);
}

#[test]
fn object_init_needs_only_did() {
    use serde_json::{json, Value};
    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let run = |control: bool, denied: bool| {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        if denied {
            std::os::unix::fs::symlink("absent", dir.join("identity")).unwrap();
            assert!(elastos_identity::load_existing_device_key(dir).is_err());
        } else {
            // A different readable Home identity exposes a key input even
            // when the old builder leaves the wire encryption field empty.
            let (_, local) = elastos_identity::load_or_create_did(dir).unwrap();
            assert_ne!(local, did);
            if control {
                fs::write(dir.join("control"), local).unwrap();
            }
        }
        let mut children = vec![];
        start(root, &did, dir, &mut children, OBJECT_PROBE).unwrap();
        let (pid, inputs, extra): (u32, usize, Value) =
            serde_json::from_slice(&fs::read(dir.join("object")).unwrap()).unwrap();
        assert_eq!(children, [pid]);
        assert_ne!(pid, std::process::id());
        if denied {
            assert!(dir.join("identity").is_symlink());
            assert!(elastos_identity::load_existing_device_key(dir).is_err());
        }
        if control {
            assert_eq!(
                extra["runtime_did"],
                fs::read_to_string(dir.join("control")).unwrap()
            );
        }
        (inputs, extra)
    };
    assert_eq!(run(true, false).0, 1);
    let readable = run(false, false);
    let denied = run(false, true);
    assert_eq!(readable.0, 0, "Home key inputs to object configuration");
    let expected = (0, json!({"runtime_did":did}));
    assert_eq!(denied, expected);
    assert_eq!(readable, expected);
    for invalid in ["", "did:key:zbad", &format!(" {did}")] {
        let error = super::object::object_config_for_did(root, invalid)
            .expect_err("invalid DID produced a launch configuration");
        assert_eq!(error.to_string(), "no public runtime DID");
    }
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
}

const DECRYPT_PROBE: &str = "server_infra::managed_tests::home_decrypt_probe";
const DECRYPT: &str = "protected-content-decrypt";
static DERIVATIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// Count the actual call in setup_server_infrastructure_impl (S08:1717)
// without changing the setup body or retaining any key material.
pub(super) fn derive_protected_content_runtime_issuer(
    key: &[u8; 32],
) -> anyhow::Result<elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1> {
    DERIVATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    elastos_server::protected_content_runtime::derive_protected_content_runtime_issuer(key)
}

const DECRYPT_HELPER: &str = "protected-content-decrypt-provider";

pub(super) fn install_decrypt_probe(root: &Path) {
    install_decrypt_helper(root);
    sign_decrypt_probe(root);
}

fn sign_decrypt_probe(root: &Path) {
    let name = DECRYPT_HELPER;
    let binary = root.join("bin").join(name);
    let manifest = serde_json::json!({
        "external": {(name): {
            "version": "test", "install_path": format!("bin/{name}"),
            "platforms": {elastos_server::setup::detect_platform(): {
                "source": binary, "strategy": "local-copy"
            }}
        }},
        "capsules": {}, "profiles": {"home": {"components": [name]}}
    });
    fs::write(root.join("components.json"), manifest.to_string()).unwrap();
    fs::write(root.join("config.toml"), "protected_content = true\n").unwrap();
    sign_probe(root, &binary);
}

fn install_decrypt_helper(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let binary = root.join("bin").join(DECRYPT_HELPER);
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    // Record only the public verifier received at Init. The real bridge
    // validates the status and registers the Runtime-only target.
    fs::write(&binary, r#"#!/bin/sh
set -eu
while IFS= read -r line; do
    case "$line" in
        *'"op":"init"'*)
            field=${line#*'"trusted_runtime_issuer":"'}
            printf '%s\n' "${field%%\"*}" >> verifier
            echo '{"status":"ok"}' ;;
        *'"op":"status"'*)
            echo '{"status":"ok","data":{"provider":"protected-content-decrypt","version":"1.0.0","configured":true,"supported_operations":["status","prepare_recipient","open_viewer_session","read_viewer_media_part","cancel_prepared_recipient","close_viewer_session","read_viewer_object_chunk","prepare_recipient_v2","open_viewer_session_v2","read_viewer_media_part_sealed","read_viewer_object_chunk_sealed","shutdown"],"request_schema":"elastos.protected-content.decrypt-provider.request/v1","response_schema":"elastos.protected-content.decrypt-provider.response/v1"}}' ;;
        *'"op":"shutdown"'*) echo '{"status":"ok"}'; exit 0 ;;
        *) exit 1 ;;
    esac
done
"#).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
}

// On S08 the same probe resolves to these methods. Keep that path as
// the readable control once the managed methods take precedence.
trait LegacyDecrypt {
    fn serve_decrypt(self) -> anyhow::Result<()>;
}

impl LegacyDecrypt for ManagedStartup {
    fn serve_decrypt(self) -> anyhow::Result<()> {
        self.serve_identity()
    }
}

trait LegacyRegistration {
    async fn register_decrypt(self, home: Peer) -> anyhow::Result<Arc<ProviderRegistry>>;
}

impl LegacyRegistration for Endpoint {
    async fn register_decrypt(self, home: Peer) -> anyhow::Result<Arc<ProviderRegistry>> {
        self.request_identity(home)?;
        // Only the legacy control needs its own signed release in Home.
        sign_decrypt_probe(&super::default_data_dir());
        legacy_decrypt_registry().await
    }
}

cli_only! {
// Exercise both S08:1717 and the verified registration at :2410.
async fn legacy_decrypt_registry() -> anyhow::Result<Arc<ProviderRegistry>> {
    let infra = super::setup_control_plane_infrastructure().await?;
    if let Some(mut service) = infra.collaboration_service {
        service.shutdown().await?;
    }
    if let Some(mut carrier) = infra.carrier_service {
        carrier.shutdown().await?;
    }
    Ok(infra.provider_registry)
}
}

#[tokio::test]
async fn home_decrypt_probe() {
    if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
        return;
    }
    let root = super::default_data_dir();
    assert!(root.starts_with(std::env::var_os("HOME").unwrap()));
    install_decrypt_helper(&root);
    let (_, local) = elastos_identity::load_or_create_did(&root).unwrap();
    let local = format!(
        "0x{}",
        hex::encode(elastos_identity::decode_did_key(&local).unwrap().as_bytes())
    );
    let denied = Path::new("deny").exists();
    if denied {
        fs::rename(root.join("identity"), root.join("saved")).unwrap();
        std::os::unix::fs::symlink("absent", root.join("identity")).unwrap();
        assert!(elastos_identity::load_existing_device_key(&root).is_err());
    }
    use std::os::fd::AsFd;
    let channel = Endpoint {
        peer: RUNTIME,
        stream: UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap()),
    };
    let result = if Path::new("control").exists() {
        LegacyRegistration::register_decrypt(channel, HOME).await
    } else {
        channel.register_decrypt(HOME).await
    };
    let registered = match result {
        Ok(registry) => {
            assert!(registry.has_ready_runtime_provider_target(DECRYPT).await);
            let verifier = fs::read_to_string("verifier").unwrap();
            registry
                .unregister_runtime_provider_target(DECRYPT)
                .await
                .unwrap();
            Some(verifier.trim().to_owned())
        }
        Err(error) if denied => {
            assert!(
                error.to_string().contains("identity/device.key"),
                "{error:#}"
            );
            None
        }
        Err(error) => panic!("{error:#}"),
    };
    if denied {
        assert!(root.join("identity").is_symlink());
        assert!(elastos_identity::load_existing_device_key(&root).is_err());
    }
    let count = DERIVATIONS.load(std::sync::atomic::Ordering::Relaxed);
    let report = (std::process::id(), count, registered, local);
    fs::write("decrypt", serde_json::to_vec(&report).unwrap()).unwrap();
}

#[test]
fn decrypt_trust_uses_runtime_issuer() {
    let runtime = tempfile::tempdir().unwrap();
    let root = runtime.path();
    install_decrypt_probe(root);
    let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
    let key = elastos_identity::load_existing_device_key(root).unwrap();
    let issuer =
        elastos_server::protected_content_runtime::derive_protected_content_runtime_issuer(&key)
            .unwrap();
    let expected = format!("0x{}", hex::encode(issuer.as_bytes()));
    let run = |control: bool, denied: bool| {
        let home = tempfile::tempdir().unwrap();
        for (marker, set) in [("control", control), ("deny", denied)] {
            if set {
                fs::File::create_new(home.path().join(marker)).unwrap();
            }
        }
        let mut children = vec![];
        start(root, &did, home.path(), &mut children, DECRYPT_PROBE).unwrap();
        let (pid, count, verifier, local): (u32, usize, Option<String>, String) =
            serde_json::from_slice(&fs::read(home.path().join("decrypt")).unwrap()).unwrap();
        assert_eq!(children, [pid]);
        assert_ne!(pid, std::process::id());
        assert_ne!(expected, local);
        if control {
            assert_eq!(verifier.as_ref(), Some(&local));
        }
        (count, verifier)
    };
    assert_eq!(run(true, false).0, 1);
    let readable = run(false, false);
    let denied = run(false, true);
    assert_eq!(readable.0, 0, "Home issuer derivations");
    assert_eq!(readable.1.as_ref(), Some(&expected));
    assert_eq!(denied, (0, Some(expected)));
    assert_eq!(elastos_identity::load_existing_did(root).unwrap().1, did);
}

// Model the controller's committed journal for the signed publisher layout
// installed by sign_probe. Only Runtime owns this generation's host PID.
fn claim_decrypt_restart(root: &Path, generation: &str) {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let files = [
        ("runtime_binary", root.join("runtime")),
        ("components", root.join("components.json")),
        ("sources", root.join("sources.json")),
        ("release_head", publisher_release_head_path(root)),
        ("release_manifest", publisher_release_manifest_path(root)),
    ];
    let entries = files.map(|(id, path)| {
        let digest = provider_digest(&fs::read(&path).unwrap());
        json!({
            "id": id, "original_sha256": "a".repeat(64), "original_mode": 0o600,
            "staged_sha256": digest.strip_prefix("sha256:").unwrap(),
            "staged_mode": fs::metadata(path).unwrap().mode() & 0o777,
        })
    });
    let journal = json!({
        "schema": "elastos.install-transaction/v2", "transaction_id": "b".repeat(32),
        "data_dir": root.canonicalize().unwrap(), "binary_basename": "runtime",
        "phase": "committed", "entries": entries,
        "restart": {
            "phase": "candidate_running", "generation": generation,
            "pid": std::process::id(), "process_start": "fixture",
            "plan": {
                "request_id": "c".repeat(32), "controller_sha256": "d".repeat(64),
                "launch_plan_sha256": "e".repeat(64), "support_sha256": "f".repeat(64),
                "previous_version": "0.6.0", "candidate_version": "0.7.0",
                "previous_binary_sha256": "a".repeat(64),
            }
        }
    });
    let path = root.join(".elastos.update-journal.json");
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn decrypt_starts_on_controller_claimed_restart() {
    use std::os::fd::AsFd;
    const TEST: &str = "server_infra::managed_tests::decrypt_starts_on_controller_claimed_restart";
    const ROLE: &str = "ELASTOS_TEST_DECRYPT_ROLE";
    let Ok(role) = std::env::var(ROLE) else {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, home) = UnixStream::pair().unwrap();
        let spawn = |socket: UnixStream, role| {
            socket.set_read_timeout(Some(LIMIT)).unwrap();
            home_command(dir.path(), socket, TEST)
                .env(ROLE, role)
                .env("ELASTOS_UPDATE_GENERATION", "1".repeat(32))
                .spawn()
                .unwrap()
        };
        let runtime = spawn(runtime, "runtime");
        let home = spawn(home, "home");
        assert_ne!(runtime.id(), home.id());
        wait_child(runtime);
        wait_child(home);
        assert_eq!(
            fs::read_to_string(dir.path().join("verifier"))
                .unwrap()
                .trim(),
            fs::read_to_string(dir.path().join("expected")).unwrap()
        );
        return;
    };
    let root = super::default_data_dir();
    assert!(root.starts_with(std::env::var_os("HOME").unwrap()));
    let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    if role == "runtime" {
        assert!(!root.exists());
        install_decrypt_probe(&root);
        let (_, did) = elastos_identity::load_or_create_did(&root).unwrap();
        let issuer = elastos_identity::decode_did_key(&did).unwrap();
        fs::write("expected", format!("0x{}", hex::encode(issuer.as_bytes()))).unwrap();
        claim_decrypt_restart(&root, &std::env::var("ELASTOS_UPDATE_GENERATION").unwrap());
        admit(&root, &did, stream).unwrap().serve_decrypt().unwrap();
    } else {
        let channel = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let registry = channel.register_decrypt(HOME).await.unwrap();
        assert!(registry.has_ready_runtime_provider_target(DECRYPT).await);
        registry
            .unregister_runtime_provider_target(DECRYPT)
            .await
            .unwrap();
    }
}

thread_local! {
    static CHAIN_ISSUERS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

// Both the protected Init and the generic Init use this builder.
pub(super) fn observe_chain_issuer(
    issuer: &elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1,
) {
    CHAIN_ISSUERS.with_borrow_mut(|seen| seen.push(hex::encode(issuer.as_bytes())));
}

pub(super) mod chain_fixture {
    use super::*;
    use elastos_server::protected_content_runtime::inactive_custody_state_root;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    pub(in crate::server_infra) fn install(root: &Path) -> String {
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let binary = root.join("bin/chain-provider");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, b"#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        let manifest = serde_json::json!({
            "external": {"chain-provider": {
                "version": "test", "install_path": "bin/chain-provider",
                "provider_runtime": {
                    "role": "provider", "substrate": "native",
                    "runtime_abi": "elastos.provider-stdio/v1",
                    "execution": "native-provider", "provides": "elastos://chain/*"
                },
                "platforms": {elastos_server::setup::detect_platform(): {
                    "source": binary, "strategy": "local-copy"
                }}
            }},
            "capsules": {}, "profiles": {"home": {"components": ["chain-provider"]}}
        });
        fs::write(root.join("components.json"), manifest.to_string()).unwrap();
        sign_probe(root, &binary);
        elastos_server::binaries::AdmittedProvider::admit_path(root, "chain-provider", &binary)
            .unwrap()
            .unwrap()
            .checked_executable(root)
            .unwrap();
        fs::write(root.join("config.toml"), "protected_content = true\n").unwrap();
        let custody = inactive_custody_state_root(root);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(custody.parent().unwrap())
            .unwrap();
        did
    }
}

cli_only! {
// Home startup owns issuer selection, including the unreadable-custody fallback.
#[cfg(feature = "product-bundle")]
async fn legacy_chain_home() {
    let infra = super::setup_control_plane_infrastructure().await.unwrap();
    if let Some(mut service) = infra.collaboration_service {
        service.shutdown().await.unwrap();
    }
    if let Some(mut carrier) = infra.carrier_service {
        carrier.shutdown().await.unwrap();
    }
}
}

#[cfg(feature = "product-bundle")]
mod chain {
    use super::*;
    use elastos_server::protected_content_runtime::{
        derive_protected_content_runtime_issuer, inactive_custody_state_root,
    };

    const PROBE: &str = "server_infra::managed_tests::chain::home_chain_probe";

    fn install(root: &Path, state: &str) -> String {
        let did = chain_fixture::install(root);
        let custody = inactive_custody_state_root(root);
        match state {
            "absent" => (),
            "unreadable" | "provisioned" => {
                let owner = derive_protected_content_runtime_issuer(&[37; 32]).unwrap();
                custody_provider::provision_state_root(&custody, owner).unwrap();
                if state == "unreadable" {
                    fs::write(custody.join("trusted-runtime-issuer"), b"corrupt").unwrap();
                    assert!(custody_provider::load_trusted_runtime_issuer(&custody).is_err());
                }
            }
            _ => unreachable!(),
        }
        did
    }

    #[tokio::test]
    async fn home_chain_probe() {
        use std::os::fd::AsFd;
        if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
            return;
        }
        let root = super::super::default_data_dir();
        assert!(root.starts_with(std::env::var_os("HOME").unwrap()));
        let state = fs::read_to_string("state").unwrap();
        let did = install(&root, &state);
        let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
        let reply = receive(stream);
        if Path::new("legacy").exists() {
            reply.as_ref().unwrap();
            super::legacy_chain_home().await;
        }
        assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
        let seen = CHAIN_ISSUERS.take();
        let report = (std::process::id(), did, reply.is_ok(), seen);
        fs::write("observed", serde_json::to_vec(&report).unwrap()).unwrap();
    }

    type Operation = fn(ManagedStartup) -> anyhow::Result<()>;

    // The identical fixture compiles on S09. Its only implementation runs
    // Home startup. The managed sibling supplies the inherent operation.
    trait LegacyChain {
        const CHAIN_PROBE: Option<Operation> = None;
    }
    impl LegacyChain for ManagedStartup {}
    const LEGACY: Option<Operation> = <ManagedStartup as LegacyChain>::CHAIN_PROBE;

    fn run(state: &str, operation: Option<Operation>) {
        CHAIN_ISSUERS.take();
        let runtime = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = runtime.path().canonicalize().unwrap();
        let did = install(&root, state);
        fs::write(home.path().join("state"), state).unwrap();
        if operation.is_none() {
            fs::File::create_new(home.path().join("legacy")).unwrap();
        }
        let (stream, peer) = UnixStream::pair().unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        peer.set_read_timeout(Some(LIMIT)).unwrap();
        let startup = admit(&root, &did, stream).unwrap();
        let child = spawn_home(&home.path().canonicalize().unwrap(), peer, PROBE);
        let pid = child.id();
        let result = operation.unwrap_or(ManagedStartup::serve_identity)(startup);
        wait_child(child);
        let (observer, local, accepted, home_seen): (u32, String, bool, Vec<String>) =
            serde_json::from_slice(&fs::read(home.path().join("observed")).unwrap()).unwrap();
        assert_eq!(observer, pid);
        assert_ne!(pid, std::process::id());
        assert_ne!(local, did);
        assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
        let runtime_seen = CHAIN_ISSUERS.take();
        let public = |did| hex::encode(elastos_identity::decode_did_key(did).unwrap().as_bytes());
        if state == "unreadable" {
            let substituted =
                home_seen.contains(&public(&local)) || runtime_seen.contains(&public(&did));
            assert_eq!(
                (home_seen.len(), runtime_seen.len()), (0, 0),
                "unreadable custody reached Chain Init builders (Home, Runtime), local issuer substituted: {substituted}"
            );
            assert_eq!(
                result.unwrap_err().to_string(),
                "Chain custody issuer is unavailable"
            );
            assert!(!accepted);
            return;
        }
        result.unwrap();
        assert!(accepted);
        let (seen, other, host) = if operation.is_some() {
            (runtime_seen, home_seen, did)
        } else {
            (home_seen, runtime_seen, local)
        };
        assert!(other.is_empty());
        let expected = if state == "provisioned" {
            let owner = derive_protected_content_runtime_issuer(&[37; 32]).unwrap();
            assert_ne!(hex::encode(owner.as_bytes()), public(&host));
            hex::encode(owner.as_bytes())
        } else {
            public(&host)
        };
        assert_eq!(seen, [expected.clone(), expected]);
    }

    #[test]
    fn unreadable_custody_blocks_trust() {
        run("absent", LEGACY);
        run("unreadable", ManagedStartup::CHAIN_PROBE);
    }

    #[test]
    fn provisioned_and_absent_custody_select_distinct_issuers() {
        run("provisioned", LEGACY);
        run("provisioned", ManagedStartup::CHAIN_PROBE);
        run("absent", ManagedStartup::CHAIN_PROBE);
    }
}

#[cfg(feature = "product-bundle")]
pub(super) mod registration {
    use super::*;
    use serde_json::{json, Value};
    use std::os::fd::AsFd;
    use tokio::time::{sleep, timeout};

    const PROBE: &str = "server_infra::managed_tests::registration::home_registration_probe";

    // This signed stdio probe runs under the actual Chain path allow-list.
    // Answer only after the expected Init sequence.
    pub(in crate::server_infra) fn compile_probe(binary: &Path) {
        let source = binary.with_extension("rs");
        fs::write(&source, r#"
use std::io::{self, BufRead};
#[cfg(not(target_os = "linux"))]
extern "C" { fn getppid() -> i32; }
fn main() {
    let mut lines = io::stdin().lock().lines().map(Result::unwrap);
    let generic = lines.next().unwrap();
    assert!(generic.contains("\"op\":\"init\"") && generic.contains("protected_content_runtime_issuer"));
    let folded = generic.contains("protected_content_network");
    let root = generic.split("\"base_path\":\"").nth(1).unwrap().split('"').next().unwrap();
    let dir = std::path::Path::new(root).join("chain-provider");
    use std::io::Write;
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("child")).unwrap();
    assert_eq!(folded, log.metadata().unwrap().len() != 0);
    #[cfg(target_os = "linux")]
    let (marker, parent) = (std::os::fd::AsRawFd::as_raw_fd(&log), 0);
    #[cfg(not(target_os = "linux"))]
    let (marker, parent) = (std::process::id(), unsafe { getppid() });
    writeln!(log, "{marker}").unwrap();
    let ok = || println!("{{\"status\":\"ok\"}}");
    ok();
    if !folded {
        let second = lines.next().unwrap();
        assert!(second.contains("\"op\":\"init\"") && second.contains("protected_content_network"));
        ok();
    }
    while let Some(line) = lines.next() {
        if line.contains("\"op\":\"shutdown\"") {
            std::fs::write(dir.join("stopped"), []).unwrap();
            ok();
            return;
        }
        if line.contains("\"op\":\"resolve_protected_content_mint_receipt\"") {
            assert!(line.contains("\"hash\":\"0x1234\""));
            if !folded {
                std::fs::write(dir.join("reading"), []).unwrap();
                // Block on stdin until the resolver restart stops this generation.
                let _ = lines.next();
                panic!("expected a resolver restart");
            }
            println!("{{\"status\":\"ok\",\"data\":{{\"minted\":true}}}}");
            continue;
        }
        assert!(line.contains("\"op\":\"networks\""));
        println!("{{\"status\":\"ok\",\"data\":{{\"marker\":{marker},\"parent\":{parent},\"mode\":\"accepted\"}}}}");
    }
}
"#).unwrap();
        assert!(Command::new("rustc")
            .arg(source)
            .arg("-o")
            .arg(binary)
            .status()
            .unwrap()
            .success());
    }

    pub(in crate::server_infra) fn install_probe(root: &Path, probe: &Path) -> String {
        let did = chain_fixture::install(root);
        let binary = root.join("bin/chain-provider");
        fs::copy(probe, &binary).unwrap();
        sign_probe(root, &binary);
        did
    }

    async fn count(registry: &ProviderRegistry) -> usize {
        registry
            .sub_provider_schemes()
            .await
            .iter()
            .filter(|s| *s == "chain")
            .count()
    }

    async fn query(registry: &ProviderRegistry) -> Value {
        assert_eq!(count(registry).await, 1);
        let reply = registry
            .send_raw("chain", &json!({"op":"networks"}))
            .await
            .unwrap();
        assert_eq!(reply["status"], "ok");
        reply["data"].clone()
    }

    pub(super) async fn observe(registry: &ProviderRegistry) {
        let report = query(registry).await;
        fs::write("reply", serde_json::to_vec(&report).unwrap()).unwrap();
        fs::rename("reply", "observed").unwrap();
        while !Path::new("disconnect").exists() {
            sleep(Duration::from_millis(5)).await;
        }
    }

    pub(in crate::server_infra) async fn legacy_home() -> anyhow::Result<()> {
        super::legacy_chain_control().await
    }

    // The fixture alone on S10 selects these implementations for both runs.
    // The candidate's inherent methods bind the second run to managed startup.
    trait LegacyHome {
        async fn follow_chain(self, home: Peer, registry: &ProviderRegistry) -> anyhow::Result<()>;
    }
    impl LegacyHome for Endpoint {
        async fn follow_chain(self, _: Peer, _: &ProviderRegistry) -> anyhow::Result<()> {
            legacy_home().await
        }
    }

    trait LegacyRuntime {
        async fn serve_chain(self, registry: &ProviderRegistry) -> anyhow::Result<()>;
    }
    impl LegacyRuntime for ManagedStartup {
        async fn serve_chain(self, _: &ProviderRegistry) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn home_registration_probe() {
        if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
            return;
        }
        let root = super::super::default_data_dir();
        assert!(root.starts_with(std::env::var_os("HOME").unwrap()));
        let did = install_probe(&root, Path::new("probe"));
        let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
        let close = stream.try_clone().unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let registry = ProviderRegistry::new();
        timeout(LIMIT, async {
            if Path::new("control").exists() {
                LegacyHome::follow_chain(channel, HOME, &registry)
                    .await
                    .unwrap();
            } else {
                let use_proxy = async {
                    while count(&registry).await == 0 {
                        sleep(Duration::from_millis(5)).await;
                    }
                    observe(&registry).await;
                    close.shutdown(std::net::Shutdown::Both).unwrap();
                };
                let follow = channel.follow_chain(HOME, &registry);
                tokio::pin!(follow);
                tokio::select! {
                    result = &mut follow => {
                        if !Path::new("disconnect").exists() {
                            panic!("early end of publication: {result:?}");
                        }
                    }
                    () = use_proxy => {
                        assert!(follow.await.is_err());
                        assert_eq!(count(&registry).await, 0);
                    },
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
        if let Ok(log) = fs::read_to_string(root.join("chain-provider/child")) {
            fs::write("home-spawns", log).unwrap();
        }
    }

    // The probe keeps its unique launch log open until Shutdown. Find the
    // process holding that descriptor while it can still report its parent.
    #[cfg(target_os = "linux")]
    fn probe_pid(root: &Path, home: &Path, fd: i32) -> u32 {
        let logs = [
            root.join("chain-provider/child"),
            home.join("elastos/chain-provider/child"),
        ];
        let owners: Vec<u32> = fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let path = fs::read_link(entry.path().join(format!("fd/{fd}"))).ok()?;
                logs.contains(&path).then_some(pid)
            })
            .collect();
        assert_eq!(owners.len(), 1);
        owners[0]
    }

    async fn owner_case(control: bool) {
        let runtime = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = runtime.path().canonicalize().unwrap();
        let base = home.path().canonicalize().unwrap();
        let probe = base.join("probe");
        compile_probe(&probe);
        let did = install_probe(&root, &probe);
        if control {
            fs::write(base.join("control"), []).unwrap();
        }
        let (stream, peer) = UnixStream::pair().unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let startup = admit(&root, &did, stream).unwrap();
        let mut command = home_command(&base, peer, PROBE);
        if std::env::var_os("ELASTOS_TEST_RESTORE_HOME_CHAIN").is_some() {
            command.env("ELASTOS_TEST_RESTORE_HOME_CHAIN", "1");
        }
        let mut child = command.spawn().unwrap();
        let home_pid = child.id();
        let registry = ProviderRegistry::new();
        let serve = async {
            if control {
                LegacyRuntime::serve_chain(startup, &registry).await
            } else {
                startup.serve_chain(&registry).await
            }
        };
        let inspect = async {
            while !base.join("observed").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "Home stopped before Chain replied"
                );
                sleep(Duration::from_millis(5)).await;
            }
            let report: Value =
                serde_json::from_slice(&fs::read(base.join("observed")).unwrap()).unwrap();
            let registered = count(&registry).await;
            if registered != 0 {
                assert_eq!(query(&registry).await, report);
            }
            let marker = i32::try_from(report["marker"].as_u64().unwrap()).unwrap();
            #[cfg(target_os = "linux")]
            let (pid, parent) = {
                let pid = probe_pid(&root, &base, marker);
                (i32::try_from(pid).unwrap(), kernel_parent(pid))
            };
            #[cfg(not(target_os = "linux"))]
            let (pid, parent) = (marker, report["parent"].as_u64().unwrap() as u32);
            assert!(pid > 0);
            fs::write(base.join("disconnect"), []).unwrap();
            (report, registered, pid, parent, marker)
        };
        let (result, (reply, registered, pid, parent, marker)) =
            timeout(LIMIT, async { tokio::join!(serve, inspect) })
                .await
                .unwrap();
        wait_child(child);
        assert_eq!(reply["mode"], "accepted");
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "unreaped Chain helper");
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        let runtime_pid = std::process::id();
        eprintln!("Chain parent {parent}, Home {home_pid}, Runtime {runtime_pid}, Runtime registrations {registered}");
        assert_eq!(
            (parent, registered),
            if control {
                (home_pid, 0)
            } else {
                (runtime_pid, 1)
            },
            "Chain parent and Runtime registrations after following Init"
        );
        assert_eq!(count(&registry).await, 0);
        assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
        let spawns = |file| fs::read_to_string(file).unwrap_or_default();
        let runtime_children = spawns(root.join("chain-provider/child"));
        let home_children = spawns(base.join("home-spawns"));
        if control {
            assert_eq!(home_children, format!("{marker}\n"));
            assert!(runtime_children.is_empty());
        } else {
            assert_eq!(runtime_children, format!("{marker}\n"));
            assert!(home_children.is_empty());
            assert!(result.is_err());
            assert!(root.join("chain-provider/stopped").exists());
        }
    }

    #[tokio::test]
    async fn chain_registration_owner() {
        owner_case(true).await;
        owner_case(false).await;
    }
}

pub(super) fn did_fixture(
    _heavy: &crate::test_support::HeavyTestPermit,
) -> (TempDir, PathBuf, PathBuf) {
    let temp = TempDir::new().unwrap();
    let data_dir = temp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    // The signed source names this path. Canonicalize it so the release
    // record and the start-time check name the same file.
    let data_dir = fs::canonicalize(&data_dir).unwrap();
    let bin = data_dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let binary = bin.join("did-provider");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let source = temp.path().join("did-probe.rs");
        let text = include_str!("../../tests/fixtures/did_confined_probe.rs").replace(
            "@@ROOT@@",
            &fs::canonicalize(&data_dir)
                .unwrap()
                .join("did")
                .to_string_lossy(),
        );
        fs::write(&source, text).unwrap();
        let output = Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(
            &binary,
            format!("#!/bin/sh\ntouch '{}'\n", data_dir.join("marker").display()),
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    }
    sign_did_fixture(&data_dir, &binary);
    (temp, data_dir, binary)
}

fn sign_did_fixture(data_dir: &Path, binary: &Path) {
    use sha2::Digest as _;
    let checksum = format!(
        "sha256:{}",
        hex::encode(sha2::Sha256::digest(fs::read(binary).unwrap()))
    );
    let row = serde_json::json!({"external": {"did-provider": {
        "install_path": "bin/did-provider",
        "provider_runtime": {"role": "provider", "substrate": "native",
            "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
            "provides": "elastos://did/*"},
        "platforms": {elastos_server::setup::detect_platform(): {
            "checksum": checksum, "install_path": "bin/did-provider"}}
    }}, "capsules": {}, "profiles": {}});
    fs::write(
        data_dir.join("components.json"),
        serde_json::to_vec(&row).unwrap(),
    )
    .unwrap();
    let manifest_dir = data_dir.join("capsules/did-provider");
    fs::create_dir_all(&manifest_dir).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/did-provider/capsule.json"),
        manifest_dir.join("capsule.json"),
    )
    .unwrap();
    sign_test_home(data_dir);
}

/// Sign this Home's current components.json into a publisher-signed
/// release with a trusted source, as an installed Home has. Native
/// provider starts admit their executable against this release.
pub(super) fn sign_test_home(data_dir: &Path) {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    use sha2::{Digest as _, Sha256};
    let components_path = data_dir.join("components.json");
    let mut components: serde_json::Value =
        serde_json::from_slice(&fs::read(&components_path).unwrap()).unwrap();
    let cid = |bytes: &[u8]| {
        cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
        )
        .to_string()
    };
    let descriptor = |bytes: &[u8]| {
        serde_json::json!({
            "cid": cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()
        })
    };
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
    let signed = |payload: serde_json::Value, domain: &str| {
        let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
            &key,
            domain,
            &serde_json::to_vec(&payload).unwrap(),
        );
        serde_json::to_vec(&serde_json::json!({
            "payload": payload, "signature": signature, "signer_did": signer_did
        }))
        .unwrap()
    };
    let runtime = data_dir.join("runtime");
    let runtime_bytes = b"fixture runtime";
    fs::write(&runtime, runtime_bytes).unwrap();
    // These native rows use fixture bytes in place of published artifacts.
    // Sign their exact release descriptions without requiring capsule roots
    // in the Home before startup.
    let platform = elastos_server::setup::detect_platform();
    let (mut v1, mut v2) = (Vec::new(), Vec::new());
    for name in ["object-provider", "did-provider", "wallet-provider"] {
        let Some(component) = components
            .get_mut("external")
            .and_then(|rows| rows.get_mut(name))
        else {
            continue;
        };
        let version = component["version"].clone();
        let row = &mut component["platforms"][&platform];
        let bytes = fs::read(data_dir.join("bin").join(name)).unwrap();
        row["release_path"] = serde_json::json!(format!("{name}-{platform}"));
        row["cid"] = serde_json::json!(cid(&bytes));
        row["size"] = serde_json::json!(bytes.len());
        let payload = serde_json::json!({
            "schema": "elastos.capsule.record/v1",
            "name": name, "platform": platform, "capsule_version": version,
            "sha256": row["checksum"].as_str().unwrap().strip_prefix("sha256:").unwrap(),
            "cid": row["cid"], "size": row["size"], "release_path": row["release_path"],
            "signer_did": elastos_server::crypto::encode_signing_key_did(&key)
        });
        v1.push(
            serde_json::from_slice::<serde_json::Value>(&signed(
                payload.clone(),
                "elastos.capsule.record.v1",
            ))
            .unwrap(),
        );
        let mut payload = payload;
        payload["schema"] = serde_json::json!("elastos.capsule.record/v2");
        payload["bundle_cid"] = row["cid"].clone();
        v2.push(
            serde_json::from_slice::<serde_json::Value>(&signed(
                payload,
                "elastos.capsule.record.v2",
            ))
            .unwrap(),
        );
    }
    let components = serde_json::to_vec(&components).unwrap();
    fs::write(components_path, &components).unwrap();
    let release = signed(
        serde_json::json!({
            "schema": "elastos.release/v1", "version": "0.7.0", "channel": "stable",
            "capsule_records": v1, "capsule_records_v2": v2,
            "platforms": {(elastos_server::update::detect_release_platform()): {
                "binary": descriptor(runtime_bytes), "components": descriptor(&components)
            }}
        }),
        "elastos.release.v1",
    );
    let head = signed(
        serde_json::json!({
            "schema": "elastos.release.head/v1", "version": "0.7.0", "channel": "stable",
            "latest_release_cid": cid(&release),
            "release_sha256": hex::encode(Sha256::digest(&release))
        }),
        "elastos.release.head.v1",
    );
    let head_path = publisher_release_head_path(data_dir);
    fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    fs::write(head_path, &head).unwrap();
    fs::write(publisher_release_manifest_path(data_dir), &release).unwrap();
    fs::write(
        data_dir.join("sources.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.trusted-sources/v1", "default_source": "fixture", "sources": [{
                "name": "fixture",
                "publisher_dids": [elastos_server::crypto::encode_signing_key_did(&key)],
                "channel": "stable", "installed_version": "0.7.0",
                "install_path": runtime, "head_cid": cid(&head)
            }]
        }))
        .unwrap(),
    )
    .unwrap();
}

pub(super) mod did {
    use super::*;
    use crate::server_infra::start_did_provider;
    use elastos_runtime::provider::ProviderRegistry;
    use serde_json::json;
    use std::{cell::Cell, os::fd::AsFd};
    use tokio::time::timeout;

    const PROBE: &str = "server_infra::managed_tests::did::home_did_probe";
    const RESTORE: &str = "ELASTOS_TEST_RESTORE_HOME_DID_CONFIG";

    thread_local! {
        static INPUTS: Cell<usize> = const { Cell::new(0) };
        static STARTS: Cell<usize> = const { Cell::new(0) };
    }

    pub(in crate::server_infra) fn derived(_: &[u8; 32], _: &[u8; 32]) {
        INPUTS.set(INPUTS.get() + 2);
    }

    pub(in crate::server_infra) fn launched() {
        STARTS.set(STARTS.get() + 1);
    }

    fn observation() -> (u32, usize, usize) {
        (std::process::id(), INPUTS.take(), STARTS.take())
    }

    fn helper() -> PathBuf {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let binary = repo.join("target/provider-fence-tests/debug/did-provider");
        assert!(
            binary.is_file(),
            "run bash scripts/prepare-providers.sh before the DID ownership test"
        );
        binary
    }

    fn install(root: &Path, helper: &Path) -> String {
        let binary = root.join("bin/did-provider");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::copy(helper, &binary).unwrap();
        sign_did_fixture(root, &binary);
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let key = elastos_identity::load_existing_device_key(root).unwrap();
        elastos_identity::save_nickname_with_device_key(root, &key, "Ada").unwrap();
        did
    }

    async fn query(registry: &ProviderRegistry) -> String {
        let get = |op| async move {
            let answer = registry.send_raw("did", &json!({"op":op})).await.unwrap();
            assert_eq!(answer["status"], "ok");
            answer["data"].clone()
        };
        assert_eq!(get("get_nickname").await["nickname"], "Ada");
        get("get_did").await["did"].as_str().unwrap().to_owned()
    }

    // S11 holds the device key before it reaches server_infra.rs:1551.
    // Only the legacy operation loads the disposable Home's own identity.
    trait LegacyHome {
        async fn follow_did(self, home: Peer, registry: &ProviderRegistry) -> anyhow::Result<()>;
    }

    impl LegacyHome for Endpoint {
        async fn follow_did(self, _: Peer, _: &ProviderRegistry) -> anyhow::Result<()> {
            let registry = &ProviderRegistry::new();
            let root = std::env::current_dir()?;
            let key = elastos_identity::load_existing_device_key(&root)?;
            if !root.join("control").exists() {
                deny_key();
            }
            let bridge = start_did_provider(&root, registry, &key).await?.unwrap();
            fs::write("answer", query(registry).await)?;
            bridge.shutdown().await?;
            registry.unregister_sub_provider("did").await?;
            Ok(())
        }
    }

    trait LegacyRuntime {
        async fn serve_did(self, registry: &ProviderRegistry) -> anyhow::Result<()>;
    }

    impl LegacyRuntime for ManagedStartup {
        async fn serve_did(self, _: &ProviderRegistry) -> anyhow::Result<()> {
            Ok(())
        }
    }

    pub(in crate::server_infra) fn prepare_probe() -> anyhow::Result<()> {
        if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_some() {
            let root = std::env::current_dir()?;
            if std::env::var_os(RESTORE).is_some() {
                let key = elastos_identity::load_existing_device_key(&root)?;
                deny_key();
                drop(crate::server_infra::did_provider_bridge_config(&root, &key));
            } else {
                deny_key();
            }
        }
        Ok(())
    }

    fn deny_key() {
        fs::rename("identity", "withheld").unwrap();
        std::os::unix::fs::symlink("missing", "identity").unwrap();
        assert!(elastos_identity::load_existing_device_key(Path::new(".")).is_err());
    }

    #[tokio::test]
    async fn home_did_probe() {
        if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
            return;
        }
        let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
        let close = stream.try_clone().unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let registry = ProviderRegistry::new();
        if Path::new("control").exists() {
            LegacyHome::follow_did(channel, HOME, &registry)
                .await
                .unwrap();
        } else {
            let exercise = async {
                while registry.sub_provider_schemes().await.is_empty() {
                    tokio::task::yield_now().await;
                }
                let answer = query(&registry).await;
                fs::write("answer", answer).unwrap();
                close.shutdown(std::net::Shutdown::Both).unwrap();
            };
            timeout(LIMIT, async {
                let follow = channel.follow_did(HOME, &registry);
                tokio::pin!(follow);
                tokio::select! {
                    result = &mut follow => result.unwrap(),
                    () = exercise => assert!(follow.await.is_err()),
                }
            })
            .await
            .unwrap();
            assert!(Path::new("identity").is_symlink());
        }
        assert!(registry.sub_provider_schemes().await.is_empty());
        fs::write("owner", serde_json::to_vec(&observation()).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn did_init_owner() {
        let _heavy = crate::test_support::enter_heavy_test().await;
        let binary = helper();
        for control in [true, false] {
            let runtime = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let root = runtime.path().canonicalize().unwrap();
            let base = home.path().canonicalize().unwrap();
            let did = install(&root, &binary);
            let local = install(&base, &binary);
            assert_ne!(did, local);
            if control {
                fs::write(base.join("control"), []).unwrap();
            }
            let (stream, peer) = UnixStream::pair().unwrap();
            let startup = admit(&root, &did, stream).unwrap();
            let registry = ProviderRegistry::new();
            let mut command = home_command(&base, peer, PROBE);
            if std::env::var_os(RESTORE).is_some() {
                command.env(RESTORE, "1");
            }
            let child = command.spawn().unwrap();
            let pid = child.id();
            let served = if control {
                LegacyRuntime::serve_did(startup, &registry).await
            } else {
                timeout(LIMIT, startup.serve_did(&registry)).await.unwrap()
            };
            if let Err(error) = &served {
                eprintln!("DID service ended: {error}");
            }
            wait_child(child);
            let home: (u32, usize, usize) =
                serde_json::from_slice(&fs::read(base.join("owner")).unwrap()).unwrap();
            let owner = observation();
            eprintln!("(pid, private inputs, launches) Home {home:?}, Runtime {owner:?}");
            assert_eq!(
                home,
                if control { (pid, 2, 1) } else { (pid, 0, 0) },
                "Home DID ownership"
            );
            let runtime_pid = std::process::id();
            assert_eq!(
                owner,
                if control {
                    (runtime_pid, 0, 0)
                } else {
                    (runtime_pid, 2, 1)
                }
            );
            assert_eq!(
                fs::read_to_string(base.join("answer")).unwrap(),
                if control { local } else { did.clone() }
            );
            assert_eq!(elastos_identity::load_existing_did(&root).unwrap().1, did);
            assert!(registry.sub_provider_schemes().await.is_empty());
            assert_eq!(served.is_ok(), control);
        }
    }
}

pub(super) fn fixture_capabilities() -> Arc<elastos_runtime::capability::CapabilityManager> {
    use elastos_runtime::{
        capability::{CapabilityManager, CapabilityStore},
        primitives::{audit::AuditLog, metrics::MetricsManager},
    };
    Arc::new(CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        Arc::new(AuditLog::new()),
        Arc::new(MetricsManager::new()),
    ))
}

// Both targets use this fixture. The binary control used to start the whole
// control plane, which saw no Chain registration when that start failed.
// Keep the installed probe at bin/chain-provider (same path ChainConfig::load
// uses). Replacing it with the product binary fails Init before the ownership
// assertion under ELASTOS_TEST_RESTORE_HOME_CHAIN=1.
#[cfg(feature = "product-bundle")]
async fn legacy_chain_control() -> anyhow::Result<()> {
    let root = super::default_data_dir();
    elastos_server::protected_content_config::ensure_default_chain_provider_config(&root)?;
    let issuer = elastos_server::protected_content_runtime::chain_plane_runtime_issuer(&root)?;
    let path = root.join("bin/chain-provider");
    let admitted =
        elastos_server::binaries::AdmittedProvider::admit_path(&root, "chain-provider", &path)?
            .ok_or_else(|| anyhow::anyhow!("missing signed Chain probe"))?;
    assert_eq!(admitted.path(), path);
    let binary = admitted
        .checked_executable(&root)
        .map_err(anyhow::Error::msg)?;
    let generic = super::chain_provider_bridge_config_without_protected_network(&issuer);
    let bridge = ManagedStartup::launch_chain(&admitted, &binary, &root, generic).await?;
    let protected = super::chain_provider_protected_startup_config(&root, &issuer).unwrap();
    let reply = bridge.accept_following_init(protected).await?;
    assert!(matches!(
        reply,
        super::provider::bridge::ProviderResponse::Ok { .. }
    ));
    let registry = ProviderRegistry::new();
    let provider = super::provider::CapsuleProvider::with_scheme(bridge, "chain");
    registry
        .register_sub_provider("chain", Arc::new(provider))
        .await?;
    registration::observe(&registry).await;
    registry.unregister_sub_provider("chain").await?;
    Ok(())
}

cli_only! {
async fn legacy_carrier_home() -> anyhow::Result<()> {
    super::set_startup_data_dir(Some(std::env::current_dir()?));
    let infra = super::setup_control_plane_infrastructure().await?;
    let mut service = infra.carrier_service.unwrap();
    carrier::observe(&service, &infra.provider_registry).await;
    if let Some(mut collaboration) = infra.collaboration_service {
        #[cfg(test)]
        collaboration::observe_home(
            &infra.provider_registry,
            &collaboration,
            infra.collaboration_context.carrier_endpoint.unwrap(),
        ).await;
        collaboration.shutdown().await?;
    }
    service.shutdown().await
}
}

pub(super) mod carrier {
    use super::super::managed::CarrierSession;
    use super::*;
    use elastos_server::carrier::{did_to_public_key, CarrierRuntimeService};
    use std::{
        cell::RefCell,
        net::{SocketAddr, UdpSocket},
        os::fd::AsFd,
    };
    use tokio::time::timeout;

    const PROBE: &str = "server_infra::managed_tests::carrier::home_carrier_probe";
    pub(in crate::server_infra) const RESTORE: &str = "ELASTOS_TEST_RESTORE_HOME_CARRIER";

    // Run both peers in direct mode without changing other tests' environment.
    pub(in crate::server_infra) fn in_direct_runtime(module: &str, test: &str) -> bool {
        if std::env::var("ELASTOS_CARRIER_NETWORK").as_deref() == Ok("direct")
            && std::env::var("ELASTOS_CARRIER_MDNS").as_deref() == Ok("0")
            && std::env::var_os("ELASTOS_RELAY_URL").is_none()
            && std::env::var_os("ELASTOS_RELAY_SPKI_SHA256").is_none()
        {
            return true;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        for flag in [RESTORE, "ELASTOS_TEST_RESTORE_HOME_COLLABORATION"] {
            if std::env::var_os(flag).is_some() {
                command.env(flag, "1");
            }
        }
        let (_, module) = module.split_once("::").unwrap();
        let output = command
            .args(["--exact", &format!("{module}::{test}"), "--nocapture"])
            .env("HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
        false
    }

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Owner {
        pid: u32,
        sockets: Vec<SocketAddr>,
        endpoint: String,
        peer_did: String,
        invoker: bool,
        gossip: usize,
    }

    thread_local! {
        static LISTENER: RefCell<Option<Owner>> = const { RefCell::new(None) };
    }

    pub(in crate::server_infra) async fn observe(
        service: &CarrierRuntimeService,
        registry: &ProviderRegistry,
    ) {
        let endpoint = service.endpoint().unwrap();
        let reply = registry
            .send_raw("peer", &serde_json::json!({"op":"init"}))
            .await
            .unwrap();
        let owner = Owner {
            peer_did: reply["data"]["node_id"].as_str().unwrap().to_owned(),
            pid: std::process::id(),
            sockets: endpoint.bound_sockets(),
            endpoint: endpoint.id().to_string(),
            invoker: registry.carrier_invoker_registered().await,
            gossip: registry
                .sub_provider_schemes()
                .await
                .iter()
                .filter(|s| *s == "peer")
                .count(),
        };
        assert!(LISTENER.replace(Some(owner)).is_none());
    }

    pub(in crate::server_infra) async fn wait_for_release(bound: SocketAddr) {
        if let Some(owner) = LISTENER.take() {
            assert_eq!(owner.sockets, [bound]);
        }
        timeout(LIMIT, async {
            loop {
                match UdpSocket::bind(bound) {
                    Ok(_) => return,
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(e) => panic!("listener release: {e}"),
                }
            }
        })
        .await
        .expect("listener retired");
    }

    // The CLI control exercises the original inline Home start. The library
    // uses the same native listener with the Home fixture's own identity.
    pub(in crate::server_infra) trait LegacyHome {
        async fn follow_carrier(self, home: Peer) -> anyhow::Result<Option<CarrierSession>>;
    }

    impl LegacyHome for Endpoint {
        async fn follow_carrier(self, _: Peer) -> anyhow::Result<Option<CarrierSession>> {
            legacy_carrier_home().await?;
            Ok(None)
        }
    }

    trait LegacyRuntime {
        async fn serve_carrier(
            self,
            registry: Arc<ProviderRegistry>,
            content: Option<&elastos_server::content::ContentProvider>,
            manager: Arc<elastos_runtime::capability::CapabilityManager>,
        ) -> anyhow::Result<()>;
    }

    impl LegacyRuntime for ManagedStartup {
        async fn serve_carrier(
            self,
            _: Arc<ProviderRegistry>,
            _: Option<&elastos_server::content::ContentProvider>,
            _: Arc<elastos_runtime::capability::CapabilityManager>,
        ) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn home_carrier_probe() {
        if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
            return;
        }
        let root = std::env::current_dir().unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream: UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap()),
        };
        let result = if root.join("legacy").exists() {
            LegacyHome::follow_carrier(channel, HOME).await
        } else {
            channel.follow_carrier(HOME).await
        };
        let result = result
            .as_ref()
            .map(|session| session.as_ref().and_then(CarrierSession::did));
        let report = (LISTENER.take(), result.map_err(|e| format!("{e:#}")));
        fs::write("observed", serde_json::to_vec(&report).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn carrier_listener_owner() {
        if in_direct_runtime(module_path!(), "carrier_listener_owner") {
            ownership("127.0.0.1:0".parse().unwrap(), false).await;
        }
    }

    #[tokio::test]
    async fn carrier_listener_owner_on_bind_failure() {
        if !in_direct_runtime(module_path!(), "carrier_listener_owner_on_bind_failure") {
            return;
        }
        // Exercise a refused loopback bind even in a network-denied test runner.
        // The separate positive control always requires a real listener.
        let held = UdpSocket::bind("127.0.0.1:0");
        let addr = match &held {
            Ok(socket) => socket.local_addr().unwrap(),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                "127.0.0.1:0".parse().unwrap()
            }
            Err(e) => panic!("{e}"),
        };
        ownership(addr, true).await;
    }

    async fn ownership(addr: SocketAddr, refused: bool) {
        for control in [true, false] {
            let runtime = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let root = runtime.path().canonicalize().unwrap();
            let base = home.path().canonicalize().unwrap();
            let (_, did) = elastos_identity::load_or_create_did(&root).unwrap();
            // Home has only its unrelated, readable identity. Its old start
            // can succeed, but cannot authenticate as the installed peer.
            let (_, local) = elastos_identity::load_or_create_did(&base).unwrap();
            assert_ne!(local, did);
            for path in [&root, &base] {
                fs::write(
                    path.join("config.toml"),
                    format!("carrier_bind_addr = \"{addr}\"\n"),
                )
                .unwrap();
            }
            if control {
                fs::write(base.join("legacy"), []).unwrap();
            }
            let (stream, peer) = UnixStream::pair().unwrap();
            let startup = admit(&root, &did, stream).unwrap();
            let mut command = home_command(&base, peer, PROBE);
            if !control && std::env::var_os(RESTORE).is_some() {
                command.env(RESTORE, "1");
            }
            let child = command
                .env("ELASTOS_CARRIER_NETWORK", "direct")
                .env("ELASTOS_CARRIER_MDNS", "0")
                .spawn()
                .unwrap();
            // Command retains the child's stdin. Release that copy so Runtime
            // sees EOF as soon as the Home process exits.
            drop(command);
            let pid = child.id();
            let registry = Arc::new(ProviderRegistry::new());
            let served = if control {
                LegacyRuntime::serve_carrier(startup, registry, None, fixture_capabilities()).await
            } else {
                timeout(
                    LIMIT,
                    startup.serve_carrier(registry, None, fixture_capabilities()),
                )
                .await
                .unwrap()
            };
            wait_child(child);
            let (observed, reply): (Option<Owner>, Result<Option<String>, String>) =
                serde_json::from_slice(&fs::read(base.join("observed")).unwrap()).unwrap();
            let actual = LISTENER.take();
            if refused {
                let bind = format!("Failed to bind requested Carrier address {addr}");
                let home_error = reply.unwrap_err();
                let runtime_error = served.err().map(|e| format!("{e:#}")).unwrap_or_default();
                eprintln!(
                    "Home {pid}: {home_error}, Runtime {}: {runtime_error}",
                    std::process::id()
                );
                assert_eq!(
                    home_error.contains(&bind),
                    control,
                    "Home attempted the configured bind"
                );
                if !control {
                    assert_eq!(home_error, "Configured Carrier listener could not start");
                }
                assert_eq!(runtime_error.contains(&bind), !control);
                assert!(actual.is_none() && observed.is_none());
                continue;
            }
            if !control {
                assert_eq!(observed, None, "Home started Carrier");
            }
            served.unwrap();
            let reply = reply.unwrap();
            eprintln!("Home {observed:?}, Runtime {actual:?}");
            let sockets = &observed.as_ref().or(actual.as_ref()).unwrap().sockets;
            assert_eq!(sockets.len(), 1);
            let bound = sockets[0];
            assert_eq!(bound.ip(), addr.ip());
            assert_ne!(bound.port(), 0);
            let expected = Owner {
                peer_did: if control { local.clone() } else { did.clone() },
                pid: if control { pid } else { std::process::id() },
                sockets: vec![bound],
                endpoint: did_to_public_key(if control { &local } else { &did })
                    .unwrap()
                    .to_string(),
                invoker: true,
                gossip: 1,
            };
            if control {
                assert_eq!(observed, Some(expected));
                assert_eq!(actual, None);
            } else {
                assert_eq!(actual, Some(expected));
                assert_eq!(reply, Some(did));
            }
            wait_for_release(bound).await;
        }
    }
}

#[cfg(test)]
pub(super) mod collaboration {
    use super::*;
    use elastos_runtime::provider::Provider;
    use elastos_server::{
        collaboration_config::{
            run_collaboration_config_command, CollaborationConfigCommand as Config,
        },
        collaboration_startup::{CollaborationRuntimeService, COLLABORATION_STARTUP_CONFIG_FILE},
        managed::change_fixture_membership,
    };
    use std::{net::SocketAddr, os::fd::AsFd, os::unix::fs::PermissionsExt};
    use tokio::time::timeout;

    const PROBE: &str = "server_infra::managed_tests::collaboration::home_subscription_probe";
    const RESTORE: &str = "ELASTOS_TEST_RESTORE_HOME_COLLABORATION";

    async fn configure(root: &Path) -> String {
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        fs::write(
            root.join("config.toml"),
            "carrier_bind_addr = '127.0.0.1:0'",
        )
        .unwrap();
        // Disposable authority and a loopback-only bootstrap ticket. The
        // configured conversation cannot contact a deployed Community.
        let key = root.join("authority");
        let bootstrap_peer = root.join("peer.json");
        let id = elastos_server::carrier::did_to_public_key(&did).unwrap();
        let peer = iroh::EndpointAddr::from(id).with_ip_addr("127.0.0.1:9".parse().unwrap());
        let ticket = serde_json::to_vec(&serde_json::json!({
            "topic": null, "endpoints": [peer]
        }))
        .unwrap();
        let ticket = data_encoding::BASE32_NOPAD
            .encode(&ticket)
            .to_ascii_lowercase();
        fs::write(
            &bootstrap_peer,
            serde_json::to_vec(&serde_json::json!({
                "node_id":id.to_string(), "connect_ticket":ticket
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&bootstrap_peer, fs::Permissions::from_mode(0o600)).unwrap();
        for command in [
            Config::CreateAuthorityKey { key: key.clone() },
            Config::GenerateInitial {
                authority_key: key,
                network_id: "fixture-network".into(),
                conversation_id: "fixture-conversation".into(),
                bootstrap_peer,
                output: root.join(COLLABORATION_STARTUP_CONFIG_FILE),
            },
        ] {
            run_collaboration_config_command(command).await.unwrap();
        }
        did
    }

    struct Fixture {
        registry: Arc<ProviderRegistry>,
        pending: bool,
        fail_shutdown: bool,
    }

    tokio::task_local! { static FIXTURE: Fixture; }

    pub(in crate::server_infra) fn pending_peer() -> Option<Arc<dyn Provider>> {
        FIXTURE
            .try_with(|f| f.pending)
            .unwrap_or(false)
            .then(refusing_peer)
    }

    pub(in crate::server_infra) fn before_shutdown(service: &CollaborationRuntimeService) {
        if FIXTURE.try_with(|f| f.fail_shutdown).unwrap_or(false) {
            service.abort_worker_for_test();
        }
    }

    tokio::task_local! { static FAIL_WITHDRAWAL: (); }

    pub(in crate::server_infra) fn withdrawal_result(
        result: Result<(), elastos_runtime::provider::ProviderError>,
    ) -> Result<(), elastos_runtime::provider::ProviderError> {
        result?;
        if FAIL_WITHDRAWAL.try_with(|_| ()).is_ok() {
            return Err(elastos_runtime::provider::ProviderError::Provider(
                "fixture route withdrawal failed".into(),
            ));
        }
        Ok(())
    }

    fn refusing_peer() -> Arc<dyn Provider> {
        Arc::new(elastos_server::local_apps::RefusingLocalhostProvider::new(
            "fixture gossip unavailable".into(),
        ))
    }

    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    struct Observation {
        owner: u32,
        signer_did: String,
        endpoint: Option<SocketAddr>,
        changes: Vec<bool>,
    }

    async fn exercise(
        service: &CollaborationRuntimeService,
        endpoint: Option<SocketAddr>,
    ) -> Observation {
        let mut rx = service.membership_updates();
        let before = *rx.borrow_and_update();
        let signer_did = change_fixture_membership(service, !before).unwrap();
        rx.changed().await.unwrap();
        let after = *rx.borrow_and_update();
        assert_eq!(after, !before);
        assert!(!rx.has_changed().unwrap());
        Observation {
            owner: std::process::id(),
            signer_did,
            endpoint,
            changes: vec![after],
        }
    }

    type Observed = (Observation, tokio::sync::watch::Receiver<bool>);
    thread_local! {
        static OBSERVED: std::cell::RefCell<Option<Observed>> = const { std::cell::RefCell::new(None) };
    }

    async fn check_gossip(registry: &ProviderRegistry) {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(b"elastos.collaboration.carrier.topic.v1\0fixture-network");
        let topic = format!(
            "__elastos_internal/collaboration-v1/{}",
            hex::encode(digest)
        );
        let health = registry
            .send_raw(
                "peer",
                &serde_json::json!({
                    "op":"gossip_topic_health", "topic":topic
                }),
            )
            .await
            .unwrap();
        assert_eq!(health["data"]["topic"], topic, "{health}");
        assert_eq!(health["data"]["receiver_alive"], true);
    }

    pub(in crate::server_infra) async fn observe(
        service: &CollaborationRuntimeService,
        carrier: Option<&elastos_server::carrier::CarrierRuntimeService>,
    ) {
        let Ok(registry) = FIXTURE.try_with(|f| f.registry.clone()) else {
            return;
        };
        let endpoint = carrier.map(|c| c.endpoint().unwrap().bound_sockets()[0]);
        if let Some(carrier) = carrier {
            assert!(carrier.browser_exit_configured().await);
            check_gossip(&registry).await;
        }
        let report = exercise(service, endpoint).await;
        assert!(OBSERVED
            .replace(Some((report, service.membership_updates())))
            .is_none());
    }

    pub(in crate::server_infra) async fn restore_home_handoff() {
        if std::env::var_os(RESTORE).is_some()
            && std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_some()
        {
            legacy_carrier_home().await.unwrap();
        }
    }

    // The binary control uses the original Home signer and live endpoint.
    pub(super) async fn observe_home(
        registry: &ProviderRegistry,
        service: &CollaborationRuntimeService,
        endpoint: iroh::Endpoint,
    ) {
        check_gossip(registry).await;
        let report = exercise(service, Some(endpoint.bound_sockets()[0])).await;
        assert_eq!(
            Some(endpoint.id()),
            elastos_server::carrier::did_to_public_key(&report.signer_did)
        );
        fs::write("home-service", serde_json::to_vec(&report).unwrap()).unwrap();
    }

    // Only the separate pending-join control uses a refusing provider.
    async fn pending_control(root: &Path) {
        use elastos_server::collaboration_startup::{
            load_and_accept_collaboration_startup_configuration,
            start_collaboration_runtime_service,
        };
        let (signer, _) = elastos_identity::load_existing_did(root).unwrap();
        let config = load_and_accept_collaboration_startup_configuration(root).unwrap();
        let mut service = start_collaboration_runtime_service(
            root,
            signer,
            config,
            Some(refusing_peer()),
            Arc::new(ProviderRegistry::new()),
            Some(fixture_capabilities()),
        )
        .await
        .unwrap()
        .unwrap();
        let report = exercise(&service, None).await;
        service.shutdown().await.unwrap();
        fs::write("home-service", serde_json::to_vec(&report).unwrap()).unwrap();
    }

    // On S13 both arms select Home. S14a supplies the inherent methods below
    // for the managed arm. Neither the control nor S13 needs a Community frame.
    trait LegacyHome {
        async fn receive_subscription(self);
    }

    impl LegacyHome for Endpoint {
        async fn receive_subscription(self) {
            legacy_carrier_home().await.unwrap();
        }
    }

    trait LegacyRuntime {
        async fn serve_subscription(self, registry: Arc<ProviderRegistry>);
    }

    impl LegacyRuntime for ManagedStartup {
        async fn serve_subscription(self, _: Arc<ProviderRegistry>) {}
    }

    #[tokio::test]
    async fn home_subscription_probe() {
        if std::env::var_os("ELASTOS_TEST_MANAGED_HOME").is_none() {
            return;
        }
        let root = std::env::current_dir().unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream: UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap()),
        };
        if root.join("pending-control").exists() {
            timeout(LIMIT, pending_control(&root)).await.unwrap();
        } else if root.join("legacy").exists() {
            timeout(LIMIT, LegacyHome::receive_subscription(channel))
                .await
                .unwrap();
        } else {
            timeout(LIMIT, channel.receive_subscription())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn collaboration_owns_subscriptions() {
        if carrier::in_direct_runtime(module_path!(), "collaboration_owns_subscriptions") {
            ownership(false).await;
        }
    }

    #[tokio::test]
    async fn collaboration_owns_subscriptions_while_join_is_pending() {
        ownership(true).await;
    }

    async fn ownership(pending: bool) {
        for control in [true, false] {
            let runtime = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let root = runtime.path().canonicalize().unwrap();
            let base = home.path().canonicalize().unwrap();
            let did = configure(&root).await;
            let local = configure(&base).await;
            assert_ne!(did, local);
            if pending {
                fs::write(base.join("pending"), []).unwrap();
            }
            if control {
                fs::write(
                    base.join(if pending { "pending-control" } else { "legacy" }),
                    [],
                )
                .unwrap();
            }
            let (stream, peer) = UnixStream::pair().unwrap();
            let startup = admit(&root, &did, stream).unwrap();
            let mut command = home_command(&base, peer, PROBE);
            if !control && !pending && std::env::var_os(RESTORE).is_some() {
                command.env(RESTORE, "1");
            }
            let child = command
                .env("ELASTOS_CARRIER_NETWORK", "direct")
                .env("ELASTOS_CARRIER_MDNS", "0")
                .spawn()
                .unwrap();
            drop(command);
            let pid = child.id();
            let registry = Arc::new(ProviderRegistry::new());
            if control {
                LegacyRuntime::serve_subscription(startup, registry.clone()).await;
            } else {
                let fixture = Fixture {
                    registry: registry.clone(),
                    pending,
                    fail_shutdown: false,
                };
                timeout(
                    LIMIT,
                    FIXTURE.scope(fixture, startup.serve_subscription(registry.clone())),
                )
                .await
                .unwrap();
            }
            wait_child(child);
            check_retired(registry).await;
            let runtime_service = OBSERVED.take();
            if let Some((report, receiver)) = &runtime_service {
                assert!(receiver.has_changed().is_err());
                assert_eq!(report.owner, std::process::id());
                assert_eq!(report.signer_did, did);
                let received: (String, Vec<bool>) =
                    serde_json::from_slice(&fs::read(base.join("received")).unwrap()).unwrap();
                assert_eq!(received, (did.clone(), report.changes.clone()));
                check_change_and_release(report, pending).await;
            }
            let home_service = base.join("home-service");
            let report = if home_service.exists() {
                let report: Observation =
                    serde_json::from_slice(&fs::read(home_service).unwrap()).unwrap();
                assert_eq!(report.owner, pid);
                assert_eq!(report.signer_did, local);
                check_change_and_release(&report, control && pending).await;
                report
            } else {
                runtime_service.expect("missing subscription owner").0
            };
            let expected = if control {
                (pid, local)
            } else {
                (std::process::id(), did)
            };
            assert_eq!(
                (report.owner, &report.signer_did),
                (expected.0, &expected.1),
                "wrong owner of collaboration signer and endpoint: {report:?}"
            );
        }
    }

    async fn check_change_and_release(report: &Observation, pending: bool) {
        assert_eq!(report.changes, [false]);
        if pending {
            assert!(report.endpoint.is_none());
        } else {
            let addr = report
                .endpoint
                .expect("configured service has a live endpoint");
            assert!(addr.ip().is_loopback());
            assert_ne!(addr.port(), 0);
            carrier::wait_for_release(addr).await;
        }
    }

    async fn check_retired(registry: Arc<ProviderRegistry>) {
        assert!(!registry.carrier_invoker_registered().await);
        assert!(registry.schemes().await.is_empty());
        assert!(registry.sub_provider_schemes().await.is_empty());
        for route in [
            "collaboration.history",
            "collaboration.shared",
            "collaboration.link.status",
        ] {
            assert!(
                !registry
                    .has_runtime_provider_target_registration(route)
                    .await
            );
        }
        let retired = Arc::downgrade(&registry);
        drop(registry);
        assert!(retired.upgrade().is_none());
    }

    // Managed adapters and additional event-stream checks.
    impl ManagedStartup {
        async fn serve_subscription(self, registry: Arc<ProviderRegistry>) {
            self.serve_carrier(registry, None, fixture_capabilities())
                .await
                .unwrap();
        }
    }

    impl Endpoint {
        async fn receive_subscription(self) {
            let mut subscription = timeout(LIMIT, self.follow_collaboration(HOME))
                .await
                .unwrap()
                .unwrap();
            let (did, joined, browser_exit) = subscription.snapshot().await.unwrap();
            assert!(joined);
            assert_eq!(browser_exit, !Path::new("pending").exists());
            let change = timeout(LIMIT, subscription.next()).await.unwrap().unwrap();
            assert!(timeout(Duration::from_millis(100), subscription.next())
                .await
                .is_err());
            fs::write(
                "received",
                serde_json::to_vec(&(did, vec![change])).unwrap(),
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn collaboration_owns_subscriptions_on_user_only_gossip() {
        if carrier::in_direct_runtime(
            module_path!(),
            "collaboration_owns_subscriptions_on_user_only_gossip",
        ) {
            restart(false, false).await;
        }
    }

    #[tokio::test]
    async fn disconnect_and_restart_deliver_one_change_per_generation() {
        restart(true, true).await;
    }

    #[tokio::test]
    async fn withdrawal_failure_preserves_shutdown_error_and_successful_delivery() {
        // The first generation fails shutdown. The second delivers and closes cleanly.
        FAIL_WITHDRAWAL.scope((), restart(true, true)).await;
    }

    #[tokio::test]
    async fn collaboration_shutdown_error_releases_the_listener_for_restart() {
        if carrier::in_direct_runtime(
            module_path!(),
            "collaboration_shutdown_error_releases_the_listener_for_restart",
        ) {
            restart(false, true).await;
        }
    }

    async fn restart(pending: bool, inject_failure: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let root = path.as_path();
        let did = configure(root).await;
        let mut restart_addr = None;
        for number in [1, 2] {
            let generation = NonZeroU64::new(number).unwrap();
            let home = Peer { generation, ..HOME };
            let runtime = Peer {
                generation,
                ..RUNTIME
            };
            let (stream, other) = UnixStream::pair().unwrap();
            let startup = ManagedStartup::admit(
                VerifiedInstall {
                    id: runtime.install,
                    root,
                    did: &did,
                },
                generation,
                Role::Runtime,
                Endpoint { peer: home, stream },
            )
            .unwrap();
            let client = Endpoint {
                peer: runtime,
                stream: other,
            };
            let registry = Arc::new(ProviderRegistry::new());
            let fail_shutdown = inject_failure && number == 1;
            let fixture = Fixture {
                registry: registry.clone(),
                pending,
                fail_shutdown,
            };
            let receive = async {
                let mut events = client.follow_collaboration(home).await?;
                let (identity, joined, browser_exit) = events.snapshot().await?;
                assert_eq!(identity, did);
                assert_eq!(joined, number == 1);
                assert_eq!(browser_exit, !pending);
                assert_eq!(events.next().await.unwrap(), number == 2);
                assert!(timeout(Duration::from_millis(100), events.next())
                    .await
                    .is_err());
                drop(events);
                Ok::<(), anyhow::Error>(())
            };
            let (served, received) = timeout(LIMIT, async {
                tokio::join!(
                    FIXTURE.scope(
                        fixture,
                        startup.serve_carrier(registry.clone(), None, fixture_capabilities())
                    ),
                    receive
                )
            })
            .await
            .unwrap();
            if fail_shutdown {
                let error = served.unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "collaboration worker failed during shutdown",
                    "{error:#}"
                );
                assert!(error
                    .downcast_ref::<tokio::task::JoinError>()
                    .is_some_and(tokio::task::JoinError::is_cancelled));
            } else {
                served.unwrap();
            }
            received.unwrap();
            check_retired(registry).await;
            let (report, receiver) = OBSERVED.take().unwrap();
            assert_eq!(report.owner, std::process::id());
            assert_eq!(report.signer_did, did);
            assert_eq!(report.changes, [number == 2]);
            assert!(receiver.has_changed().is_err());
            assert_eq!(report.endpoint.is_none(), pending);
            if let Some(addr) = report.endpoint {
                carrier::wait_for_release(addr).await;
                if number == 1 {
                    restart_addr = Some(addr);
                    fs::write(
                        root.join("config.toml"),
                        format!("carrier_bind_addr = '{addr}'"),
                    )
                    .unwrap();
                } else {
                    assert_eq!(Some(addr), restart_addr, "restart changed the listener");
                }
            }
        }
    }
}
