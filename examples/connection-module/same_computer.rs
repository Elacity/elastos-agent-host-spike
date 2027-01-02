//! A connection module for Homes on one computer: the smallest one that works, and the one the tests use.
//!
//! Build it with `rustc --edition 2021 -O -C panic=abort --crate-type cdylib same_computer.rs`.
//! The contract is docs/CONNECTION_MODULE.md. It needs no crate and no ElastOS code.
//!
//! Every Home here has a UDP port of its own on 127.0.0.1, worked out from its public key. A packet on the wire is
//! the sender's key and then the bytes that Home gave.
use std::ffi::c_void;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

#[repr(C)]
pub struct Host {
    size: u32,
    version: u32,
    context: *mut c_void,
    own_key: *const u8,
    deliver: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
}

#[repr(C)]
pub struct Module {
    size: u32,
    version: u32,
    start: unsafe extern "C" fn(*const Host, *mut *mut c_void) -> i32,
    send: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
    stop: unsafe extern "C" fn(*mut c_void),
}

struct Line {
    socket: UdpSocket,
    own: [u8; 32],
    ended: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

/// What the reading thread needs of the host. Home keeps it valid until the process ends.
struct Inbox(
    *mut c_void,
    unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
);
unsafe impl Send for Inbox {}

fn port(key: &[u8; 32]) -> u16 {
    20_000 + u16::from_be_bytes([key[0], key[1]]) % 20_000
}

unsafe extern "C" fn start(host: *const Host, handle: *mut *mut c_void) -> i32 {
    let host = &*host;
    if host.version != 1 {
        return 1;
    }
    let own = *host.own_key.cast::<[u8; 32]>();
    let Ok(socket) = UdpSocket::bind(("127.0.0.1", port(&own))) else {
        return 2;
    };
    let Ok(incoming) = socket.try_clone() else {
        return 3;
    };
    if incoming
        .set_read_timeout(Some(Duration::from_millis(200)))
        .is_err()
    {
        return 3;
    }
    let ended = Arc::new(AtomicBool::new(false));
    let (inbox, stop) = (Inbox(host.context, host.deliver), ended.clone());
    let reader = std::thread::spawn(move || {
        let inbox = inbox;
        let mut buffer = [0u8; 4096];
        while !stop.load(Ordering::Acquire) {
            if let Ok((length, _)) = incoming.recv_from(&mut buffer) {
                if length > 32 {
                    unsafe {
                        (inbox.1)(inbox.0, buffer.as_ptr(), buffer[32..].as_ptr(), length - 32)
                    }
                }
            }
        }
    });
    let reader = Some(reader);
    *handle = Box::into_raw(Box::new(Line {
        socket,
        own,
        ended,
        reader,
    }))
    .cast();
    0
}

unsafe extern "C" fn send(handle: *mut c_void, peer: *const u8, packet: *const u8, length: usize) {
    let line = &*handle.cast::<Line>();
    let mut wire = line.own.to_vec();
    wire.extend_from_slice(std::slice::from_raw_parts(packet, length));
    // A packet that cannot be sent is lost. Home sends it again.
    let _ = line
        .socket
        .send_to(&wire, ("127.0.0.1", port(&*peer.cast())));
}

unsafe extern "C" fn stop(handle: *mut c_void) {
    let mut line = Box::from_raw(handle.cast::<Line>());
    line.ended.store(true, Ordering::Release);
    if let Some(reader) = line.reader.take() {
        let _ = reader.join();
    }
}

static MODULE: Module = Module {
    size: std::mem::size_of::<Module>() as u32,
    version: 1,
    start,
    send,
    stop,
};

// `knows_its_home.rs` takes this file with it and has its own function of this name.
#[cfg_attr(not(knows_its_home), no_mangle)]
pub extern "C" fn elastos_carrier_library_v1() -> *const Module {
    &MODULE
}
