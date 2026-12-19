//! Declarative confinement for a Runtime-owned helper process.
use super::{
    checked_executable::CheckedExecutable, child, os_entry, rights_table::RuntimeProviderId,
};
use std::{
    os::fd::{FromRawFd, OwnedFd},
    path::PathBuf,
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

/// Validated helper grants. Held descriptors pin the checked inodes until spawn.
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
pub(super) struct AdmittedHelper {
    grants: Vec<HeldGrant>,
    sockets: Vec<PathBuf>,
    pub(super) network: NetworkPolicy,
    pub(super) env: Vec<(String, String)>,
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
pub(super) struct AdmittedHelper;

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
struct HeldGrant {
    path: PathBuf,
    write: bool,
    is_dir: bool,
    dev: u64,
    ino: u64,
    hold: OwnedFd,
}

pub fn start(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<child::Child, String> {
    let admitted = admit_plan(plan, executable)?;
    child::start(child::ChildSpec {
        model: None,
        engine: None,
        root: checked_root(plan)?,
        provider: RuntimeProviderId::Worker,
        admitted: admission()?,
        executable: executable.duplicate(),
        args: Vec::new(),
        stdio: open_stdio(plan.tty)?,
        helper: Some(admitted),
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

fn checked_root(plan: &HelperPlan) -> Result<Option<os_entry::CheckedDirectory<'_>>, String> {
    use std::os::unix::fs::MetadataExt;
    let Some(path) = plan.read_write.first().or(plan.read_only.first()) else {
        return Ok(None);
    };
    let meta = std::fs::metadata(path).map_err(|error| error.to_string())?;
    Ok(Some(os_entry::CheckedDirectory {
        path,
        dev: meta.dev(),
        ino: meta.ino(),
    }))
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
    for fd in pair {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            let error = std::io::Error::last_os_error().to_string();
            unsafe {
                libc::close(pair[0]);
                libc::close(pair[1]);
            }
            return Err(error);
        }
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) })
}

fn dup_fd(fd: i32) -> Result<OwnedFd, String> {
    let duped = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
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
fn admit_plan(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<AdmittedHelper, String> {
    plan.admit(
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
fn admit_plan(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<AdmittedHelper, String> {
    let _ = (plan, executable);
    Ok(AdmittedHelper)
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
    pub fn check(&self, data_dir: &std::path::Path) -> Result<(), String> {
        self.admit(data_dir).map(|_| ())
    }

    pub(super) fn admit(&self, data_dir: &std::path::Path) -> Result<AdmittedHelper, String> {
        let data = std::fs::canonicalize(data_dir).map_err(|error| error.to_string())?;
        let mut grants = Vec::new();
        for path in &self.read_write {
            grants.push(hold_grant(path, &data, true)?);
        }
        for path in &self.read_only {
            grants.push(hold_grant(path, &data, false)?);
        }
        let mut sockets = Vec::new();
        for socket in &self.sockets {
            sockets.push(require_socket(socket, &data, &grants)?);
        }
        for (key, value) in &self.env {
            if key.is_empty()
                || key.bytes().any(|byte| byte == b'=' || byte == 0)
                || value.bytes().any(|byte| byte == 0)
            {
                return Err("helper start refused: environment entry is invalid".into());
            }
        }
        Ok(AdmittedHelper {
            grants,
            sockets,
            network: self.network,
            env: self.env.clone(),
        })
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
fn hold_grant(
    path: &std::path::Path,
    data: &std::path::Path,
    write: bool,
) -> Result<HeldGrant, String> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    if !path.is_absolute() {
        return Err("helper start refused: path is not absolute".into());
    }
    let meta = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("helper start refused: path is a symlink".into());
    }
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err("helper start refused: path is not owned by the current user".into());
    }
    let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
    if super::path_allow::reaches_device_key(data, &canonical) {
        return Err("helper start refused: path reaches identity/device.key".into());
    }
    let is_dir = meta.is_dir();
    if write && !is_dir {
        return Err("helper start refused: path is not a directory".into());
    }
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "helper start refused: path contains NUL".to_string())?;
    let hold = if is_dir {
        super::root_pin::hold_directory(&c_path).map_err(|errno| {
            format!("helper start refused: path could not be held open (errno {errno})")
        })?
    } else {
        #[cfg(target_os = "linux")]
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW;
        #[cfg(not(target_os = "linux"))]
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW;
        let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        unsafe { OwnedFd::from_raw_fd(fd) }
    };
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(hold.as_raw_fd(), info.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let info = unsafe { info.assume_init() };
    #[cfg(target_os = "linux")]
    let held_dev = info.st_dev;
    #[cfg(not(target_os = "linux"))]
    let held_dev = info.st_dev as u64;
    if held_dev != meta.dev() || info.st_ino != meta.ino() {
        return Err("helper start refused: path changed while it was checked".into());
    }
    Ok(HeldGrant {
        path: canonical,
        write,
        is_dir,
        dev: meta.dev(),
        ino: meta.ino(),
        hold,
    })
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
fn require_socket(
    socket: &std::path::Path,
    data: &std::path::Path,
    grants: &[HeldGrant],
) -> Result<PathBuf, String> {
    use std::ffi::OsStr;
    if !socket.is_absolute() {
        return Err("helper start refused: socket path is not absolute".into());
    }
    if socket.as_os_str().len() >= 104 {
        return Err("helper start refused: socket path is too long".into());
    }
    let name = socket
        .file_name()
        .filter(|name| !name.is_empty() && *name != OsStr::new(".") && *name != OsStr::new(".."))
        .ok_or("helper start refused: socket name is invalid")?;
    if name.as_encoded_bytes().contains(&b'/') {
        return Err("helper start refused: socket name is invalid".into());
    }
    let parent = socket
        .parent()
        .ok_or("helper start refused: socket path has no directory")?;
    let parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
    if super::path_allow::reaches_device_key(data, &parent) {
        return Err("helper start refused: socket path reaches identity/device.key".into());
    }
    if !grants
        .iter()
        .any(|grant| grant.write && grant.is_dir && grant.path == parent)
    {
        return Err("helper start refused: socket directory is not granted".into());
    }
    let full = parent.join(name);
    if full.as_os_str().len() >= 104 {
        return Err("helper start refused: socket path is too long".into());
    }
    if let Ok(meta) = std::fs::symlink_metadata(&full) {
        if meta.file_type().is_symlink() {
            return Err("helper start refused: socket path is a symlink".into());
        }
    }
    Ok(full)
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
impl AdmittedHelper {
    pub(super) fn confirm_pins(&self) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        for grant in &self.grants {
            let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
            if unsafe { libc::fstat(grant.hold.as_raw_fd(), info.as_mut_ptr()) } < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let info = unsafe { info.assume_init() };
            #[cfg(target_os = "linux")]
            let held_dev = info.st_dev;
            #[cfg(not(target_os = "linux"))]
            let held_dev = info.st_dev as u64;
            if held_dev != grant.dev || info.st_ino != grant.ino {
                return Err("helper start refused: granted path changed".into());
            }
        }
        // Keep network and env classified as live plan state for every OS arm.
        let _ = (self.network, self.env.len(), self.sockets.len());
        Ok(())
    }
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn seatbelt(plan: &AdmittedHelper, binary: &std::path::Path) -> Result<String, String> {
    use std::path::Path;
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
            // Keep (deny network*) from HEAD. Outbound is the measured chain set.
            lines.push(
                "(allow network-outbound (remote unix-socket (literal \"/private/var/run/mDNSResponder\")) (remote ip))"
                    .to_string(),
            );
            lines.push(
                "(allow file-read* (literal \"/var\") (literal \"/var/run/resolv.conf\"))"
                    .to_string(),
            );
        }
    }
    lines.push(format!("(allow process-exec (literal \"{binary}\"))"));
    lines.push(format!(
        "(allow file-read* file-map-executable (literal \"{binary}\") (subpath \"/usr/lib\") (subpath \"/System/Library\"))"
    ));
    lines.push("(allow file-read-data (literal \"/\"))".to_string());
    lines.push("(allow sysctl-read)".to_string());
    let mut ancestors = Vec::new();
    for grant in &plan.grants {
        let text = lit(&grant.path)?;
        let rights = if grant.write {
            "file-read* file-write*"
        } else {
            "file-read*"
        };
        let form = if grant.is_dir { "subpath" } else { "literal" };
        lines.push(format!("(allow {rights} ({form} \"{text}\"))"));
        push_ancestors(&grant.path, &mut ancestors);
    }
    push_ancestors(Path::new(&binary), &mut ancestors);
    for socket in &plan.sockets {
        let text = lit(socket)?;
        lines.push(format!(
            "(allow network-bind network-inbound (local unix-socket (literal \"{text}\")))"
        ));
        lines.push(format!(
            "(allow network-outbound (remote unix-socket (literal \"{text}\")))"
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
fn push_ancestors(path: &std::path::Path, ancestors: &mut Vec<PathBuf>) {
    use std::path::Path;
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
fn lit(path: &std::path::Path) -> Result<String, String> {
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
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    fn owned_temp() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        temp
    }

    #[test]
    fn helper_plan_refuses_a_grant_that_reaches_the_device_key() {
        let temp = owned_temp();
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

    #[test]
    fn helper_plan_refuses_socket_parent_escape() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw.clone()],
            sockets: vec![rw.join("..")],
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        }
        .check(&data)
        .unwrap_err();
        assert!(
            error.contains("socket name is invalid") || error.contains("socket directory"),
            "{error}"
        );
    }

    #[test]
    fn helper_stdio_pipe_ends_are_cloexec() {
        let (read, write) = pipe().unwrap();
        for fd in [read.as_raw_fd(), write.as_raw_fd()] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0, "fd {fd}");
        }
        let duped = dup_fd(1).unwrap();
        let flags = unsafe { libc::fcntl(duped.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
    }

    #[test]
    fn helper_empty_root_plan_is_admitted() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        HelperPlan {
            read_only: Vec::new(),
            read_write: Vec::new(),
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        }
        .check(&data)
        .unwrap();
        assert!(checked_root(&HelperPlan {
            read_only: Vec::new(),
            read_write: Vec::new(),
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        })
        .unwrap()
        .is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_outbound_seatbelt_keeps_deny_network_and_scopes_outbound() {
        use std::path::Path;
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let admitted = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw],
            sockets: Vec::new(),
            network: NetworkPolicy::Outbound,
            env: Vec::new(),
            tty: false,
        }
        .admit(&data)
        .unwrap();
        let profile = seatbelt(&admitted, Path::new("/bin/echo")).unwrap();
        assert!(profile.contains("(deny network*)"), "{profile}");
        assert!(!profile.contains("(allow network*)"), "{profile}");
        assert!(
            profile.contains(
                "(allow network-outbound (remote unix-socket (literal \"/private/var/run/mDNSResponder\")) (remote ip))"
            ),
            "{profile}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_seatbelt_uses_canonical_socket_path() {
        use std::path::Path;
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = rw.join("relay.sock");
        let admitted = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw.clone()],
            sockets: vec![socket.clone()],
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        }
        .admit(&data)
        .unwrap();
        let profile = seatbelt(&admitted, Path::new("/bin/echo")).unwrap();
        let expected = rw.canonicalize().unwrap().join("relay.sock");
        let text = lit(&expected).unwrap();
        assert!(
            profile.contains(&format!(
                "(allow network-bind network-inbound (local unix-socket (literal \"{text}\")))"
            )),
            "{profile}"
        );
        assert!(
            profile.contains(&format!(
                "(allow network-outbound (remote unix-socket (literal \"{text}\")))"
            )),
            "{profile}"
        );
        assert!(
            !profile.contains("network-outbound (local unix-socket"),
            "{profile}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_macos_start_runs_under_seatbelt_and_denies_device_key() {
        use sha2::{Digest, Sha256};
        use std::path::Path;
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"canary-secret").unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let admitted = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw.clone()],
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        }
        .admit(&data)
        .unwrap();
        let profile = seatbelt(&admitted, Path::new("/usr/bin/true")).unwrap();
        assert!(!profile.contains("identity"), "{profile}");
        assert!(!profile.contains("device.key"), "{profile}");
        let digest = format!(
            "sha256:{:x}",
            Sha256::digest(std::fs::read("/usr/bin/true").unwrap())
        );
        let executable = CheckedExecutable::pinned(Path::new("/usr/bin/true"), &digest)
            .unwrap()
            .with_home_data_dir(&data);
        let plan = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw],
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut child = runtime
            .block_on(async { start(&plan, &executable) })
            .unwrap();
        child.request_stop();
        let code = runtime
            .block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    child.process.status_mut(),
                )
                .await
            })
            .expect("helper stop timed out")
            .expect("helper exit missing");
        child.process.mark_reaped();
        assert!(code >= 0, "helper exit {code}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn helper_linux_start_refuses_until_confinement_lands() {
        use sha2::{Digest, Sha256};
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let digest = format!(
            "sha256:{:x}",
            Sha256::digest(std::fs::read("/bin/true").unwrap())
        );
        let executable = CheckedExecutable::pinned(std::path::Path::new("/bin/true"), &digest)
            .unwrap()
            .with_home_data_dir(&data);
        let plan = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw],
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime
            .block_on(async { start(&plan, &executable) })
            .unwrap_err();
        assert!(
            error.contains("Linux helper confinement is unavailable"),
            "{error}"
        );
    }
}
