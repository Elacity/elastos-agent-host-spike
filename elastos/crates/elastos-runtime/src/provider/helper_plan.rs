//! Declarative confinement for a Runtime-owned helper process.
use super::{
    checked_executable::CheckedExecutable, child, os_entry, rights_table::RuntimeProviderId,
};
use std::{
    os::fd::{FromRawFd, OwnedFd},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkPolicy {
    None,
    LoopbackOnly,
    Outbound,
}

#[derive(Clone, Debug)]
pub struct HelperPlan {
    pub read_only: Vec<PathBuf>,
    pub read_write: Vec<PathBuf>,
    pub sockets: Vec<PathBuf>,
    pub network: NetworkPolicy,
    pub env: Vec<(String, String)>,
    pub tty: bool,
}

pub fn start(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<child::Child, String> {
    admit_plan(plan, executable)?;
    child::start(child::ChildSpec {
        model: None,
        engine: None,
        root: checked_root(plan)?,
        provider: RuntimeProviderId::Worker,
        admitted: admission()?,
        executable: executable.duplicate(),
        args: Vec::new(),
        stdio: open_stdio(plan.tty)?,
        helper: Some(plan),
    })
}

fn admission() -> Result<super::rights::AdmittedRights, String> {
    let authority = serde_json::from_value(serde_json::json!({
        "reason": "runtime grant",
        "capabilities": [],
        "audit_events": [],
        "rights": []
    }))
    .map_err(|error| error.to_string())?;
    // An empty Worker grant hides the unsupported-OS refusal. This Did grant
    // only opens that gate. The helper profile comes from the plan.
    super::rights::check_rights_against_runtime_templates(
        RuntimeProviderId::Did,
        &authority,
        super::rights_table::RIGHTS,
    )
}

fn checked_root(plan: &HelperPlan) -> Result<os_entry::CheckedDirectory<'_>, String> {
    use std::os::unix::fs::MetadataExt;
    let path = plan
        .read_write
        .first()
        .or(plan.read_only.first())
        .ok_or("helper start refused: no directory")?;
    let meta = std::fs::metadata(path).map_err(|error| error.to_string())?;
    Ok(os_entry::CheckedDirectory {
        path,
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

fn open_stdio(tty: bool) -> Result<os_entry::ChildStdio, String> {
    let (stdin, to_child, stdout) = if tty {
        (dup_fd(0)?, null_fd()?, dup_fd(1)?)
    } else {
        let (stdin, to_child) = pipe()?;
        (stdin, to_child, null_fd()?)
    };
    Ok(os_entry::ChildStdio {
        stdin,
        stdout,
        to_child,
        from_child: null_fd()?,
    })
}

fn pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut pair = [-1; 2];
    if unsafe { libc::pipe(pair.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) })
}

fn dup_fd(fd: i32) -> Result<OwnedFd, String> {
    let duped = unsafe { libc::dup(fd) };
    if duped < 0 {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(duped) })
    }
}

