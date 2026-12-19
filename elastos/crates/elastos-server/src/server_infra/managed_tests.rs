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
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", probe, "--nocapture"])
        .env_clear()
        .env("HOME", home_dir)
        .env("XDG_DATA_HOME", home_dir)
        .env("ELASTOS_TEST_MANAGED_HOME", "1")
        .current_dir(home_dir)
        .stdin(Stdio::from(OwnedFd::from(home)))
        .spawn()
        .unwrap();
    children.push(child.id());
    let served = startup.serve_identity();
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            served.unwrap();
            assert!(status.success());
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
