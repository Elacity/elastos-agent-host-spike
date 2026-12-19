//! Runtime owns a disposable installation. Only the Home end of the
//! socket pair crosses exec. The child has its own empty Home directory.
use super::managed::{Endpoint, ManagedStartup, VerifiedInstall};
use elastos_server::managed::{AdmittedIdentity, Peer, Role};
use std::fs;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROBE: &str = "server_infra::managed_tests::home_identity_probe";
const OWNER_PROBE: &str = "server_infra::managed_tests::home_owner_probe";
const LIMIT: Duration = Duration::from_secs(10);

const RUNTIME: Peer = Peer {
    install: NonZeroU64::MIN,
    generation: NonZeroU64::MIN,
    role: Role::Runtime,
};
const HOME: Peer = Peer {
    role: Role::Home,
    ..RUNTIME
};

fn admit(root: &Path, expected: &str, stream: UnixStream) -> anyhow::Result<ManagedStartup> {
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
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.env_clear();
    // The falsifier keeps both Runtime passes and restores Home's old read.
    if probe == PREPARE_PROBE && std::env::var_os("ELASTOS_TEST_RESTORE_HOME_PREPARE").is_none() {
        command.env("ELASTOS_TEST_RUNTIME_PREPARE", "1");
    }
    let mut child = command
        .args(["--exact", probe, "--nocapture"])
        .env("HOME", home_dir)
        .env("XDG_DATA_HOME", home_dir)
        .env("ELASTOS_TEST_MANAGED_HOME", "1")
        .current_dir(home_dir)
        .stdin(Stdio::from(OwnedFd::from(home)))
        .spawn()
        .unwrap();
    children.push(child.id());
    let served = if probe == PREPARE_PROBE {
        // A legacy read on the readable install would produce the same marker.
        crate::localhost_file_migration::take_legacy_prepare_key_reads();
        startup
            .prepare("fixture")
            .and_then(|prepared| check_second_prepare(root, || prepared.serve_identity()))
            .map(Some)
    } else {
        startup.serve_identity().map(|()| None)
    };
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let prepared = served.unwrap();
            assert!(status.success());
            if let Some((_host, plan)) = prepared {
                assert_eq!(
                    crate::localhost_file_migration::take_legacy_prepare_key_reads(),
                    0,
                    "managed prepare read identity/device.key through the Home loader"
                );
                assert!(matches!(
                    plan,
                    Some(crate::localhost_file_migration::MarkerPlan::Write)
                ));
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("Home did not finish");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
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
    assert!(matches!(marker, Some(MarkerPlan::Write)));
    assert!(root.join(MARKER).is_file());
    assert_eq!(local_apps_refusal(root), None);
    drop(host);

    let (next, _home) = request_startup(root, &did);
    let (_host, marker) = next.prepare("fixture").unwrap().serve_identity().unwrap();
    assert!(matches!(marker, Some(MarkerPlan::Keep)));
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
    assert!(matches!(plan, Some(MarkerPlan::Write)));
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