fn null_fd() -> Result<OwnedFd, String> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .map(OwnedFd::from)
        .map_err(|error| error.to_string())
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
fn admit_plan(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<(), String> {
    plan.check(
        executable
            .home_data_dir()
            .map_err(|_| "helper start refused: data directory unavailable".to_string())?,
    )
}

#[cfg(not(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
)))]
fn admit_plan(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<(), String> {
    let _ = (plan, executable);
    Ok(())
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
impl HelperPlan {
    pub fn check(&self, data_dir: &Path) -> Result<(), String> {
        let data = std::fs::canonicalize(data_dir).map_err(|error| error.to_string())?;
        let mut writes = Vec::new();
        for path in &self.read_write {
            writes.push(require_dir(path, &data)?);
        }
        for path in &self.read_only {
            require_grant(path, &data)?;
        }
        for socket in &self.sockets {
            if !socket.is_absolute() {
                return Err("helper start refused: socket path is not absolute".into());
            }
            if socket.as_os_str().len() >= 104 {
                return Err("helper start refused: socket path is too long".into());
            }
            let parent = socket
                .parent()
                .ok_or("helper start refused: socket path has no directory")?;
            let parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
            if super::path_allow::reaches_device_key(&data, &parent) {
                return Err("helper start refused: socket path reaches identity/device.key".into());
            }
            if !writes.iter().any(|dir| dir == &parent) {
                return Err("helper start refused: socket directory is not granted".into());
            }
        }
        for (key, value) in &self.env {
            if key.is_empty()
                || key.bytes().any(|byte| byte == b'=' || byte == 0)
                || value.bytes().any(|byte| byte == 0)
            {
                return Err("helper start refused: environment entry is invalid".into());
            }
        }
        Ok(())
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
fn require_dir(path: &Path, data: &Path) -> Result<PathBuf, String> {
    let canonical = require_grant(path, data)?;
    if !canonical.is_dir() {
        return Err("helper start refused: path is not a directory".into());
    }
    Ok(canonical)
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
fn require_grant(path: &Path, data: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("helper start refused: path is not absolute".into());
    }
    let meta = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("helper start refused: path is a symlink".into());
    }
    let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
    if super::path_allow::reaches_device_key(data, &canonical) {
        return Err("helper start refused: path reaches identity/device.key".into());
    }
    Ok(canonical)
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn seatbelt(plan: &HelperPlan, binary: &Path) -> Result<String, String> {
    let binary = lit(&std::fs::canonicalize(binary).map_err(|error| error.to_string())?)?;
    let mut lines: Vec<String> = super::macos_profile::HEAD
        .iter()
        .map(|line| (*line).to_string())
        .collect();
    match plan.network {
        NetworkPolicy::None => {}
        NetworkPolicy::LoopbackOnly => {
            lines.push("(allow network* (remote ip \"localhost:*\"))".to_string());
        }
        NetworkPolicy::Outbound => {
            for line in &mut lines {
                if line == "(deny network*)" {
                    *line = "(allow network*)".to_string();
                    break;
                }
            }
        }
    }
    lines.push(format!("(allow process-exec (literal \"{binary}\"))"));
    lines.push(format!(
        "(allow file-read* file-map-executable (literal \"{binary}\") (subpath \"/usr/lib\") (subpath \"/System/Library\"))"
    ));
    lines.push("(allow file-read-data (literal \"/\"))".to_string());
    lines.push("(allow sysctl-read)".to_string());
    let mut ancestors = Vec::new();
    for (path, write) in plan
        .read_write
        .iter()
        .map(|path| (path, true))
        .chain(plan.read_only.iter().map(|path| (path, false)))
    {
        let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
        let text = lit(&canonical)?;
        let rights = if write {
            "file-read* file-write*"
        } else {
            "file-read*"
        };
        let form = if canonical.is_dir() {
            "subpath"
        } else {
            "literal"
        };
        lines.push(format!("(allow {rights} ({form} \"{text}\"))"));
        push_ancestors(&canonical, &mut ancestors);
    }
    push_ancestors(Path::new(&binary), &mut ancestors);
    for socket in &plan.sockets {
        let text = lit(socket)?;
        lines.push(format!(
            "(allow network-bind network-inbound network-outbound (local unix-socket (literal \"{text}\")))"
        ));
        if let Some(parent) = socket.parent() {
            push_ancestors(parent, &mut ancestors);
        }
    }
    for path in &ancestors {
        lines.push(format!(
            "(allow file-read-metadata (literal \"{}\"))",
            lit(path)?
        ));
    }
    lines.push(String::new());
    Ok(lines.join("\n"))
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn push_ancestors(path: &Path, ancestors: &mut Vec<PathBuf>) {
    let mut current = path.parent();
    while let Some(path) = current {
        if path == Path::new("/") {
            break;
        }
        if !ancestors.iter().any(|seen| seen == path) {
            ancestors.push(path.to_path_buf());
        }
        current = path.parent();
    }
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
fn lit(path: &Path) -> Result<String, String> {
    let text = path
        .to_str()
        .filter(|text| {
            !text
                .chars()
                .any(|c| matches!(c, '"' | '\\' | '\n' | '\r' | '\0'))
        })
        .ok_or("helper start refused: path is not representable")?;
    Ok(text.to_string())
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod tests {
    use super::*;

    #[test]
    fn helper_plan_refuses_a_grant_that_reaches_the_device_key() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"canary-secret").unwrap();
        let error = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![data.clone()],
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        }
        .check(&data)
        .unwrap_err();
        assert!(error.contains("identity/device.key"), "{error}");
    }
}
