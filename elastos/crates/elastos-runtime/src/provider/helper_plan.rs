//! Declarative confinement for a Runtime-owned helper process.
use super::{
    checked_executable::CheckedExecutable, child, os_entry, rights_table::RuntimeProviderId,
};
use std::{
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

const UNSUPPORTED_HELPER: &str =
    "helper start refused: this operating system has no confinement, so the helper binary does not start";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkPolicy {
    None,
    LoopbackOnly,
    Outbound,
}

#[derive(Clone, Debug)]
pub struct HelperPlan {
    pub read_only: Vec<PathBuf>,
    /// Runtime checks the pinned directories at admission and again before launch.
    /// Only the owner may have write permission. Mode 0755 passes this check.
    /// Local Exit separately requires 0700 for its private relay directory.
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
    pub(super) grants: Vec<HeldGrant>,
    sockets: Vec<HeldSocket>,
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
pub(super) enum AdmittedHelper {}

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
pub(super) struct HeldGrant {
    #[cfg(target_os = "macos")]
    pub(super) caller: PathBuf,
    pub(super) path: PathBuf,
    pub(super) write: bool,
    pub(super) is_dir: bool,
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) hold: OwnedFd,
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
struct HeldSocket {
    #[cfg(target_os = "macos")]
    caller: PathBuf,
    path: PathBuf,
}

fn supported_helper_os() -> bool {
    cfg!(all(
        not(elastos_unsupported_os_check),
        any(
            target_os = "macos",
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )
    ))
}

pub fn start(plan: &HelperPlan, executable: &CheckedExecutable) -> Result<child::Child, String> {
    if plan.tty {
        return Err("helper start refused: terminal stdio is not available".into());
    }
    if !supported_helper_os() {
        let _ = executable;
        return Err(UNSUPPORTED_HELPER.into());
    }
    let admitted = admit_plan(plan, executable)?;
    child::start(child::ChildSpec {
        model: None,
        engine: None,
        root: None,
        provider: RuntimeProviderId::Worker,
        admitted: admission()?,
        executable: executable.duplicate(),
        args: Vec::new(),
        stdio: open_stdio()?,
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
    super::rights::check_rights_against_runtime_templates(
        RuntimeProviderId::Worker,
        &authority,
        super::rights_table::RIGHTS,
    )
}

fn open_stdio() -> Result<os_entry::ChildStdio, String> {
    let (stdin, to_child) = pipe()?;
    Ok(os_entry::ChildStdio {
        stdin,
        stdout: null_fd()?,
        to_child,
        from_child: null_fd()?,
    })
}

/// Both ends close at `exec`, also in a program that starts at this moment.
pub(super) fn pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let (read, write) = std::io::pipe().map_err(|error| error.to_string())?;
    Ok((read.into(), write.into()))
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
    executable.check_admission()?;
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
    Err(UNSUPPORTED_HELPER.into())
}

impl HelperPlan {
    pub fn check(&self, data_dir: &Path) -> Result<(), String> {
        if self.tty {
            return Err("helper start refused: terminal stdio is not available".into());
        }
        if !supported_helper_os() {
            let _ = data_dir;
            return Err(UNSUPPORTED_HELPER.into());
        }
        self.admit_checked(data_dir)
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
    fn admit_checked(&self, data_dir: &Path) -> Result<(), String> {
        self.admit(data_dir).map(|_| ())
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
    fn admit_checked(&self, data_dir: &Path) -> Result<(), String> {
        let _ = data_dir;
        Err(UNSUPPORTED_HELPER.into())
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
impl HelperPlan {
    pub(super) fn admit(&self, data_dir: &Path) -> Result<AdmittedHelper, String> {
        #[cfg(target_os = "linux")]
        if self.network == NetworkPolicy::LoopbackOnly {
            return Err(
                "helper start refused: Linux cannot restrict this helper to localhost".into(),
            );
        }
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
fn hold_grant(path: &Path, data: &Path, write: bool) -> Result<HeldGrant, String> {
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
    refuse_identity_overlap(data, &canonical, &meta)?;
    let is_dir = meta.is_dir();
    if write && !is_dir {
        return Err("helper start refused: path is not a directory".into());
    }
    if !is_dir && !meta.is_file() {
        return Err("helper start refused: path is not a regular file".into());
    }
    if !is_dir && meta.nlink() > 1 && canonical.starts_with(data) {
        return Err("helper start refused: path is a hard link inside the data directory".into());
    }
    let c_path = std::ffi::CString::new(canonical.as_os_str().as_bytes())
        .map_err(|_| "helper start refused: path contains NUL".to_string())?;
    let hold = if is_dir {
        super::root_pin::hold_directory(&c_path).map_err(|errno| {
            format!("helper start refused: path could not be held open (errno {errno})")
        })?
    } else {
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        super::landlock_plan::owned_fd_above_stdio(fd).map_err(|errno| {
            format!("helper start refused: path could not be held open (errno {errno})")
        })?
    };
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(hold.as_raw_fd(), info.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let info = unsafe { info.assume_init() };
    if !is_dir && info.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err("helper start refused: path is not a regular file".into());
    }
    #[cfg(target_os = "linux")]
    let held_dev = info.st_dev;
    #[cfg(not(target_os = "linux"))]
    let held_dev = info.st_dev as u64;
    if held_dev != meta.dev() || info.st_ino != meta.ino() {
        return Err("helper start refused: path changed while it was checked".into());
    }
    AdmittedHelper::check_write_mode(write, info.st_mode)?;
    Ok(HeldGrant {
        #[cfg(target_os = "macos")]
        caller: path.to_path_buf(),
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
fn refuse_identity_overlap(
    data: &Path,
    grant: &Path,
    meta: &std::fs::Metadata,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    // A missing object is valid during setup. An existing link must resolve.
    let mut inside_identity = false;
    for name in ["identity", "identity/device.key"] {
        let path = data.join(name);
        let inspect = |_| format!("helper start refused: cannot inspect {name}");
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(inspect(error)),
            Ok(_) => {}
        }
        let resolved = std::fs::canonicalize(&path).map_err(inspect)?;
        let found = std::fs::metadata(&resolved).map_err(inspect)?;
        if (found.dev() == meta.dev() && found.ino() == meta.ino())
            || (meta.is_dir() && resolved.starts_with(grant))
        {
            return Err("helper start refused: path reaches identity/device.key".into());
        }
        // Check both inodes before reporting a descendant, including on case-insensitive hosts.
        inside_identity |= grant.starts_with(&resolved);
    }
    if inside_identity {
        return Err("helper start refused: path is inside the identity directory".into());
    }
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
fn require_socket(socket: &Path, data: &Path, grants: &[HeldGrant]) -> Result<HeldSocket, String> {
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
    inspect_socket_path(&full)?;
    Ok(HeldSocket {
        #[cfg(target_os = "macos")]
        caller: socket.to_path_buf(),
        path: full,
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
fn inspect_socket_path(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err("helper start refused: socket path is a symlink".into())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("helper start refused: socket path could not be inspected".into()),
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
impl AdmittedHelper {
    fn check_write_mode(write: bool, mode: libc::mode_t) -> Result<(), String> {
        if write && mode & 0o022 != 0 {
            return Err(
                "helper start refused: other users can write to the requested directory".into(),
            );
        }
        Ok(())
    }

    fn reopen_grant(grant: &HeldGrant) -> Result<OwnedFd, String> {
        use std::os::unix::ffi::OsStrExt;
        let c_path = std::ffi::CString::new(grant.path.as_os_str().as_bytes())
            .map_err(|_| "helper start refused: path contains NUL".to_string())?;
        let flags = if grant.is_dir {
            super::root_pin::DIRECTORY_OPEN_FLAGS
        } else {
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK
        };
        let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
        if fd < 0 {
            return Err("helper start refused: granted path changed".into());
        }
        super::landlock_plan::owned_fd_above_stdio(fd)
            .map_err(|_| "helper start refused: granted path changed".to_string())
    }

    pub(super) fn confirm_pins(&self) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        for grant in &self.grants {
            let mut held = std::mem::MaybeUninit::<libc::stat>::uninit();
            if unsafe { libc::fstat(grant.hold.as_raw_fd(), held.as_mut_ptr()) } < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let held = unsafe { held.assume_init() };
            #[cfg(target_os = "linux")]
            let held_dev = held.st_dev;
            #[cfg(not(target_os = "linux"))]
            let held_dev = held.st_dev as u64;
            if held_dev != grant.dev || held.st_ino != grant.ino {
                return Err("helper start refused: granted path changed".into());
            }
            let reopened = Self::reopen_grant(grant)?;
            let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
            if unsafe { libc::fstat(reopened.as_raw_fd(), info.as_mut_ptr()) } < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let info = unsafe { info.assume_init() };
            #[cfg(target_os = "linux")]
            let current_dev = info.st_dev;
            #[cfg(not(target_os = "linux"))]
            let current_dev = info.st_dev as u64;
            if current_dev != grant.dev || info.st_ino != grant.ino {
                return Err("helper start refused: granted path changed".into());
            }
            Self::check_write_mode(grant.write, info.st_mode)?;
        }
        for socket in &self.sockets {
            inspect_socket_path(&socket.path)?;
        }
        Ok(())
    }
}

#[cfg(all(not(elastos_unsupported_os_check), target_os = "macos"))]
pub(super) fn seatbelt(plan: &AdmittedHelper, binary: &Path) -> Result<String, String> {
    let binary_path = std::fs::canonicalize(binary).map_err(|error| error.to_string())?;
    let binary = lit(&binary_path)?;
    let mut lines: Vec<String> = super::macos_profile::HEAD
        .iter()
        .map(|line| (*line).to_string())
        .collect();
    match plan.network {
        NetworkPolicy::None => {}
        NetworkPolicy::LoopbackOnly => {
            lines.push("(allow network-outbound (remote ip \"localhost:*\"))".to_string());
        }
        NetworkPolicy::Outbound => {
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
        push_ancestors(&grant.caller, &mut ancestors);
        push_ancestors(&grant.path, &mut ancestors);
    }
    push_ancestors(&binary_path, &mut ancestors);
    for socket in &plan.sockets {
        let text = lit(&socket.path)?;
        lines.push(format!(
            "(allow network-bind network-inbound (local unix-socket (literal \"{text}\")))"
        ));
        lines.push(format!(
            "(allow network-outbound (remote unix-socket (literal \"{text}\")))"
        ));
        if let Some(parent) = socket.path.parent() {
            push_ancestors(parent, &mut ancestors);
        }
        if let Some(parent) = socket.caller.parent() {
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
    let mut current = Some(path);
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
    unix,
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
    use elastos_common::test_process::TestCommand as _;
    use sha2::{Digest, Sha256};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    fn owned_temp() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        temp
    }

    fn empty_plan() -> HelperPlan {
        HelperPlan {
            read_only: Vec::new(),
            read_write: Vec::new(),
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        }
    }

    fn compile_probe(dir: &Path) -> PathBuf {
        let source = dir.join("probe.c");
        let executable = dir.join("probe");
        std::fs::write(
            &source,
            r#"
#include <errno.h>
#include <pthread.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
static void *echo(void *arg) { return arg; }
int main(void) {
    char byte;
    if (read(STDIN_FILENO, &byte, 1) != 0) return 26;
    pthread_t thread;
    void *result = NULL;
    if (pthread_create(&thread, NULL, echo, &thread) != 0) return 18;
    if (pthread_join(thread, &result) != 0 || result != &thread) return 19;
    const char *key = getenv("HELPER_KEY");
    const char *rw = getenv("HELPER_RW");
    const char *sock = getenv("HELPER_SOCK");
    const char *mark = getenv("HELPER_MARK");
    const char *probe = getenv("HELPER_PROBE");
    if (!key || !rw || !sock || !mark) return 2;
    if (!probe || strcmp(probe, "ok") != 0) return 3;
    if (open(key, O_RDONLY) >= 0) return 10;
    if (errno != EPERM && errno != EACCES) return 11;
    char path[512];
    snprintf(path, sizeof path, "%s/ok", rw);
    int out = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0600);
    if (out < 0) return 12;
    if (write(out, "ok", 2) != 2) return 13;
    close(out);
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) return 14;
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof addr);
    addr.sun_family = AF_UNIX;
    strncpy(addr.sun_path, sock, sizeof addr.sun_path - 1);
    unlink(sock);
    if (bind(fd, (struct sockaddr *)&addr, sizeof addr) != 0) return 15;
    if (listen(fd, 1) != 0) return 16;
    FILE *marker = fopen(mark, "w");
    if (!marker) return 17;
    fputs("ok", marker);
    fclose(marker);
    return 0;
}
"#,
        )
        .unwrap();
        let compiled = std::process::Command::new("cc")
            .arg(&source)
            .arg("-pthread")
            .arg("-o")
            .arg(&executable)
            .test_output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        executable
    }

    fn pin(path: &Path, data: &Path) -> CheckedExecutable {
        let digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(std::fs::read(path).unwrap()))
        );
        CheckedExecutable::pinned(path, &digest)
            .unwrap()
            .with_home_data_dir(data)
    }

    async fn wait_exit(mut child: child::Child) -> i32 {
        // Only release the probe after start has verified the payload process.
        drop(child.to_child);
        let code = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            child.process.status_mut(),
        )
        .await
        .expect("helper stop timed out")
        .expect("helper exit missing");
        child.process.mark_reaped();
        code
    }

    #[test]
    fn helper_plan_refuses_a_grant_that_reaches_the_device_key() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"canary-secret").unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![data.clone()];
        let error = plan.check(&data).unwrap_err();
        assert!(error.contains("identity/device.key"), "{error}");
    }

    fn check_resolved_grant(data: &Path, grant: &Path, reason: &str) {
        let executable = pin(Path::new("/bin/echo"), data);
        for write in [false, true] {
            let mut plan = empty_plan();
            if write {
                plan.read_write.push(grant.to_owned());
                plan.sockets.push(grant.join("relay.sock"));
            } else {
                plan.read_only.push(grant.to_owned());
            }
            assert_eq!(plan.check(data).unwrap_err(), reason);
            assert_eq!(start(&plan, &executable).err().as_deref(), Some(reason));
            assert!(!data.join("provider-copies").exists());
            assert!(!grant.join("relay.sock").exists());
        }
    }

    #[test]
    fn helper_plan_refuses_ancestors_of_resolved_identity_and_key() {
        for link_directory in [true, false] {
            let temp = owned_temp();
            let data = temp.path().canonicalize().unwrap();
            let store = data.join("Store");
            let nested = store.join("nested");
            std::fs::create_dir_all(&nested).unwrap();
            let key = nested.join("device.key");
            std::fs::write(&key, b"canary").unwrap();
            if link_directory {
                std::os::unix::fs::symlink("Store/./nested", data.join("identity")).unwrap();
            } else {
                std::fs::create_dir(data.join("identity")).unwrap();
                std::os::unix::fs::symlink(
                    "../Store//nested/device.key",
                    data.join("identity/device.key"),
                )
                .unwrap();
            }
            let reason = "helper start refused: path reaches identity/device.key";
            check_resolved_grant(&data, &store, reason);
            check_resolved_grant(&data, &nested.join(".."), reason);
            let mut plan = empty_plan();
            for name in [
                "Stores",
                "STORE backup: ?# 🦀",
                "storeName",
                "Store/neighbor",
            ] {
                let sibling = data.join(name);
                std::fs::create_dir(&sibling).unwrap();
                plan.read_write.push(sibling);
            }
            plan.check(&data).unwrap();
        }
    }

    #[test]
    fn helper_plan_refuses_descendants_of_resolved_identity() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let actual = data.join("Identity Store");
        let inside = actual.join("child");
        std::fs::create_dir_all(&inside).unwrap();
        std::os::unix::fs::symlink(&actual, data.join("identity")).unwrap();
        let reason = "helper start refused: path is inside the identity directory";
        check_resolved_grant(&data, &inside, reason);
        check_resolved_grant(&data, &data.join("identity/child"), reason);
    }

    #[test]
    fn helper_plan_refuses_unresolved_identity_links() {
        for name in ["identity", "identity/device.key"] {
            let temp = owned_temp();
            let data = temp.path().canonicalize().unwrap();
            let store = data.join("Store");
            std::fs::create_dir(&store).unwrap();
            if name != "identity" {
                std::fs::create_dir(data.join("identity")).unwrap();
            }
            std::os::unix::fs::symlink(store.join("missing"), data.join(name)).unwrap();
            check_resolved_grant(
                &data,
                &store,
                &format!("helper start refused: cannot inspect {name}"),
            );
        }
    }

    #[test]
    fn helper_plan_refuses_identity_by_inode_before_start() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let actual = data.join("Identity Store");
        std::fs::create_dir(&actual).unwrap();
        std::os::unix::fs::symlink(&actual, data.join("identity")).unwrap();
        let executable = pin(Path::new("/bin/echo"), &data);
        let reason = "helper start refused: path reaches identity/device.key";
        for write in [false, true] {
            let mut plan = empty_plan();
            if write {
                plan.read_write.push(actual.clone());
            } else {
                plan.read_only.push(actual.clone());
            }
            assert_eq!(plan.check(&data).unwrap_err(), reason);
            assert_eq!(start(&plan, &executable).err().as_deref(), Some(reason));
            assert!(!data.join("provider-copies").exists());
        }
    }

    #[test]
    fn helper_plan_checks_identity_metadata_without_matching_similar_names() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let mut plan = empty_plan();
        for name in ["Identities", "identityStore", "IDENTITY backup: ?# 🦀"] {
            let path = data.join(name);
            std::fs::create_dir(&path).unwrap();
            plan.read_write.push(path);
        }
        plan.check(&data).unwrap();
        let identity = data.join("identity");
        std::fs::create_dir(&identity).unwrap();
        plan.check(&data).unwrap();
        let key = identity.join("device.key");
        std::os::unix::fs::symlink(&key, &key).unwrap();
        assert_eq!(
            plan.check(&data).unwrap_err(),
            "helper start refused: cannot inspect identity/device.key"
        );
        std::fs::remove_file(&key).unwrap();
        std::fs::remove_dir(&identity).unwrap();
        std::os::unix::fs::symlink(&identity, &identity).unwrap();
        assert_eq!(
            plan.check(&data).unwrap_err(),
            "helper start refused: cannot inspect identity"
        );
    }

    #[test]
    fn helper_plan_refuses_the_resolved_key_inode_only() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir(data.join("identity")).unwrap();
        let key = data.join("key file");
        std::fs::write(&key, b"test").unwrap();
        std::os::unix::fs::symlink(&key, data.join("identity/device.key")).unwrap();
        let mut plan = empty_plan();
        plan.read_only.push(key);
        assert_eq!(
            plan.check(&data).unwrap_err(),
            "helper start refused: path reaches identity/device.key"
        );
        let other = data.join("other file");
        std::fs::write(&other, b"test").unwrap();
        plan.read_only = vec![other];
        plan.check(&data).unwrap();
    }

    #[test]
    fn helper_probe_requires_parent_eof() {
        let temp = elastos_common::ProgramDir::new().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let data = temp.path().canonicalize().unwrap();
        let probe = compile_probe(&data);
        let input = data.join("input");
        std::fs::write(&input, b"x").unwrap();
        let result = std::process::Command::new(probe)
            .env_clear()
            .stdin(std::fs::File::open(input).unwrap())
            .test_status()
            .unwrap();
        assert_eq!(result.code(), Some(26));
    }

    #[test]
    fn helper_plan_refuses_socket_parent_escape() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw.clone()];
        plan.sockets = vec![rw.join("..")];
        let error = plan.check(&data).unwrap_err();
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
    }

    /// A pipe that closes at `exec` only from its second call on would reach
    /// some of the programs that start meanwhile.
    #[cfg(target_os = "linux")]
    #[test]
    fn no_program_that_starts_meanwhile_finds_a_helper_pipe() {
        use std::{collections::HashSet, os::unix::fs::MetadataExt};
        let mut list = std::process::Command::new("/bin/ls");
        list.args(["-l", "/proc/self/fd"]);
        let (found, made) = std::thread::scope(|scope| {
            let lists = scope.spawn(move || {
                (0..200)
                    .map(|_| list.test_output().unwrap().stdout)
                    .collect::<Vec<_>>()
                    .concat()
            });
            let mut made = HashSet::new();
            while !lists.is_finished() {
                let (read, _write) = pipe().unwrap();
                made.insert(std::fs::File::from(read).metadata().unwrap().ino());
            }
            (String::from_utf8(lists.join().unwrap()).unwrap(), made)
        });
        let inode = |line: &str| {
            line.split_once("pipe:[")?
                .1
                .trim_end_matches(']')
                .parse::<u64>()
                .ok()
        };
        let pipes: Vec<_> = found.lines().filter_map(inode).collect();
        assert!(pipes.len() >= 200, "each list names its own output");
        assert!(!pipes.iter().any(|pipe| made.contains(pipe)));
    }

    #[test]
    fn helper_empty_root_plan_is_admitted() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        empty_plan().check(&data).unwrap();
    }

    #[test]
    fn helper_plan_refuses_a_fifo_read_grant() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let fifo = data.join("pipe");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let mut plan = empty_plan();
        plan.read_only = vec![fifo];
        let error = plan.check(&data).unwrap_err();
        assert_eq!(error, "helper start refused: path is not a regular file");
    }

    #[test]
    fn helper_plan_refuses_mixed_case_device_key() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"canary-secret").unwrap();
        let mixed = data.join("identity/DEVICE.KEY");
        let mut plan = empty_plan();
        plan.read_only = vec![mixed.clone()];
        let error = plan.check(&data).unwrap_err();
        if mixed.exists() {
            assert!(
                error.contains("identity/device.key") || error.contains("hard link"),
                "{error}"
            );
        } else {
            assert!(!error.is_empty(), "{error}");
        }
    }

    #[test]
    fn helper_plan_refuses_a_hard_link_to_the_device_key() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        let key = data.join("identity/device.key");
        std::fs::write(&key, b"canary-secret").unwrap();
        let alias = data.join("alias.key");
        std::fs::hard_link(&key, &alias).unwrap();
        let mut plan = empty_plan();
        plan.read_only = vec![alias];
        let error = plan.check(&data).unwrap_err();
        assert!(
            error.contains("identity/device.key") || error.contains("hard link"),
            "{error}"
        );
    }

    #[test]
    fn helper_plan_refuses_an_invalid_environment_entry() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let mut plan = empty_plan();
        plan.env = vec![("BAD=KEY".into(), "1".into())];
        let error = plan.check(&data).unwrap_err();
        assert_eq!(error, "helper start refused: environment entry is invalid");
    }

    #[test]
    fn helper_start_preserves_signed_release_refusal() {
        let home = owned_temp();
        let path = home.path().join("browser-local-exit");
        let reason = "provider signed release admission refused: signed release receipt is missing";
        let refused = CheckedExecutable::refused(&path, reason.into());
        let plan = empty_plan();
        assert_eq!(start(&plan, &refused).err().as_deref(), Some(reason));
        assert_eq!(refused.verify_at_spawn().err().as_deref(), Some(reason));

        let pinned =
            CheckedExecutable::pinned(&path, &format!("sha256:{}", "ab".repeat(32))).unwrap();
        assert_eq!(
            start(&plan, &pinned).err().as_deref(),
            Some("helper start refused: data directory unavailable")
        );
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn helper_plan_refuses_terminal_stdio() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let mut plan = empty_plan();
        plan.tty = true;
        let error = plan.check(&data).unwrap_err();
        assert_eq!(
            error,
            "helper start refused: terminal stdio is not available"
        );
    }

    #[test]
    fn helper_plan_refuses_a_symlink_grant() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let target = data.join("rw");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = data.join("rw-link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![link];
        let error = plan.check(&data).unwrap_err();
        assert_eq!(error, "helper start refused: path is a symlink");
    }

    #[test]
    fn helper_plan_refuses_socket_edge_names() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        for socket in [rw.join("."), rw.join(".."), rw.join("")] {
            let mut plan = empty_plan();
            plan.read_write = vec![rw.clone()];
            plan.sockets = vec![socket];
            let error = plan.check(&data).unwrap_err();
            assert!(
                error.contains("socket name is invalid")
                    || error.contains("socket directory")
                    || error.contains("socket path"),
                "{error}"
            );
        }
    }

    #[test]
    fn helper_plan_admits_question_and_hash_names() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw?hash#");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw];
        plan.check(&data).unwrap();
    }

    #[test]
    fn helper_plan_admits_a_name_with_spaces() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("read write");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw];
        plan.check(&data).unwrap();
    }

    #[test]
    fn helper_write_grants_require_exclusive_write_access() {
        let home = owned_temp();
        let dir = home.path().join("Local Exit: relay 🏠");
        std::fs::create_dir(&dir).unwrap();
        let mut plan = empty_plan();
        plan.read_write.push(dir.clone());
        let mode =
            |bits| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(bits)).unwrap();
        let reason = "helper start refused: other users can write to the requested directory";
        for bits in [0o720, 0o702, 0o777] {
            mode(0o755);
            let admitted = plan.admit(home.path()).unwrap();
            admitted.confirm_pins().unwrap();
            mode(bits);
            assert_eq!(plan.check(home.path()).unwrap_err(), reason);
            assert_eq!(admitted.confirm_pins().unwrap_err(), reason);
            let mut read = empty_plan();
            read.read_only.push(dir.clone());
            read.admit(home.path()).unwrap().confirm_pins().unwrap();
        }
    }

    #[test]
    fn helper_grants_reopen_with_the_held_access_flags() {
        let home = owned_temp();
        let dir = home.path().join("local Exit: relay");
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(&file, b"{}").unwrap();
        let mut plan = empty_plan();
        plan.read_write.push(dir);
        plan.read_only.push(file);
        let admitted = plan.admit(home.path()).unwrap();
        assert_eq!(admitted.grants.len(), 2);
        for grant in &admitted.grants {
            let reopened = AdmittedHelper::reopen_grant(grant).unwrap();
            let flags = |fd: &OwnedFd| unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
            let held = flags(&grant.hold);
            assert!(held >= 0);
            assert_eq!(flags(&reopened), held, "{}", grant.path.display());
        }
        admitted.confirm_pins().unwrap();
    }

    #[test]
    fn helper_plan_confirm_pins_refuses_a_replaced_grant() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw.clone()];
        let admitted = plan.admit(&data).unwrap();
        let moved = data.join("rw-old");
        std::fs::rename(&rw, &moved).unwrap();
        std::fs::create_dir(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = admitted.confirm_pins().unwrap_err();
        assert_eq!(error, "helper start refused: granted path changed");
    }

    #[test]
    fn helper_plan_confirm_pins_refuses_a_symlink_swap() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw.clone()];
        let admitted = plan.admit(&data).unwrap();
        let moved = data.join("rw-old");
        std::fs::rename(&rw, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &rw).unwrap();
        let error = admitted.confirm_pins().unwrap_err();
        assert_eq!(error, "helper start refused: granted path changed");
    }

    #[test]
    fn helper_plan_confirm_pins_refuses_a_replaced_socket() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = rw.join("relay.sock");
        let mut plan = empty_plan();
        plan.read_write = vec![rw];
        plan.sockets = vec![socket.clone()];
        let admitted = plan.admit(&data).unwrap();
        std::os::unix::fs::symlink("/tmp", &socket).unwrap();
        let error = admitted.confirm_pins().unwrap_err();
        assert_eq!(error, "helper start refused: socket path is a symlink");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_outbound_seatbelt_keeps_deny_network_and_scopes_outbound() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw];
        plan.network = NetworkPolicy::Outbound;
        let admitted = plan.admit(&data).unwrap();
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
    fn helper_loopback_seatbelt_allows_outbound_localhost_only() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let admitted = empty_plan_with_network(NetworkPolicy::LoopbackOnly)
            .admit(&data)
            .unwrap();
        let profile = seatbelt(&admitted, Path::new("/bin/echo")).unwrap();
        assert!(
            profile.contains("(allow network-outbound (remote ip \"localhost:*\"))"),
            "{profile}"
        );
        assert!(!profile.contains("(allow network*"), "{profile}");
        assert!(!profile.contains("network-inbound (local ip"), "{profile}");
    }

    #[cfg(target_os = "macos")]
    fn empty_plan_with_network(network: NetworkPolicy) -> HelperPlan {
        let mut plan = empty_plan();
        plan.network = network;
        plan
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_seatbelt_uses_canonical_socket_path() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = rw.join("relay.sock");
        let mut plan = empty_plan();
        plan.read_write = vec![rw.clone()];
        plan.sockets = vec![socket];
        let admitted = plan.admit(&data).unwrap();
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
    fn helper_seatbelt_lists_tmp_and_canonical_ancestors() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![rw.clone()];
        let admitted = plan.admit(&data).unwrap();
        let profile = seatbelt(&admitted, Path::new("/bin/echo")).unwrap();
        if let Some(parent) = rw.parent() {
            let text = lit(parent).unwrap();
            assert!(
                profile.contains(&format!("(allow file-read-metadata (literal \"{text}\"))")),
                "{profile}"
            );
        }
        let canonical_parent = rw.canonicalize().unwrap();
        if let Some(parent) = canonical_parent.parent() {
            let text = lit(parent).unwrap();
            assert!(
                profile.contains(&format!("(allow file-read-metadata (literal \"{text}\"))")),
                "{profile}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_seatbelt_lists_slash_tmp_and_private_tmp_ancestors() {
        let data_tmp = owned_temp();
        let data = data_tmp.path().canonicalize().unwrap();
        let stamp = format!("elastos-helper-{}", std::process::id());
        let caller = PathBuf::from("/tmp").join(&stamp);
        let _ = std::fs::remove_dir_all(&caller);
        std::fs::create_dir(&caller).unwrap();
        std::fs::set_permissions(&caller, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut plan = empty_plan();
        plan.read_write = vec![caller.clone()];
        let admitted = plan.admit(&data).unwrap();
        let profile = seatbelt(&admitted, Path::new("/bin/echo")).unwrap();
        let _ = std::fs::remove_dir_all(&caller);
        assert!(
            profile.contains("(allow file-read-metadata (literal \"/tmp\"))"),
            "{profile}"
        );
        assert!(
            profile.contains("(allow file-read-metadata (literal \"/private/tmp\"))"),
            "{profile}"
        );
    }

    #[test]
    fn helper_macos_start_runs_under_seatbelt_and_denies_device_key() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(data.join("identity")).unwrap();
        std::fs::write(data.join("identity/device.key"), b"canary-secret").unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let probe = compile_probe(&data);
        let socket = rw.join("relay.sock");
        let marker = rw.join("marker");
        let executable = pin(&probe, &data);
        let plan = HelperPlan {
            read_only: Vec::new(),
            read_write: vec![rw.clone()],
            sockets: vec![socket.clone()],
            network: NetworkPolicy::None,
            env: vec![
                (
                    "HELPER_KEY".into(),
                    data.join("identity/device.key").display().to_string(),
                ),
                ("HELPER_RW".into(), rw.display().to_string()),
                ("HELPER_SOCK".into(), socket.display().to_string()),
                ("HELPER_MARK".into(), marker.display().to_string()),
                ("HELPER_PROBE".into(), "ok".into()),
            ],
            tty: false,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let child = start(&plan, &executable).unwrap();
            let code = wait_exit(child).await;
            assert!(libc::WIFEXITED(code), "helper wait {code}");
            assert_eq!(libc::WEXITSTATUS(code), 0, "helper exit {code}");
        });
        assert_eq!(std::fs::read_to_string(rw.join("ok")).unwrap(), "ok");
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ok");
        assert!(UnixListener::bind(&socket).is_err() || socket.exists());
        let _ = std::fs::remove_file(&socket);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn helper_loopback_only_connects_localhost_and_refuses_external() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let rw = data.join("rw");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::set_permissions(&rw, std::fs::Permissions::from_mode(0o700)).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let listener6 = std::net::TcpListener::bind("[::1]:0").unwrap();
        let port6 = listener6.local_addr().unwrap().port();
        let source = data.join("loop.c");
        let probe = data.join("loop-probe");
        std::fs::write(
            &source,
            format!(
                r#"
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
int main(void) {{
    char byte;
    if (read(STDIN_FILENO, &byte, 1) != 0) return 26;
    int local = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_port = htons({port});
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (connect(local, (struct sockaddr *)&addr, sizeof addr) != 0) return 20;
    close(local);
    int local6 = socket(AF_INET6, SOCK_STREAM, 0);
    struct sockaddr_in6 addr6;
    memset(&addr6, 0, sizeof addr6);
    addr6.sin6_family = AF_INET6;
    addr6.sin6_port = htons({port6});
    inet_pton(AF_INET6, "::1", &addr6.sin6_addr);
    if (connect(local6, (struct sockaddr *)&addr6, sizeof addr6) != 0) return 25;
    close(local6);
    int remote = socket(AF_INET, SOCK_STREAM, 0);
    addr.sin_port = htons(443);
    inet_pton(AF_INET, "1.1.1.1", &addr.sin_addr);
    if (connect(remote, (struct sockaddr *)&addr, sizeof addr) == 0) return 21;
    if (errno != EPERM && errno != EACCES) return 22;
    int inbound = socket(AF_INET, SOCK_STREAM, 0);
    addr.sin_port = htons(0);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(inbound, (struct sockaddr *)&addr, sizeof addr) == 0) return 23;
    if (errno != EPERM && errno != EACCES) return 24;
    return 0;
}}
"#
            ),
        )
        .unwrap();
        let compiled = std::process::Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .test_output()
            .unwrap();
        assert!(compiled.status.success());
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let executable = pin(&probe, &data);
        let mut plan = empty_plan();
        plan.read_write = vec![rw];
        plan.network = NetworkPolicy::LoopbackOnly;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let child = start(&plan, &executable).unwrap();
            let code = wait_exit(child).await;
            assert!(libc::WIFEXITED(code), "helper wait {code}");
            assert_eq!(libc::WEXITSTATUS(code), 0, "helper exit {code}");
            for listener in [listener, listener6] {
                listener.set_nonblocking(true).unwrap();
                listener.accept().unwrap();
            }
        });
    }

    fn compile_rust_probe(data: &Path, code: &str) -> PathBuf {
        let source = data.join("probe.rs");
        let probe = data.join("probe");
        std::fs::write(&source, code).unwrap();
        let compiled = std::process::Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&probe)
            .test_output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        probe
    }

    #[tokio::test]
    async fn helper_outbound_accepts_and_forwards_local_exit_traffic() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Keep the canonical socket name under macOS's 104-byte limit.
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let data = temp.path().canonicalize().unwrap();
        let relay = data.join("relay");
        std::fs::create_dir(&relay).unwrap();
        std::fs::set_permissions(&relay, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = relay.join("relay.sock");
        std::fs::create_dir(data.join("identity")).unwrap();
        let key = data.join("identity/device.key");
        std::fs::write(&key, b"canary").unwrap();
        std::fs::write(
            data.join("forward.rs"),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tools/browser-local-exit/src/forward.rs"
            )),
        )
        .unwrap();
        let probe = compile_rust_probe(
            &data,
            r#"
mod forward;
use std::{io::Read, net::ToSocketAddrs, os::unix::net::UnixListener, time::Duration};
fn main() {
    let error = std::fs::File::open(std::env::var("KEY").unwrap()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    let listener = UnixListener::bind(std::env::var("SOCKET").unwrap()).unwrap();
    let port: u16 = std::env::var("PORT").unwrap().parse().unwrap();
    let addr = ("localhost", port).to_socket_addrs().unwrap()
        .find(|addr| addr.ip() == std::net::Ipv4Addr::LOCALHOST).unwrap();
    let remote = forward::dial(&addr, Duration::from_secs(1)).unwrap();
    remote.set_nodelay(true).unwrap();
    let (runtime, _) = listener.accept().unwrap();
    // Keep one descriptor open so the parent sees EOF only if shutdown succeeded.
    let _held = runtime.try_clone().unwrap();
    forward::forward_pair(runtime, remote, 4096).unwrap();
    assert_eq!(std::io::stdin().read(&mut [0]).unwrap(), 0);
}
"#,
        );
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let plan = HelperPlan {
            read_only: vec![],
            read_write: vec![relay],
            sockets: vec![socket.clone()],
            network: NetworkPolicy::Outbound,
            env: vec![
                ("KEY".into(), key.display().to_string()),
                ("SOCKET".into(), socket.display().to_string()),
                (
                    "PORT".into(),
                    target.local_addr().unwrap().port().to_string(),
                ),
            ],
            tty: false,
        };
        let child = start(&plan, &pin(&probe, &data)).unwrap();
        // The TCP connection signals bind completion without polling. One 1 s dial
        // and the production 250 ms reads fit inside the 5 s exchange deadline.
        let exchange = tokio::time::timeout(Duration::from_secs(5), async {
            let (mut target, _) = target.accept().await?;
            let mut client = tokio::net::UnixStream::connect(socket).await?;
            client.write_all(b"ping").await?;
            let mut bytes = [0; 4];
            target.read_exact(&mut bytes).await?;
            let ping = bytes;
            target.write_all(b"pong").await?;
            client.read_exact(&mut bytes).await?;
            target.shutdown().await?;
            let eof = client.read(&mut [0]).await?;
            std::io::Result::Ok((ping, bytes, eof))
        })
        .await;
        if !matches!(exchange, Ok(Ok(_))) {
            child.request_stop();
        }
        let status = wait_exit(child).await;
        assert_eq!(
            exchange.expect("relay timed out").unwrap(),
            (*b"ping", *b"pong", 0)
        );
        assert_eq!(status, 0);
    }

    #[tokio::test]
    async fn helper_outbound_connect_timeout_and_sleep() {
        let temp = owned_temp();
        let data = temp.path().canonicalize().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // The 1 s dial and 100 ms backoff fit inside wait_exit's 5 s deadline.
        let probe = compile_rust_probe(
            &data,
            r#"
use std::{io::Read, net::TcpStream, time::{Duration, Instant}};
fn main() {
    assert_eq!(std::io::stdin().read(&mut [0]).unwrap(), 0);
    let addr = std::env::var("HELPER_ADDR").unwrap().parse().unwrap();
    let _stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).unwrap();
    let delay = Duration::from_millis(100);
    let start = Instant::now();
    std::thread::sleep(delay);
    assert!(start.elapsed() >= delay);
}
"#,
        );
        let mut plan = empty_plan();
        plan.network = NetworkPolicy::Outbound;
        plan.env.push((
            "HELPER_ADDR".into(),
            listener.local_addr().unwrap().to_string(),
        ));
        let child = start(&plan, &pin(&probe, &data)).unwrap();
        assert_eq!(wait_exit(child).await, 0);
        listener.set_nonblocking(true).unwrap();
        listener.accept().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn helper_linux_loopback_refuses_before_launch() {
        let temp = owned_temp();
        let mut plan = empty_plan();
        plan.network = NetworkPolicy::LoopbackOnly;
        let reason = "helper start refused: Linux cannot restrict this helper to localhost";
        assert_eq!(plan.check(temp.path()).unwrap_err(), reason);
        let executable = pin(Path::new("/bin/true"), temp.path());
        assert_eq!(start(&plan, &executable).err().as_deref(), Some(reason));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn helper_linux_start_denies_device_key() {
        helper_macos_start_runs_under_seatbelt_and_denies_device_key();
    }
}

#[cfg(all(test, unix, elastos_unsupported_os_check))]
mod unsupported_tests {
    use super::*;

    #[test]
    fn helper_plan_check_refuses_unsupported_os() {
        let plan = HelperPlan {
            read_only: Vec::new(),
            read_write: Vec::new(),
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        };
        let error = plan.check(Path::new("/")).unwrap_err();
        assert_eq!(error, UNSUPPORTED_HELPER);
    }

    #[test]
    fn helper_plan_start_refuses_unsupported_os() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("helper");
        std::fs::write(&binary, b"helper").unwrap();
        let digest = {
            use sha2::{Digest, Sha256};
            format!("sha256:{}", hex::encode(Sha256::digest(b"helper")))
        };
        let executable = super::CheckedExecutable::pinned(&binary, &digest).unwrap();
        let plan = HelperPlan {
            read_only: Vec::new(),
            read_write: Vec::new(),
            sockets: Vec::new(),
            network: NetworkPolicy::None,
            env: Vec::new(),
            tty: false,
        };
        let error = match start(&plan, &executable) {
            Ok(_) => panic!("unsupported helper start must refuse"),
            Err(error) => error,
        };
        assert_eq!(error, UNSUPPORTED_HELPER);
    }
}
