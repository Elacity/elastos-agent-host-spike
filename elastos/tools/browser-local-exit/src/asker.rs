//! Which process is at the other end of a local socket, as the system says it.
use std::ffi::{c_int, c_void};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

extern "C" {
    fn getsockopt(
        socket: c_int,
        level: c_int,
        name: c_int,
        value: *mut c_void,
        length: *mut u32,
    ) -> c_int;
}

/// `SOL_LOCAL` and `LOCAL_PEERPID`: one process id.
#[cfg(target_os = "macos")]
const PEER: (c_int, c_int, usize) = (0, 2, 1);
/// `SOL_SOCKET` and `SO_PEERCRED`: process, user and group id.
#[cfg(target_os = "linux")]
const PEER: (c_int, c_int, usize) = (1, 17, 3);

pub fn is_process(stream: &UnixStream, expected: u32) -> Result<(), String> {
    let (level, name, fields) = PEER;
    let mut found = [0i32; 3];
    let size = (fields * size_of::<i32>()) as u32;
    let mut length = size;
    // SAFETY: the array has room for `length` bytes, and the socket is open.
    let answer = unsafe {
        let value = found.as_mut_ptr().cast();
        getsockopt(stream.as_raw_fd(), level, name, value, &mut length)
    };
    if answer != 0 || length != size || u32::try_from(found[0]) != Ok(expected) {
        return Err("another program asked, and got no answer".to_string());
    }
    Ok(())
}
