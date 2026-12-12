use super::{materialize, prepare_storage, Command, Network, Path, Role, CONFINEMENT_REFUSAL};
use std::os::unix::{ffi::OsStrExt, process::CommandExt};

unsafe extern "C" {
    fn sandbox_check(
        pid: libc::pid_t,
        operation: *const libc::c_char,
        filter: libc::c_int,
        ...
    ) -> libc::c_int;
}

const PROFILE: &str = "\
(version 1)
(deny default)
(deny network*)
(allow process-exec (literal (param \"EXECUTABLE\")))
(allow file-read* (literal (param \"EXECUTABLE\")) (subpath \"/usr/lib\") (subpath \"/System/Library\"))
(allow file-read* (literal \"/\"))
(allow file-read* file-write-data (literal \"/dev/null\"))
(allow file-read* (literal \"/dev/urandom\"))
(allow sysctl-read)
";

fn preflight() -> Result<libc::c_int, &'static str> {
    // An arbitrary inherited profile is not proof of this role's policy.
    if unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) } != 0
        || unsafe { libc::access(c"/usr/bin/sandbox-exec".as_ptr(), libc::X_OK) } != 0
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    let mut max_fd: libc::c_int = 0;
    let mut len = std::mem::size_of_val(&max_fd);
    if unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&mut max_fd as *mut libc::c_int).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || max_fd <= 0
        || len != std::mem::size_of_val(&max_fd)
    {
        return Err(CONFINEMENT_REFUSAL);
    }
    Ok(max_fd)
}

pub(super) fn build(
    executable: &Path,
    home: Option<&Path>,
    role: &Role,
) -> Result<Command, &'static str> {
    let launcher = Path::new("/usr/bin/sandbox-exec");
    let (max_fd, webspace) = prepare_storage(home, preflight)?;
    materialize(role)?;
    let mut binding = std::ffi::OsString::from("EXECUTABLE=");
    binding.push(executable);
    let mut profile = PROFILE.to_owned();
    if webspace.is_some() {
        profile.push_str("(allow file-read* file-write-data file-write-create file-write-unlink (subpath (param \"WEBSPACE\")))\n");
    }
    extend_profile(&mut profile, role)?;
    let mut command = Command::new(launcher);
    command
        .env_clear()
        .args(["-p", &profile, "-D"])
        .arg(binding);
    if let Some(root) = webspace {
        let mut binding = std::ffi::OsString::from("WEBSPACE=");
        binding.push(root.path);
        command.arg("-D").arg(binding);
    }
    if role.network == Network::Ipfs {
        if let Some(kubo) = role.executables.first() {
            command.env("ELASTOS_IPFS_KUBO_PATH", kubo);
        }
    }
    for (name, value) in &role.preserved_env {
        command.env(name, value);
    }
    command.arg(executable);
    let argv_bytes = launcher.as_os_str().as_bytes().len()
        + 1
        + command
            .get_args()
            .map(|arg| arg.as_bytes().len() + 1)
            .sum::<usize>()
        + 7 * std::mem::size_of::<*const libc::c_char>();
    let arg_max = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
    if arg_max <= 0 || argv_bytes > arg_max as usize / 2 {
        return Err(CONFINEMENT_REFUSAL);
    }

    unsafe {
        command.pre_exec(move || {
            for fd in 3..max_fd {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(command)
}

fn quote(path: &Path) -> Result<String, &'static str> {
    let text = path.to_str().ok_or(CONFINEMENT_REFUSAL)?;
    Ok(format!("\"{text}\""))
}

fn extend_profile(profile: &mut String, role: &Role) -> Result<(), &'static str> {
    if matches!(role.network, Network::Exit | Network::Ipfs) {
        // The same two lines the chain provider measured on this Mac.
        profile.push_str(
            "(allow network-outbound (remote unix-socket (literal \"/private/var/run/mDNSResponder\")) (remote ip))\n",
        );
        profile
            .push_str("(allow file-read* (literal \"/var\") (literal \"/var/run/resolv.conf\"))\n");
    }
    if role.network == Network::Loopback {
        // TCP to the loopback name and to 127.0.0.1. The ip filter is what
        // connect() to a numeric address matches. UDP stays denied: the deny
        // is last, and Seatbelt keeps the last matching rule.
        profile.push_str("(allow network-outbound (remote tcp \"localhost:*\"))\n");
        profile.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
        profile.push_str("(deny network-outbound (remote udp \"*:*\"))\n");
    }
    if role.network == Network::LoopbackBind {
        // Bind and accept on loopback, including the numeric address. The
        // UDP denies are last, so the ip filters do not open UDP.
        // Seatbelt's host filter accepts only "*" or "localhost". "localhost"
        // also matches 0.0.0.0, and a later deny of "*" denies 127.0.0.1
        // with it. A foreign address stays denied. Linux refuses 0.0.0.0 in
        // the supervisor.
        profile.push_str("(allow network-bind (local tcp \"localhost:*\"))\n");
        profile.push_str("(allow network-bind (local ip \"localhost:*\"))\n");
        profile.push_str("(allow network-inbound (local tcp \"localhost:*\"))\n");
        profile.push_str("(allow network-inbound (local ip \"localhost:*\"))\n");
        profile.push_str("(allow network-outbound (remote tcp \"localhost:*\"))\n");
        profile.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
        profile.push_str("(deny network-bind (local udp \"*:*\"))\n");
        profile.push_str("(deny network-inbound (local udp \"*:*\"))\n");
        profile.push_str("(deny network-outbound (remote udp \"*:*\"))\n");
    }
    if role.network == Network::Ipfs {
        profile.push_str("(allow network-bind (local ip \"*:*\"))\n");
        profile.push_str("(allow network-bind (local tcp \"*:*\"))\n");
        profile.push_str("(allow network-bind (local udp \"*:*\"))\n");
        // listen() is network-inbound, and TcpListener::bind listens.
        // The API accepts on 127.0.0.1. localhost matches that address.
        // Inbound stays on localhost: a wildcard would accept on every
        // interface the bind rule already permits.
        profile.push_str("(allow network-inbound (local tcp \"localhost:*\"))\n");
        profile.push_str("(allow network-inbound (local ip \"localhost:*\"))\n");
    }
    if role.children {
        profile.push_str("(allow process-fork)\n");
        profile.push_str("(allow signal (target children))\n");
        // A helper that calls setsid is still inside this sandbox. The
        // provider may signal that descendant. Processes outside the
        // sandbox stay denied.
        profile.push_str("(allow signal (target same-sandbox))\n");
    }
    for path in &role.executable_trees {
        let path = quote(path)?;
        profile.push_str(&format!("(allow process-exec (subpath {path}))\n"));
        profile.push_str(&format!("(allow file-read* (subpath {path}))\n"));
    }
    for path in &role.executables {
        let path = quote(path)?;
        profile.push_str(&format!("(allow process-exec (literal {path}))\n"));
        profile.push_str(&format!("(allow file-read* (literal {path}))\n"));
    }
    for path in role.writable_dirs.iter().chain(role.existing_writes.iter()) {
        let path = quote(path)?;
        profile.push_str(&format!(
            "(allow file-read* file-write* (subpath {path}))\n"
        ));
    }
    for path in role.read_dirs.iter().chain(role.required_read_dirs.iter()) {
        let path = quote(path)?;
        profile.push_str(&format!("(allow file-read* (subpath {path}))\n"));
    }
    for path in &role.files {
        let path = quote(path)?;
        profile.push_str(&format!(
            "(allow file-read* file-write-data file-write-create file-write-unlink (literal {path}))\n"
        ));
    }
    for path in &role.read_files {
        let path = quote(path)?;
        profile.push_str(&format!("(allow file-read* (literal {path}))\n"));
    }
    for path in &role.literal_reads {
        let path = quote(path)?;
        profile.push_str(&format!("(allow file-read* (literal {path}))\n"));
    }
    for path in &role.metadata_dirs {
        let path = quote(path)?;
        profile.push_str(&format!("(allow file-read-metadata (subpath {path}))\n"));
    }
    for path in &role.metadata_literals {
        let path = quote(path)?;
        profile.push_str(&format!("(allow file-read-metadata (literal {path}))\n"));
    }
    for path in &role.sockets {
        let path = quote(path)?;
        profile.push_str(&format!(
            "(allow network-bind (local unix-socket (literal {path})))\n"
        ));
        profile.push_str(&format!(
            "(allow network-outbound (remote unix-socket (literal {path})))\n"
        ));
        profile.push_str(&format!(
            "(allow network-inbound (local unix-socket (literal {path})))\n"
        ));
        profile.push_str(&format!(
            "(allow file-read* file-write-data file-write-create file-write-unlink (literal {path}))\n"
        ));
    }
    for path in &role.socket_dirs {
        let path = quote(path)?;
        profile.push_str(&format!("(allow file-read-metadata (subpath {path}))\n"));
    }
    for path in &role.denies {
        let path = quote(path)?;
        profile.push_str(&format!("(deny file-read* file-write* (literal {path}))\n"));
    }
    for path in &role.deny_trees {
        let path = quote(path)?;
        profile.push_str(&format!("(deny file-read* file-write* (subpath {path}))\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn root_read_is_literal() {
        assert!(super::PROFILE
            .lines()
            .any(|line| line == r#"(allow file-read* (literal "/"))"#));
        assert!(!super::PROFILE.contains(r#"(subpath "/")"#));
        let mut profile = super::PROFILE.to_owned();
        super::extend_profile(&mut profile, &super::Role::default()).unwrap();
        assert_eq!(profile, super::PROFILE);
        assert!(!profile.contains("(allow network*)"));
    }

    #[test]
    fn ancestor_metadata_is_a_literal() {
        let role = super::Role {
            metadata_literals: vec![std::path::PathBuf::from("/private/var/example")],
            ..super::Role::default()
        };
        let mut profile = super::PROFILE.to_owned();
        super::extend_profile(&mut profile, &role).unwrap();
        assert!(profile.contains("(allow file-read-metadata (literal \"/private/var/example\"))\n"));
        assert!(!profile.contains("(subpath \"/private/var/example\")"));
    }

    #[test]
    fn loopback_profile_is_tcp_to_localhost_without_dns_or_bind() {
        let role = super::Role {
            network: super::Network::Loopback,
            ..super::Role::default()
        };
        let mut profile = super::PROFILE.to_owned();
        super::extend_profile(&mut profile, &role).unwrap();
        assert!(profile.contains("(allow network-outbound (remote tcp \"localhost:*\"))"));
        assert!(profile.contains("(allow network-outbound (remote ip \"localhost:*\"))"));
        assert!(profile.contains("(deny network-outbound (remote udp \"*:*\"))"));
        assert!(!profile.contains("mDNSResponder"));
        assert!(!profile.contains("(remote ip))"));
        assert!(!profile.contains("network-bind"));
        only_dev_null_is_writable(&profile);
    }

    #[test]
    fn availability_profile_keeps_measured_egress_and_does_not_bind() {
        let role = super::Role {
            network: super::Network::Exit,
            ..super::Role::default()
        };
        let mut profile = super::PROFILE.to_owned();
        super::extend_profile(&mut profile, &role).unwrap();
        assert!(profile.contains(
            "(allow network-outbound (remote unix-socket (literal \"/private/var/run/mDNSResponder\")) (remote ip))"
        ));
        assert!(!profile.contains("network-bind"));
        only_dev_null_is_writable(&profile);
        assert!(!profile.contains("localhost:*"));
    }

    #[test]
    fn loopback_bind_profile_is_tcp_on_localhost_and_denies_udp() {
        let role = super::Role {
            network: super::Network::LoopbackBind,
            ..super::Role::default()
        };
        let mut profile = super::PROFILE.to_owned();
        super::extend_profile(&mut profile, &role).unwrap();
        assert!(profile.contains("(allow network-bind (local tcp \"localhost:*\"))"));
        assert!(profile.contains("(allow network-bind (local ip \"localhost:*\"))"));
        assert!(profile.contains("(allow network-inbound (local tcp \"localhost:*\"))"));
        assert!(profile.contains("(deny network-bind (local udp \"*:*\"))"));
        assert!(profile.contains("(deny network-outbound (remote udp \"*:*\"))"));
        assert!(!profile.contains("mDNSResponder"));
        assert!(!profile.contains("(remote ip))"));
        only_dev_null_is_writable(&profile);
        assert!(profile.contains("(allow file-read* (literal \"/dev/urandom\"))"));
    }

    #[test]
    fn ipfs_profile_listens_on_localhost() {
        let role = super::Role {
            network: super::Network::Ipfs,
            children: true,
            ..super::Role::default()
        };
        let mut profile = super::PROFILE.to_owned();
        super::extend_profile(&mut profile, &role).unwrap();
        assert!(profile.contains("(allow network-bind (local tcp \"*:*\"))"));
        assert!(profile.contains("(allow network-inbound (local tcp \"localhost:*\"))"));
        assert!(profile.contains("(allow network-inbound (local ip \"localhost:*\"))"));
        assert!(!profile.contains("(allow network-inbound (local tcp \"*:*\"))"));
        assert!(!profile.contains("(allow network-inbound (local ip \"*:*\"))"));
        assert!(!profile.contains("(allow network-inbound (local udp"));
    }

    fn only_dev_null_is_writable(profile: &str) {
        let writes: Vec<_> = profile
            .lines()
            .filter(|line| line.contains("file-write"))
            .collect();
        assert_eq!(
            writes,
            ["(allow file-read* file-write-data (literal \"/dev/null\"))"]
        );
    }
}
