//! Refusal-only bootstrap. Home keeps agent execution until lifetime supervision lands.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn main() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    elastos_component_worker::watch_home()?;
    use std::io::{Read, Write};
    let mut input = std::io::stdin().lock();
    let mut verified = [0; 25];
    input.read_exact(&mut verified)?;
    if &verified != b"{\"op\":\"launch_verified\"}\n" {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    // Linux exec and parent identity verification finish before dump suppression.
    #[cfg(target_os = "linux")]
    let protected = unsafe {
        libc::prctl(
            libc::PR_SET_DUMPABLE,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        )
    };
    #[cfg(target_os = "macos")]
    let protected = unsafe { libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0) };
    if protected != 0 {
        let error = std::io::Error::last_os_error();
        std::io::stdout().write_all(b"{\"ready\":false}\n")?;
        return Err(error);
    }
    std::io::stdout().write_all(b"{\"ready\":true}\n")?;
    // S1 accepts no Load, grant, code or application data.
    let mut next = [0];
    if input.read(&mut next)? != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(all(
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]
fn main() {
    std::process::exit(1);
}
