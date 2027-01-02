//! The disk that this computer started from, and other disks.

use super::sys;
use crate::table;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Disk {
    /// As Linux calls it, for example `vda`.
    name: String,
    parts: Vec<table::Part>,
}

impl Disk {
    /// The device of the part with this name.
    pub fn part(&self, name: &str) -> Result<String, String> {
        let mut found = self.parts.iter().filter(|part| part.name == name);
        let (Some(part), None) = (found.next(), found.next()) else {
            return Err(format!("the disk has not exactly one part {name}"));
        };
        device_of(&self.name, part.number)
            .ok_or_else(|| format!("the part {name} of the disk is not there"))
    }

    pub fn open(&self, name: &str, write: bool) -> Result<File, String> {
        let path = self.part(name)?;
        // Without O_EXCL a mounted part could be opened for writing too.
        let only = if write { libc::O_EXCL } else { 0 };
        OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(only)
            .open(&path)
            .map_err(|error| format!("{path}: {error}"))
    }

    pub fn room(&self, name: &str) -> Result<u64, String> {
        self.open(name, false)?
            .seek(SeekFrom::End(0))
            .map_err(|error| error.to_string())
    }
}

fn device_of(disk: &str, number: usize) -> Option<String> {
    fs::read_dir(format!("/sys/block/{disk}"))
        .ok()?
        .flatten()
        .find(|entry| {
            fs::read_to_string(entry.path().join("partition"))
                .is_ok_and(|text| text.trim() == number.to_string())
        })
        .map(|entry| format!("/dev/{}", entry.file_name().to_string_lossy()))
}

fn read_table(disk: &str) -> Option<Vec<table::Part>> {
    let file = File::open(format!("/dev/{disk}")).ok()?;
    let mut head = [0; table::HEAD];
    file.read_exact_at(&mut head, 0).ok()?;
    let (first, count, length) = table::rows_at(&head)?;
    let mut rows = vec![0; count * length];
    file.read_exact_at(&mut rows, first).ok()?;
    Some(table::parts(&rows, length))
}

fn disks() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The disk that holds the part with this number. A disk may take a moment, so
/// this waits until Linux makes a new device, and looks again.
pub fn wait_for(part: &str, longest: Duration) -> Result<Disk, String> {
    let watch = sys::Watch::new("/dev")?;
    let end = Instant::now() + longest;
    loop {
        let mut found = Vec::new();
        for name in disks() {
            if let Some(parts) = read_table(&name) {
                if parts.iter().any(|one| one.id == part) && device_of(&name, 1).is_some() {
                    found.push(Disk { name, parts });
                }
            }
        }
        match found.len() {
            1 => return Ok(found.remove(0)),
            0 => {}
            _ => return Err("two disks with the same system are connected. Take one away".into()),
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || !watch.wait(left)? {
            return Err("its disk does not answer".into());
        }
    }
}

/// An update on a disk that somebody has connected: a file with this name.
const UPDATE: &str = "elastos.upd";

/// Look at the other disks for an update and hand it to `take`. They are open
/// for reading only, and nothing on them can run.
pub fn with_update<T>(
    own: &Disk,
    take: impl Fn(&mut File) -> Result<T, String>,
) -> Result<T, String> {
    fs::create_dir_all("/run/update").map_err(|error| error.to_string())?;
    for disk in disks().into_iter().filter(|name| *name != own.name) {
        let parts = fs::read_dir(format!("/sys/block/{disk}"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().join("partition").exists())
            .map(|entry| entry.file_name().to_string_lossy().into_owned());
        for device in parts.chain([disk.clone()]).collect::<Vec<_>>() {
            let mounted = ["vfat", "exfat"].iter().any(|kind| {
                let flags = sys::PLAIN | libc::MS_RDONLY;
                sys::mount(&format!("/dev/{device}"), "/run/update", kind, flags, "").is_ok()
            });
            if !mounted {
                continue;
            }
            let done = match File::open(PathBuf::from("/run/update").join(UPDATE)) {
                Ok(mut file) => Some(take(&mut file)),
                Err(_) => None,
            };
            sys::unmount("/run/update")?;
            if let Some(done) = done {
                return done;
            }
        }
    }
    Err(format!(
        "no connected disk has a file with the name {UPDATE}"
    ))
}
