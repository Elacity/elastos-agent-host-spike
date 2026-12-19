#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::path::{Path, PathBuf};
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::process::{Command, Stdio};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use serde_json::{json, Value};

fn main() {
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        eprintln!("browser vm joined launch gate requires darwin arm64");
        std::process::exit(1);
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        joined_browser_vm_launch();
        println!("joined browser vm launch: ok");
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn joined_browser_vm_launch() {
    // The gateway reads these before the parser and supervisor clear them.
    for key in [
        "ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG",
        "ELASTOS_BROWSER_VM_ROOTFS",
        "ELASTOS_BROWSER_VM_ROOTFS_MANIFEST",
        "ELASTOS_BROWSER_VM_KERNEL",
        "ELASTOS_BROWSER_VM_INITRD",
        "ELASTOS_BROWSER_VM_INITRAMFS",
        "ELASTOS_BROWSER_VM_STATE_DIR",
        "ELASTOS_BROWSER_VM_BOOT_ARGS",
    ] {
        std::env::remove_var(key);
    }
    let adapter = required_bin("ELASTOS_TEST_ADAPTER_BIN");
    let parser = required_bin("ELASTOS_TEST_VZ_PARSER");
    let supervisor = required_bin("ELASTOS_TEST_VZ_SUPERVISOR");
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let data = root.path().join("data");
    let out = root.path().join("joined.json");
    std::fs::create_dir_all(&data).unwrap();
    std::env::set_var("ELASTOS_TEST_JOINED_DATA", &data);
    std::env::set_var("ELASTOS_TEST_JOINED_OUT", &out);
    let _keepalive =
        elastos_server::api::gateway::browser_vm_joined_launch::joined_gateway_launch_requests();
    let captured: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../scripts/browser-vm-image-launch.integration.mjs");
    for side in ["remote", "local"] {
        let request = &captured[side];
        let response = forward(&adapter, &script, &parser, &supervisor, &data, request);
        assert_eq!(response["code"], "image_preflight_checked", "{response}");
        let message: Value = serde_json::from_str(response["message"].as_str().unwrap()).unwrap();
        assert_eq!(message["kernel_sha256"], request["kernel_sha256"]);
        assert_eq!(message["initrd_sha256"], request["initrd_sha256"]);
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn required_bin(name: &str) -> PathBuf {
    let value = std::env::var(name).unwrap_or_else(|_| panic!("{name} is required"));
    let path = PathBuf::from(&value);
    assert!(path.is_file(), "{name} is not a file: {value}");
    path
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn forward(
    adapter: &Path,
    script: &Path,
    parser: &Path,
    supervisor: &Path,
    data: &Path,
    request: &Value,
) -> Value {
    let init = json!({
        "op": "init",
        "config": {"adapters": [{
            "id": "browser-vm-joined",
            "kind": "chromium_microvm",
            "network_mode": "runtime_net_only",
            "display_modes": ["webrtc_remote_display"],
            "supervisor": {
                "program": "/usr/bin/env",
                "timeout_ms": 180000,
                "args": ["node", script, parser, supervisor, data]
            }
        }]}
    });
    let mut child = Command::new(adapter)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    use std::io::Write;
    writeln!(stdin, "{init}").unwrap();
    writeln!(stdin, "{request}").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<Value> = stdout
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    lines[1].clone()
}
