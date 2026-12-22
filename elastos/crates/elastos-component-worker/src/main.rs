//! Confined admitted-load worker. Home retains execution authority.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "load.rs"]
mod load;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod large_blocks;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[global_allocator]
static ALLOCATOR: large_blocks::LargeBlocks = large_blocks::LargeBlocks;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use elastos_compute::providers::run_v1;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn main() -> std::io::Result<()> {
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
    load::set_stdin_nonblocking()?;
    let mut output = std::io::stdout();
    output.write_all(b"{\"ready\":true}\n")?;
    output.flush()?;
    load::serve(input, output)
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(all(
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]
pub fn main() {
    std::process::exit(1);
}
