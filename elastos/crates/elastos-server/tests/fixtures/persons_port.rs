//! The one port of a Home that a person starts: two of them cannot run side by
//! side on a computer. Whoever starts one in a test holds this lock until that
//! Home has ended. It is the file that the installed journeys lock as well
//! (`alone` in scripts/v3-acceptance/run.py), so neither takes the port from
//! the other on a computer that several people test on.
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub fn persons_port() -> std::fs::File {
    let home = std::env::var_os("HOME").expect("a home folder");
    let folder = std::path::Path::new(&home).join(".cache/elastos-v3-acceptance");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .unwrap();
    let turn = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(folder.join("port-8090.lock"))
        .unwrap();
    turn.lock().unwrap();
    turn
}
