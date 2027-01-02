//! The way into Home for the computer that runs this box as a virtual machine.
//!
//! Home listens inside the box only. A virtual machine has a direct line to the
//! computer that it runs on (vsock); this passes each call on that line to Home.
//! On a box of its own there is no such line, and nothing listens.

use std::fs::File;
use std::io;
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

const PORT: u32 = 8090;
const MOST: usize = 128;

/// Whether the line exists. The threads live as long as the box.
pub fn open() -> bool {
    let Ok(line) = listen() else { return false };
    thread::spawn(move || {
        let open = Arc::new(AtomicUsize::new(0));
        loop {
            // SAFETY: the descriptor is open; the caller's address is not asked.
            let call = unsafe {
                libc::accept4(
                    line.as_raw_fd(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    libc::SOCK_CLOEXEC,
                )
            };
            if call < 0 {
                continue;
            }
            // SAFETY: Linux just gave us this descriptor.
            let call = File::from(unsafe { OwnedFd::from_raw_fd(call) });
            if open.load(Ordering::Relaxed) >= MOST {
                continue; // closes the call
            }
            open.fetch_add(1, Ordering::Relaxed);
            let open = open.clone();
            thread::spawn(move || {
                let _ = pass_on(call);
                open.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    true
}

fn listen() -> io::Result<OwnedFd> {
    // SAFETY: plain numbers; Linux gives a new descriptor or -1.
    let made = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if made < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Linux just gave us this descriptor.
    let line = unsafe { OwnedFd::from_raw_fd(made) };
    // SAFETY: all fields are plain numbers, so zero is a value.
    let mut at: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    at.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    at.svm_port = PORT;
    at.svm_cid = libc::VMADDR_CID_ANY;
    let length = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;
    // SAFETY: `at` lives through the call and its length goes with it.
    let bound = unsafe {
        libc::bind(
            line.as_raw_fd(),
            (&at as *const libc::sockaddr_vm).cast(),
            length,
        ) == 0
            && libc::listen(line.as_raw_fd(), 64) == 0
            && has_a_line()
    };
    if bound {
        Ok(line)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Linux takes the address also when no line exists. Its own number says so.
fn has_a_line() -> bool {
    std::fs::read_dir("/sys/bus/virtio/drivers/vmw_vsock_virtio_transport").is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("virtio"))
    })
}

fn pass_on(call: File) -> io::Result<()> {
    let home = TcpStream::connect(("127.0.0.1", PORT as u16))?;
    let (mut from_call, mut to_home) = (call.try_clone()?, home.try_clone()?);
    let there = thread::spawn(move || {
        let _ = io::copy(&mut from_call, &mut to_home);
        let _ = to_home.shutdown(Shutdown::Write);
    });
    let (mut from_home, mut to_call) = (home, call);
    let _ = io::copy(&mut from_home, &mut to_call);
    // SAFETY: an open descriptor and a number. It also ends the other thread.
    unsafe { libc::shutdown(to_call.as_raw_fd(), libc::SHUT_RDWR) };
    let _ = there.join();
    Ok(())
}
