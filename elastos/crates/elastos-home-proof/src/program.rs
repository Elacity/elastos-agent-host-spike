//! The program that runs, read by the module itself and not told by Home.

use std::fs::File;
use std::io::{self, Read as _};

use sha2::{Digest, Sha256};

pub(super) fn digest() -> io::Result<String> {
    let mut program = open()?;
    let mut digest = Sha256::new();
    let mut part = vec![0u8; 1024 * 1024];
    loop {
        match program.read(&mut part) {
            Ok(0) => return Ok(hex::encode(digest.finalize())),
            Ok(length) => digest.update(&part[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Linux names the running file itself here, also when an update has put
/// another one in its place.
#[cfg(target_os = "linux")]
fn open() -> io::Result<File> {
    File::open("/proc/self/exe")
}

#[cfg(not(target_os = "linux"))]
fn open() -> io::Result<File> {
    File::open(std::env::current_exe()?)
}
