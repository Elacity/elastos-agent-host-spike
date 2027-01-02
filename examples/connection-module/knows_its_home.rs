//! The connection of `same_computer.rs` for one kind of Home only: a released ElastOS, whose release was signed by the
//! key that this module knows, and which says so afresh at every start. docs/CONNECTION_MODULE.md has the contract.
//!
//! Build it with `cargo build --release -p elastos-home-proof --example knows_its_home`, in the folder `elastos`.
//! Put the public name of your own signing key into `HOME` first.
//!
//! This keeps a changed or a home-made program from using the module by accident. It does not hold off a Home
//! that wants to cheat: a module runs in Home's memory, and Home can change it there. So keep no secret in a module.
use std::ffi::c_void;

use elastos_home_proof::{Check, Door, Expected, Home, Refusal, Said, VERSION};

#[path = "same_computer.rs"]
mod same_computer;

static HOME: Door = Door::new(Expected {
    // The key that signs the releases of ElastOS, from docs/INSTALL.md.
    release_keys: &["did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe"],
    publisher: "did:key:the-key-that-signs-this-module",
    module: "knows-its-home",
});

/// The number for Home when nobody asked, or something else went wrong here.
const NOT_NOW: i32 = 100;

unsafe extern "C" fn challenge(bytes: *mut u8) -> i32 {
    match HOME.ask() {
        Some(fresh) => {
            // The contract gives room for 32 bytes.
            unsafe { bytes.copy_from_nonoverlapping(fresh.as_ptr(), fresh.len()) };
            0
        }
        None => NOT_NOW,
    }
}

unsafe extern "C" fn check(home: *const Home) -> i32 {
    let checked = match unsafe { Said::read(home) } {
        Some(said) => HOME.check(&said),
        None => Err(Refusal::NotFresh),
    };
    checked.map_or_else(|refusal| refusal as i32, |()| 0)
}

#[repr(C)]
pub struct Module {
    size: u32,
    version: u32,
    start: unsafe extern "C" fn(*const Host, *mut *mut c_void) -> i32,
    send: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
    stop: unsafe extern "C" fn(*mut c_void),
}

/// Only the part that is read here.
#[repr(C)]
pub struct Host {
    size: u32,
    version: u32,
    context: *mut c_void,
    own_key: *const u8,
}

fn line() -> &'static Module {
    // Both files write the table as the contract has it.
    unsafe { &*same_computer::elastos_carrier_library_v1().cast() }
}

/// A Home that does not know `elastos_carrier_home_v1` never asked, and gets no further than this.
unsafe extern "C" fn start(host: *const Host, handle: *mut *mut c_void) -> i32 {
    if !HOME.lets_in(unsafe { &*(*host).own_key.cast() }) {
        return NOT_NOW;
    }
    unsafe { (line().start)(host, handle) }
}

unsafe extern "C" fn send(handle: *mut c_void, peer: *const u8, packet: *const u8, length: usize) {
    unsafe { (line().send)(handle, peer, packet, length) }
}

unsafe extern "C" fn stop(handle: *mut c_void) {
    unsafe { (line().stop)(handle) }
}

static MODULE: Module = Module {
    size: std::mem::size_of::<Module>() as u32,
    version: 1,
    start,
    send,
    stop,
};

static CHECK: Check = Check {
    size: std::mem::size_of::<Check>() as u32,
    version: VERSION,
    challenge,
    check,
};

#[no_mangle]
pub extern "C" fn elastos_carrier_library_v1() -> *const Module {
    &MODULE
}

#[no_mangle]
pub extern "C" fn elastos_carrier_home_v1() -> *const Check {
    &CHECK
}
