//! The `elastos` binary exits 1 when an installed Home hits a low-space fault.
//!
//! `CARGO_BIN_EXE_elastos` is that binary. `main` in `src/main.rs` returns
//! `anyhow::Result`, and the runtime prints the error on stderr and exits 1.
//! `ELASTOS_HOME_LOW_SPACE_FAULT` returns ENOSPC from the same bootstrap,
//! prepare, and receipt steps the in-crate tests inject.

#![cfg(unix)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

const COMPONENTS: &str =
    r#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#;
const FAULT_ENV: &str = "ELASTOS_HOME_LOW_SPACE_FAULT";

struct StopChild(Option<Child>);

impl Drop for StopChild {
    fn drop(&mut self) {
        let Some(child) = self.0.as_mut() else {
            return;
        };
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        let pid = child.id() as i32;
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn home_data(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library/Application Support/elastos")
    }
    #[cfg(not(target_os = "macos"))]
    {
        home.join(".local/share/elastos")
    }
}

fn mkdir_private(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn write_private(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
}

fn sha256_file(path: &Path) -> (String, u64, [u8; 32]) {
    let mut file = File::open(path).unwrap();
    let mut hasher = Sha256::new();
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
    let digest: [u8; 32] = hasher.finalize().into();
    (hex::encode(digest), size, digest)
}

fn raw_cid(hash: &[u8]) -> String {
    let multihash = cid::multihash::Multihash::<64>::wrap(0x12, hash).unwrap();
    cid::Cid::new_v1(0x55, multihash).to_string()
}

fn signed(
    key: &elastos_runtime::signature::SigningKey,
    domain: &str,
    payload: &serde_json::Value,
) -> Vec<u8> {
    let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
        key,
        domain,
        &serde_json::to_vec(payload).unwrap(),
    );
    serde_json::to_vec(&serde_json::json!({
        "payload": payload,
        "signature": signature,
        "signer_did": signer_did,
    }))
    .unwrap()
}

fn publish_installed_home(data: &Path, binary: &Path) {
    let (binary_sha, binary_size, binary_hash) = sha256_file(binary);
    let components = COMPONENTS.as_bytes();
    let components_hash: [u8; 32] = Sha256::digest(components).into();
    let platform = elastos_server::update::detect_release_platform();
    let key = elastos_runtime::signature::SigningKey::from_bytes(&[43; 32]);
    let signer_did = elastos_server::crypto::encode_signing_key_did(&key);
    let release_payload = serde_json::json!({
        "schema": "elastos.release/v1",
        "version": "0.7.0",
        "channel": "stable",
        "platforms": {
            platform: {
                "binary": {
                    "cid": raw_cid(&binary_hash),
                    "sha256": binary_sha,
                    "size": binary_size,
                },
                "components": {
                    "cid": raw_cid(&components_hash),
                    "sha256": hex::encode(components_hash),
                    "size": components.len() as u64,
                },
            }
        },
        "capsule_records": [],
        "capsule_records_v2": [],
    });
    let release = signed(&key, "elastos.release.v1", &release_payload);
    let release_hash: [u8; 32] = Sha256::digest(&release).into();
    let head_payload = serde_json::json!({
        "schema": "elastos.release.head/v1",
        "version": "0.7.0",
        "channel": "stable",
        "latest_release_cid": raw_cid(&release_hash),
        "release_sha256": hex::encode(release_hash),
    });
    let head = signed(&key, "elastos.release.head.v1", &head_payload);
    let head_hash: [u8; 32] = Sha256::digest(&head).into();
    let source = elastos_server::sources::TrustedSource {
        name: "installed-low-space".into(),
        publisher_dids: vec![signer_did],
        channel: "stable".into(),
        discovery_uri: String::new(),
        connect_ticket: String::new(),
        gateways: Vec::new(),
        install_path: binary.to_str().unwrap().to_owned(),
        installed_version: "0.7.0".into(),
        head_cid: raw_cid(&head_hash),
        publisher_node_id: String::new(),
        ipns_name: String::new(),
    };
    let config = elastos_server::sources::TrustedSourcesConfig {
        schema: "elastos.trusted-sources/v1".into(),
        default_source: source.name.clone(),
        sources: vec![source],
    };
    mkdir_private(data);
    write_private(&data.join("components.json"), components);
    elastos_server::sources::save_trusted_sources(data, &config).unwrap();
    mkdir_private(&data.join("installation"));
    write_private(
        &elastos_common::localhost::installation_release_head_path(data),
        &head,
    );
    write_private(
        &elastos_common::localhost::installation_release_manifest_path(data),
        &release,
    );
}

fn run_home(binary: &Path, home: &Path, step: &str, no_open: bool) -> std::process::Output {
    let mut args = vec!["home", "--browser"];
    if no_open {
        args.push("--no-open");
    }
    let mut child = Command::new(binary)
        .args(&args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("TMPDIR", home)
        .env(FAULT_ENV, step)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stdout_thread = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        stdout.read_to_end(&mut buffer).unwrap();
        buffer
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        stderr.read_to_end(&mut buffer).unwrap();
        buffer
    });
    let mut child = StopChild(Some(child));
    let deadline = Instant::now() + Duration::from_secs(180);
    let status = loop {
        if let Some(status) = child.0.as_mut().unwrap().try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            drop(child);
            let stderr = String::from_utf8_lossy(&stderr_thread.join().unwrap()).into_owned();
            panic!("{step}, no_open={no_open}: still running after 180s\n{stderr}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    child.0.take();
    std::process::Output {
        status,
        stdout: stdout_thread.join().unwrap(),
        stderr: stderr_thread.join().unwrap(),
    }
}

#[test]
fn binary_exits_nonzero_for_each_low_space_fault() {
    let source = fs::canonicalize(env!("CARGO_BIN_EXE_elastos")).unwrap();
    // Cargo on Linux hard-links the uplifted debug binary, so that file
    // has two names. Installed admission accepts a binary with one link.
    // This copy is that binary, and it is the process the six faults run.
    let binary_dir = tempfile::tempdir().unwrap();
    let binary = binary_dir.path().join("elastos");
    fs::copy(&source, &binary).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let binary = fs::canonicalize(&binary).unwrap();
    let metadata = fs::symlink_metadata(&binary).unwrap();
    assert!(
        metadata.is_file() && metadata.mode() & 0o7022 == 0,
        "elastos binary {} must be a regular file without group or world write",
        binary.display()
    );
    for step in ["bootstrap", "prepare", "receipt"] {
        for no_open in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            fs::create_dir(&home).unwrap();
            publish_installed_home(&home_data(&home), &binary);
            let output = run_home(&binary, &home, step, no_open);
            let status = output.status.code();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8(output.stderr).unwrap();
            let quiet = if no_open { " --no-open" } else { "" };
            let guidance =
                format!("Free some disk space and run `elastos home --browser{quiet}` again.");
            assert_eq!(
                status,
                Some(1),
                "{step}, no_open={no_open}: stdout {stdout}\n{stderr}"
            );
            assert!(
                stderr.contains(&guidance),
                "{step}, no_open={no_open}: {stderr}"
            );
        }
    }
}

#[cfg(feature = "passphrase-unlock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn installed_security_commands_control_the_running_home() -> anyhow::Result<()> {
    use elastos_server::{auth, HomeKeyVault};
    let fixture = tempfile::tempdir()?;
    let home = fixture.path();
    let data = home_data(home);
    let binary = home.join("elastos");
    fs::copy(env!("CARGO_BIN_EXE_elastos"), &binary)?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
    publish_installed_home(&data, &binary);
    elastos_identity::load_or_create_did(&data)?;
    let legacy = data.join("ElastOS/System/Auth/recovery-archive.key");
    fs::create_dir_all(legacy.parent().unwrap())?;
    write_private(&legacy, &[7; 32]);
    elastos_server::gateway_cmd::verify_ready_after_prepare(&data)?;
    let dir = data.clone();
    let server = tokio::spawn(async move {
        elastos_server::api::gateway::start_gateway_server(
            "127.0.0.1:0",
            None,
            Some(Default::default()),
            None,
            None,
            dir.join("cache"),
            dir,
        )
        .await
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while !data.join("gateway-runtime-coords.json").is_file() {
        if server.is_finished() {
            server.await??;
            anyhow::bail!("gateway stopped before publishing coordinates");
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cli = |action: &str, input: &[u8]| -> anyhow::Result<String> {
        let mut child = Command::new(&binary)
            .args(["security", action])
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(input)?;
        let result = child.wait_with_output()?;
        anyhow::ensure!(
            result.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(String::from_utf8(result.stdout)?)
    };
    assert!(cli("status", b"")?.contains("is locked"));
    assert!(auth::load_or_create_recovery_archive_key(&data).is_err());
    let phrase = b"isolated Home passphrase\n";
    cli("unlock", phrase)?;
    assert!(
        HomeKeyVault::is_unlocked(&data),
        "CLI exited but the gateway stayed locked"
    );
    assert!(*auth::load_or_create_recovery_archive_key(&data)? == [7; 32]);
    assert!(!legacy.exists() && legacy.with_extension("key.enc").is_file());
    assert!(cli("status", b"")?.contains("is unlocked"));
    cli("lock", b"")?;
    assert!(auth::load_or_create_recovery_archive_key(&data).is_err());
    assert!(cli("unlock", b"incorrect passphrase\n").is_err());
    assert!(!HomeKeyVault::is_unlocked(&data));
    cli("wrap-keys", phrase)?;
    assert!(HomeKeyVault::is_unlocked(&data));
    cli("lock", b"")?;
    server.abort();
    let _ = server.await;
    assert!(cli("status", b"").is_err());
    Ok(())
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn security_rejects_a_stopped_home() {
    let dir = tempfile::tempdir().unwrap();
    for action in ["status", "lock", "unlock", "wrap-keys"] {
        let output = Command::new(env!("CARGO_BIN_EXE_elastos"))
            .args(["security", action])
            .env_clear()
            .env("HOME", dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "{action} reported success without a gateway"
        );
    }
}
