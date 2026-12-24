//! The app worker of this checkout. An installed Home starts every app in it.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::{fs, sync::OnceLock};

#[path = "write_from_child.rs"]
mod write_from_child;
pub(crate) use write_from_child::write_from_child;

pub const WORKER: &str = "elastos-component-worker";

/// A server-only test run builds it here.
pub fn worker_binary() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        // The server's own tests build another worker to the same path.
        let lock = std::env::current_exe().unwrap();
        let lock = fs::File::create(lock.with_file_name("worker-build.lock")).unwrap();
        lock.lock().unwrap();
        let built = Command::new(env!("CARGO"))
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args(["build", "--locked", "--offline", "-p", WORKER])
            .arg("--message-format=json")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&built.stderr);
        assert!(built.status.success(), "{said}");
        let path = String::from_utf8(built.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|row| row["executable"].as_str().map(str::to_owned))
            .unwrap();
        fs::read(path).unwrap()
    })
}

/// Puts the worker where setup puts it in the Home at `data`. Returns its row in
/// the Home's list of components.
pub fn install_binary(data: &Path) -> serde_json::Value {
    let worker = data.join("bin").join(WORKER);
    fs::create_dir_all(worker.parent().unwrap()).unwrap();
    fs::set_permissions(worker.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    write_from_child(&worker, worker_binary(), 0o700);
    use sha2::{Digest, Sha256};
    let checksum = format!("sha256:{:x}", Sha256::digest(worker_binary()));
    let path = format!("bin/{WORKER}");
    let platform = elastos_server::setup::detect_platform();
    serde_json::json!({"install_path": path, "platforms": {
        (platform): {"checksum": checksum, "install_path": path}}})
}
