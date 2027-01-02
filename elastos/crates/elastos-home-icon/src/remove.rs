//! Takes Home off this computer completely. What belongs to the release and
//! what must never be touched follows `uninstall_files` in
//! `scripts/install.sh`; a test compares both lists. First everything is
//! looked at, then Home stops, and only then something is removed.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::place::{installation, me, Installation, Place, ID, NAME};
use crate::words::{self, Trouble};
use crate::{process, system};

mod updates;

/// What a release installs in the data folder. Everything else there belongs
/// to the person.
pub const RELEASE_FILES: [&str; 12] = [
    "bin",
    "capsules",
    "libexec",
    "tools",
    "scripts",
    "browser-vm/image-set",
    "model-catalog.json",
    "components.json",
    "sources.json",
    "installation",
    "update-controller",
    "release-archives",
];
/// What Home keeps for a full disk, as `disk_reserve.rs` of the Runtime names it.
const RESERVE: &str = "ElastOS/System/full-disk-reserve";
/// What every install, update and removal holds, beside Home's program.
const LOCK: &str = ".elastos.install.lock";
const PROFILE_MARKER: &str = "# Added by the ElastOS installer";
const BROWSER_ACCESS: &str = "/usr/local/lib/elastos/browser-vm-linux-network.py";
const PACKAGE: &str = "elastos-home";
const PACKAGE_FOLDER: &str = "/usr/lib/elastos-home";

fn look(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Gives up what Home keeps for a full disk. As in `scripts/install.sh`, a link
/// or something of another person on the way there leads out of Home's folder, so
/// nothing is removed.
fn give_up_reserve(data: &Path) -> bool {
    let mine = |path: &Path| {
        let found = look(path).ok().flatten();
        found.is_some_and(|found| !found.is_symlink() && found.uid() == me())
    };
    let mut path = data.to_owned();
    for part in Path::new(RESERVE) {
        if !mine(&path) {
            return false;
        }
        path.push(part);
    }
    mine(&path) && fs::remove_file(path).is_ok()
}

/// A person who may not store more on this computer has a full disk too.
fn disk_is_full(error: &io::Error) -> bool {
    use io::ErrorKind::{QuotaExceeded, StorageFull};
    matches!(error.kind(), StorageFull | QuotaExceeded)
}

/// Work that finds no room gets what Home keeps for a full disk, once.
fn with_room<T>(data: &Path, work: impl Fn() -> io::Result<T>) -> io::Result<T> {
    work().or_else(
        |error| match disk_is_full(&error) && give_up_reserve(data) {
            true => work(),
            false => Err(error),
        },
    )
}

/// Refuses a data folder that is a link, belongs to somebody else or holds the
/// home folder. `false` when there is none.
fn check_data(place: &Place) -> Result<bool, String> {
    let shown = place.data.display();
    let Some(found) = look(&place.data).map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    if !found.is_dir() {
        return Err(format!("{shown} is a link or a file, not Home's folder."));
    }
    if found.uid() != me() {
        return Err(format!("{shown} belongs to somebody else."));
    }
    let real = fs::canonicalize(&place.data).map_err(|e| e.to_string())?;
    if real.file_name().is_none_or(|name| name != "elastos") {
        return Err(format!("{shown} is not Home's folder."));
    }
    let real_home = fs::canonicalize(&place.home).map_err(|e| e.to_string())?;
    for path in place.home.ancestors().chain(real_home.ancestors()) {
        let above = fs::metadata(path).map_err(|e| e.to_string())?;
        if (above.dev(), above.ino()) == (found.dev(), found.ino()) {
            return Err(format!("{shown} holds your home folder."));
        }
    }
    Ok(true)
}

fn release_entries(data: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries = Vec::new();
    'names: for name in RELEASE_FILES {
        let mut path = data.to_path_buf();
        for part in Path::new(name) {
            path.push(part);
            match look(&path).map_err(|e| e.to_string())? {
                None => continue 'names,
                Some(found) if found.is_symlink() => {
                    return Err(format!("{} is a link.", path.display()));
                }
                Some(_) => {}
            }
        }
        entries.push(path);
    }
    Ok(entries)
}

fn clear(path: &Path) -> io::Result<()> {
    system::gone(match look(path)? {
        Some(found) if found.is_dir() => fs::remove_dir_all(path),
        Some(_) => fs::remove_file(path),
        None => Ok(()),
    })
}

/// A shared XDG root can put personal files inside the cache or vice versa.
/// Only a separate cache tree belongs to the uninstaller.
fn separate_cache(place: &Place) -> io::Result<bool> {
    let Some(cache) = look(&place.cache)?.filter(fs::Metadata::is_dir) else {
        return Ok(true); // clear unlinks a final link without following it.
    };
    let path = fs::canonicalize(&place.cache)?;
    if fs::canonicalize(&place.home)?.starts_with(&path) {
        return Ok(false);
    }
    let Some(data) = look(&place.data)? else {
        return Ok(true);
    };
    let root = fs::canonicalize(&place.data)?;
    Ok((cache.dev(), cache.ino()) != (data.dev(), data.ino())
        && !root.starts_with(&path)
        && !path.starts_with(root))
}

fn clear_release(entry: &Path) -> io::Result<()> {
    if entry.ends_with("capsules")
        && look(entry)?.is_some_and(|found| found.is_dir())
        && look(&entry.join("by-cid"))?.is_some()
    {
        for item in fs::read_dir(entry)? {
            let item = item?;
            let name = item.file_name();
            if !name.as_encoded_bytes().eq_ignore_ascii_case(b"by-cid") {
                clear(&item.path())?;
            }
        }
        return Ok(());
    }
    clear(entry)
}

/// Gives the right to write in one folder back. The folder that was looked at
/// gets it, whatever has its name by then. A link is refused, and so, by the
/// system, is a sealed folder of somebody else: nothing has gone yet.
fn make_writable(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let opened = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(folder)?;
    let mode = opened.metadata()?.mode();
    if mode & 0o200 == 0 {
        opened.set_permissions(fs::Permissions::from_mode(mode | 0o200))?;
    }
    Ok(())
}

/// The folders of the engine are sealed. Only real folders get the right to
/// write back, so that they can go. A link is not followed.
fn unseal(folder: &Path) -> io::Result<()> {
    if !look(folder)?.is_some_and(|found| found.is_dir()) {
        return Ok(());
    }
    make_writable(folder)?;
    for entry in fs::read_dir(folder)? {
        unseal(&entry?.path())?;
    }
    Ok(())
}

/// Home may keep one entry in the key store of this computer. It opens nothing
/// without Home's folder, so a store that does not answer stops nothing.
fn forget_key_store(place: &Place, program: &Path) -> bool {
    let slot = "ElastOS/System/Auth/home-key-store.enc";
    if look(&place.data.join(slot)).is_ok_and(|found| found.is_none()) {
        return true;
    }
    let started = Command::new(program)
        .args(["security", "forget-key-store"])
        .env("ELASTOS_DATA_DIR", &place.data)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = started else {
        return false;
    };
    for _ in 0..600 {
        match child.try_wait() {
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            ended => return ended.is_ok_and(|status| status.is_some_and(|it| it.success())),
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// The other half of a Home that opens by itself lies beside its folder, whose
/// name `check_data` has proven. As in the installer, a link and what Home did
/// not put there stay. Returns what is left to do by hand.
fn forget_opening_key(beside: &Path) -> io::Result<Option<String>> {
    let shown = beside.display();
    match look(beside)? {
        Some(found) if found.is_symlink() => Ok(Some(format!(
            "{shown} is a link. What it points to stays. If this Home put its key there, delete it."
        ))),
        Some(found) if found.is_dir() => {
            system::gone(fs::remove_file(beside.join("key")))?;
            let stays = fs::remove_dir(beside).is_err();
            Ok(stays.then(|| {
                format!("{shown} holds something that Home did not put there, so it stays.")
            }))
        }
        _ => Ok(None),
    }
}

/// The installer never edits a profile, so neither does this: it names the
/// file that still holds the installer's one line.
fn profiles_with_a_line(home: &Path) -> Vec<String> {
    [".zprofile", ".bash_profile", ".bash_login", ".profile"]
        .into_iter()
        .filter(|name| {
            fs::read_to_string(home.join(name))
                .is_ok_and(|text| text.lines().any(|line| line.ends_with(PROFILE_MARKER)))
        })
        .map(str::to_owned)
        .collect()
}

/// Runs one command that only the computer's administrator may run. The
/// system asks for the password in its own window.
fn as_administrator(command: &[&str]) -> bool {
    Command::new("pkexec")
        .args(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Removes Home and this program. With `everything` also what the person has
/// in Home. Returns what still has to be done by hand, usually nothing.
pub fn remove(
    place: &Place,
    everything: bool,
    collect: &mut dyn FnMut(),
) -> Result<Vec<String>, String> {
    with_stop(place, everything, || process::stop(place, collect))
        .map_err(|trouble| trouble.exact().to_owned())
}

fn checked_entries(place: &Place) -> Result<Option<Vec<PathBuf>>, String> {
    if !check_data(place)? {
        return Ok(None);
    }
    if look(&place.data.join("managed-install"))
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err("An administrator set up this Home for the whole computer.".into());
    }
    release_entries(&place.data).map(Some)
}

/// The engine also has a child that may still be starting. Its stop belongs
/// inside the same two checks as the stop of a Home started elsewhere.
pub(super) fn with_stop(
    place: &Place,
    everything: bool,
    stop: impl FnOnce() -> Result<(), String>,
) -> Result<Vec<String>, Trouble> {
    use Trouble::{NotRemoved, RemovalPaused};

    checked_entries(place).map_err(RemovalPaused)?;
    let program = place.program();
    let folder = program
        .parent()
        .ok_or_else(|| RemovalPaused("Home's program has no folder.".into()))?;
    if look(&program)
        .map_err(|error| RemovalPaused(error.to_string()))?
        .is_some_and(|found| found.is_dir())
    {
        return Err(RemovalPaused(format!("{} is a folder.", program.display())));
    }
    let mut updates =
        updates::Updates::claim(folder, &place.data, &program).map_err(RemovalPaused)?;
    let before = checked_entries(place).map_err(RemovalPaused)?;
    // The page of a Home that is not ready offers Install. No start of a Home that
    // is ready goes on from this record, only the installer.
    let paused = |why: String| {
        let ready = matches!(installation(place), Installation::Ready { .. });
        RemovalPaused(match why == words::INTERRUPTED && !ready {
            true => words::INSTALL_CUT_OFF.into(),
            false => why,
        })
    };
    updates.check(before.is_some(), false).map_err(paused)?;
    stop().map_err(NotRemoved)?;
    if process::in_use(place) {
        return Err(NotRemoved(
            "Another command of Home is still running. Close it first.".into(),
        ));
    }
    let after = checked_entries(place).map_err(NotRemoved)?;
    updates.check(after.is_some(), true).map_err(paused)?;
    // The first approval lock may have added the controller to the release.
    let entries = checked_entries(place)
        .map_err(NotRemoved)?
        .unwrap_or_default();
    finish(place, everything, &program, &entries).map_err(NotRemoved)
}

fn finish(
    place: &Place,
    everything: bool,
    program: &Path,
    entries: &[PathBuf],
) -> Result<Vec<String>, String> {
    let mut left = Vec::new();
    if Path::new(BROWSER_ACCESS).exists() {
        let user = place.home.file_name().unwrap_or_default().to_string_lossy();
        let user = std::env::var("USER").unwrap_or(user.into_owned());
        let command = [
            "/usr/bin/python3",
            "-I",
            BROWSER_ACCESS,
            "remove",
            "--user",
            &user,
        ];
        if !as_administrator(&command) {
            left.push(format!(
                "A setting for Browser stays on this computer. An administrator removes it with: sudo {}",
                command.join(" ")
            ));
        }
    }

    let said = |path: &Path| {
        let path = path.display().to_string();
        move |error: io::Error| format!("{path}: {error}")
    };
    // An update that failed can leave a sealed engine in any folder of Home.
    // Every folder that goes is opened before the first file goes.
    let sealed = if everything {
        place.data.clone()
    } else {
        // Also the engine that a removal left there under another name.
        place.data.join("libexec")
    };
    unseal(&sealed).map_err(said(&sealed))?;
    if everything {
        let beside = place.data.with_file_name("elastos-opens-by-itself");
        left.extend(forget_opening_key(&beside).map_err(said(&beside))?);
    }
    let clear_cache = separate_cache(place).map_err(said(&place.cache))?;
    if everything && !forget_key_store(place, program) {
        left.push(
            "The key store of this computer can still have an entry called ElastOS Home key. \
             It opens nothing any more, and you can delete it there."
                .into(),
        );
    }
    clear(program).map_err(said(program))?;
    if everything {
        clear(&place.data).map_err(said(&place.data))?;
    } else {
        for entry in entries {
            clear_release(entry).map_err(said(entry))?;
        }
    }
    if clear_cache {
        clear(&place.cache).map_err(said(&place.cache))?;
    }

    // From here on this program removes itself.
    system::start_with_computer(place, false).map_err(|e| e.to_string())?;
    let entry = place.apps.join(format!("{ID}.desktop"));
    clear(&entry).map_err(said(&entry))?;
    if let Some(bundle) = place.bundle().filter(|_| system::settled(place)) {
        if clear(&bundle).is_err() {
            left.push(format!(
                "Move “{NAME}” from your Applications folder to the Trash."
            ));
        }
    }
    if place.exe.starts_with(PACKAGE_FOLDER)
        && !as_administrator(&["/usr/bin/dpkg", "--remove", PACKAGE])
    {
        left.push(format!("Remove “{NAME}” in your app for software too."));
    }
    for profile in profiles_with_a_line(&place.home) {
        left.push(format!(
            "One line in the file {profile} stays. It ends in “{PROFILE_MARKER}” and does nothing without Home."
        ));
    }
    // This removal holds it until its end, and another one may wait for it.
    let lock = program.with_file_name(LOCK);
    if !matches!(look(&lock), Ok(None)) {
        left.push(format!(
            "The empty file {} stays, so that an install and a removal never work at the same time. \
             You can delete it if you do not want Home again.",
            lock.display()
        ));
    }
    clear(&place.own).map_err(said(&place.own))?;
    Ok(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::write_whole;
    use crate::process::tests::{fake_home, said, start, wait_for};
    use std::os::fd::AsRawFd;

    thread_local! {
        /// On this thread the disk has no room until Home's reserve is gone.
        static FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Here it has none afterwards either.
        static STAYS_FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// What is there already needs no room.
    pub(super) fn disk_has_room(data: &Path, new: &Path) -> io::Result<()> {
        let full = STAYS_FULL.get() || (FULL.get() && data.join(RESERVE).exists());
        match full && !new.exists() {
            true => Err(io::ErrorKind::StorageFull.into()),
            false => Ok(()),
        }
    }

    fn furnished(root: &Path) -> Place {
        let place = fake_home(root);
        for name in RELEASE_FILES {
            let path = place.data.join(name);
            if !path.exists() {
                write_whole(&path.join("part"), b"release", 0o644).unwrap();
            }
        }
        for mine in [
            "Users/me/photo.jpg",
            "browser-vm/profiles/mine",
            "keys/wrapped",
            "backups/a",
        ] {
            write_whole(&place.data.join(mine), b"mine", 0o600).unwrap();
        }
        write_whole(&place.cache.join("objects/a"), b"", 0o644).unwrap();
        place.make_own().unwrap();
        write_whole(&place.log(), b"said", 0o600).unwrap();
        system::start_with_computer(&place, true).unwrap();
        place
    }

    fn mine(place: &Place) -> usize {
        [
            "Users/me/photo.jpg",
            "browser-vm/profiles/mine",
            "keys/wrapped",
            "backups/a",
        ]
        .iter()
        .filter(|path| fs::read(place.data.join(path)).is_ok_and(|bytes| bytes == b"mine"))
        .count()
    }

    #[test]
    fn home_goes_and_everything_that_is_mine_stays() {
        let root = tempfile::tempdir().unwrap();
        let place = furnished(root.path());
        let profile = format!("export PATH=x {PROFILE_MARKER}\n");
        write_whole(&root.path().join(".zprofile"), profile.as_bytes(), 0o644).unwrap();
        let mut child = start(&place);
        wait_for(|| process::running(&place));
        let left = remove(&place, false, &mut || drop(child.try_wait())).unwrap();
        assert_eq!(said(&place).last().unwrap(), "controller ended");
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left[0].contains(".zprofile"));
        let lock = place.program().with_file_name(LOCK);
        assert!(left[1].contains(&*lock.to_string_lossy()), "{left:?}");
        assert!(left[1].contains("You can delete it"), "{left:?}");
        assert_eq!(fs::read(&lock).unwrap(), b"");
        assert_eq!(mine(&place), 4);
        for name in RELEASE_FILES {
            assert!(!place.data.join(name).exists(), "{name} stayed");
        }
        for path in [&place.program(), &place.own, &place.cache] {
            assert!(!path.exists(), "{} stayed", path.display());
        }
        assert!(!system::starts_with_computer(&place));
        let bin = fs::read_dir(place.program().parent().unwrap()).unwrap();
        let bin: Vec<_> = bin.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(bin, [".elastos.install.lock"]);
        // A second time there is nothing left to do.
        remove(&place, false, &mut || {}).unwrap();
        assert!(!place.data.join("update-controller").exists());
        assert_eq!(mine(&place), 4);
    }

    #[test]
    fn keep_protects_overlapping_data_and_cache_folders() {
        for layout in 0..4 {
            let root = tempfile::tempdir().unwrap();
            let mut place = furnished(root.path());
            let alias = root.path().join("alias");
            std::os::unix::fs::symlink(place.data.parent().unwrap(), &alias).unwrap();
            place.cache = match layout {
                0 => place.data.clone(),
                1 => alias.join("elastos"),
                2 => place.data.parent().unwrap().to_owned(),
                _ => place.data.join("Users/me/elastos"),
            };
            let saved = place.data.join("Users/me/elastos/photo.jpg");
            write_whole(&saved, b"another photo", 0o600).unwrap();
            remove(&place, false, &mut || {}).unwrap();
            assert_eq!(mine(&place), 4);
            assert_eq!(fs::read(saved).unwrap(), b"another photo");
            assert!(!place.data.join("bin").exists());
        }
    }

    #[test]
    fn keep_preserves_installed_apps_and_removes_release_capsules() {
        let root = tempfile::tempdir().unwrap();
        let place = furnished(root.path());
        let apps = place.data.join("capsules");
        let app = apps.join("by-cid/original/app.wasm");
        write_whole(&app, b"installed", 0o600).unwrap();
        for _ in 0..2 {
            remove(&place, false, &mut || {}).unwrap();
            assert_eq!(fs::read(&app).unwrap(), b"installed");
            assert_eq!(fs::read_dir(&apps).unwrap().count(), 1);
        }
        remove(&place, true, &mut || {}).unwrap();
        assert!(!apps.exists());
        // The question and the last page say so.
        let page = include_str!("../page/index.html");
        assert_eq!(page.matches("Your files, your apps,").count(), 2);
        assert!(words::MINE_STAYS.starts_with("Your files, your apps,"));
    }

    #[test]
    fn everything_goes_when_the_person_says_so() {
        let root = tempfile::tempdir().unwrap();
        let place = furnished(root.path());
        let left = remove(&place, true, &mut || {}).unwrap();
        assert!(!place.data.exists() && !place.own.exists());
        // "Everything is gone" names the one file that is not.
        let lock = place.program().with_file_name(LOCK);
        assert!(lock.exists() && left.len() == 1, "{left:?}");
        assert!(left[0].contains(&*lock.to_string_lossy()), "{left:?}");
        assert!(root.path().exists());
    }

    #[test]
    fn the_key_beside_the_data_goes_with_everything_and_only_that() {
        for layout in ["key", "key without data", "more", "link", "file"] {
            for everything in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let place = furnished(root.path());
                let beside = place.data.with_file_name("elastos-opens-by-itself");
                let outside = root.path().join("outside");
                let key = match layout {
                    "link" => {
                        fs::create_dir(&outside).unwrap();
                        std::os::unix::fs::symlink(&outside, &beside).unwrap();
                        outside.join("key")
                    }
                    "file" => beside.clone(),
                    _ => beside.join("key"),
                };
                write_whole(&key, b"half", 0o600).unwrap();
                if layout == "more" {
                    write_whole(&beside.join("mine"), b"mine", 0o600).unwrap();
                }
                if layout == "key without data" {
                    fs::remove_dir_all(&place.data).unwrap();
                }
                let left = remove(&place, everything, &mut || {}).unwrap();
                let goes = everything && !matches!(layout, "link" | "file");
                assert_eq!(key.exists(), !goes, "{layout}");
                assert_eq!(beside.exists(), !(goes && layout != "more"), "{layout}");
                assert_eq!(beside.join("mine").exists(), layout == "more");
                let named = left.iter().any(|line| line.contains("opens-by-itself"));
                let names = everything && matches!(layout, "more" | "link");
                assert_eq!(named, names, "{layout}: {left:?}");
            }
        }
        let server = include_str!("../../elastos-provider-fence/src/lib.rs");
        assert!(server.contains("name.push(\"-opens-by-itself\")"));
    }

    /// The engine's folders are sealed, and Home may have an entry in the key
    /// store. Both go with Home, and the store hears of it while Home's folder
    /// is still there.
    #[test]
    fn a_sealed_engine_goes_and_the_key_store_is_asked_to_forget() {
        use std::os::unix::fs::PermissionsExt as _;
        for (everything, status) in [(true, 0), (true, 1), (false, 0)] {
            let root = tempfile::tempdir().unwrap();
            let place = furnished(root.path());
            let slot = place.data.join("ElastOS/System/Auth/home-key-store.enc");
            write_whole(&slot, b"{}", 0o600).unwrap();
            let asked = root.path().join("asked");
            let program = format!(
                "#!/bin/sh\n[ \"$*\" = \"security forget-key-store\" ] && test -f \"$ELASTOS_DATA_DIR/ElastOS/System/Auth/home-key-store.enc\" && echo yes > '{}'\nexit {status}\n",
                asked.display()
            );
            write_whole(&place.program(), program.as_bytes(), 0o755).unwrap();
            let sealed = place.data.join("libexec/llama.cpp/b1/host");
            write_whole(&sealed.join("llama-server"), b"engine", 0o500).unwrap();
            // Left by an update that failed. Its link points to a folder of the person.
            let failed = place.data.join(".tmpAb12Cd/llama.cpp/b1/host");
            write_whole(&failed.join("llama-server"), b"engine", 0o500).unwrap();
            let outside = root.path().join("outside");
            write_whole(&outside.join("keep"), b"mine", 0o600).unwrap();
            std::os::unix::fs::symlink(&outside, failed.join("link")).unwrap();
            let above = place.data.join("libexec/llama.cpp/b1");
            // Left by a removal that was cut off.
            let cut_off = place.data.join("libexec/.elastos.removing.llama.cpp/b1");
            write_whole(&cut_off.join("llama-server"), b"engine", 0o500).unwrap();
            for folder in [&sealed, &above, &cut_off, &failed, &outside] {
                fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
            }
            let left = remove(&place, everything, &mut || {}).unwrap();
            assert!(!place.data.join("libexec").exists());
            assert_eq!(outside.metadata().unwrap().mode() & 0o777, 0o500);
            assert_eq!(fs::read(outside.join("keep")).unwrap(), b"mine");
            for folder in [&outside, &failed].into_iter().filter(|it| it.exists()) {
                // The test's own folder has to go too.
                fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
            }
            assert_eq!(asked.exists(), everything);
            assert_eq!(place.data.exists(), !everything);
            let told = left.iter().any(|line| line.contains("ElastOS Home key"));
            assert_eq!(told, everything && status == 1, "{left:?}");
        }
    }

    #[test]
    fn a_waiting_update_checks_the_installed_program_by_its_recorded_name() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let program = place.program().with_file_name("custom-home");
        let source = serde_json::json!({"default_source": "local", "sources": [
            {"name": "local", "install_path": program}]});
        write_whole(
            &place.data.join("sources.json"),
            &serde_json::to_vec(&source).unwrap(),
            0o600,
        )
        .unwrap();
        let request = place.data.join("update-controller/request.json");
        write_whole(&request, br#"{"id":"waiting"}"#, 0o600).unwrap();
        let why = remove(&place, false, &mut || {}).unwrap_err();
        assert!(why.contains("program is missing"), "{why}");
        fs::rename(program.with_file_name("elastos"), &program).unwrap();
        let why = remove(&place, false, &mut || {}).unwrap_err();
        assert!(why.contains("already in progress"), "{why}");
    }

    #[test]
    fn removal_keeps_waiting_updates_and_unconfirmed_or_unreadable_choices() {
        let root = tempfile::tempdir().unwrap();
        let place = furnished(root.path());
        let directory = place.data.join("update-controller");
        let lock = directory.join("owner-action.lock");
        let pending = r#"{"schema":"elastos.home-update-owner/v1","queued":false}"#;
        let repeated = r#"{"schema":"elastos.home-update-owner/v1","queued":false,"queued":true}"#;
        for (name, data, reason) in [
            ("request.json", r#"{"id":"q"}"#, "already in progress"),
            (
                "active-request.json",
                r#"{"id":"a"}"#,
                "already in progress",
            ),
            ("active-request.json", "{", "cannot read"),
            ("request.json", "{}", "cannot read"),
            ("owner-action.json", pending, "You approved"),
            ("owner-action.json", repeated, "cannot check"),
            ("owner-action.json", "{}", "cannot check"),
        ] {
            let path = directory.join(name);
            write_whole(&path, data.as_bytes(), 0o600).unwrap();
            for all in [false, true] {
                let why = remove(&place, all, &mut || {}).unwrap_err();
                assert!(why.contains(reason) && why.contains(name), "{why}");
                assert!(why.contains("Move that item"), "{why}");
                assert_eq!(fs::read(&path).unwrap(), data.as_bytes());
                assert!(place.program().exists() && !lock.exists());
                assert_eq!(mine(&place), 4);
            }
            fs::remove_file(path).unwrap();
        }
        let queued = pending.replace("false", "true");
        write_whole(
            &directory.join("owner-action.json"),
            queued.as_bytes(),
            0o600,
        )
        .unwrap();
        write_whole(&directory.join("request.json"), b"{", 0o600).unwrap();
        remove(&place, false, &mut || {}).unwrap();
        assert!(!directory.exists() && !place.program().exists());
        assert_eq!(mine(&place), 4);
    }

    #[test]
    fn the_writer_and_approval_locks_cover_stop_and_a_late_choice_survives() {
        for existing in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let place = furnished(root.path());
            let directory = place.data.join("update-controller");
            let lock = directory.join("owner-action.lock");
            if existing {
                write_whole(&lock, b"", 0o600).unwrap();
                let held = fs::File::open(&lock).unwrap();
                held.try_lock().unwrap();
                let why = remove(&place, true, &mut || {}).unwrap_err();
                assert!(why.contains("Home is saving"), "{why}");
                held.unlock().unwrap();
            }
            let mut child = start(&place);
            wait_for(|| process::running(&place));
            let path = directory.join("owner-action.json");
            let why = remove(&place, true, &mut || {
                if !path.exists() {
                    let writer = place.program().with_file_name(".elastos.install.lock");
                    let held = |file: &Path| {
                        let other = fs::File::open(file).unwrap();
                        assert!(matches!(
                            other.try_lock(),
                            Err(fs::TryLockError::WouldBlock)
                        ));
                    };
                    held(&writer);
                    if existing {
                        held(&lock);
                    } else {
                        assert!(!lock.exists());
                    }
                    let body = br#"{"schema":"elastos.home-update-owner/v1","queued":false}"#;
                    write_whole(&path, body, 0o600).unwrap();
                }
                drop(child.try_wait());
            })
            .unwrap_err();
            assert!(why.contains("You approved"), "{why}");
            assert!(path.exists() && place.program().exists());
            assert_eq!(lock.exists(), existing);
            assert_eq!(mine(&place), 4);
        }
    }

    /// The updater takes its status along when Home ends in order. What it said
    /// before holds for the same approval, and for no other one.
    #[test]
    fn an_update_that_was_over_before_home_stopped_holds_no_removal_after_it() {
        for replaced in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let place = furnished(root.path());
            let directory = place.data.join("update-controller");
            let (status, approval) = (
                directory.join("status.json"),
                directory.join("owner-action.json"),
            );
            let receipt = |id: &str| {
                format!(
                    r#"{{"schema":"elastos.home-update-owner/v1","queued":false,
                        "request":{{"id":"{id}","current_version":"1","new_version":"2"}}}}"#
                )
            };
            let mut child = start(&place);
            wait_for(|| process::running(&place).filter(|found| found.open));
            let mut said: serde_json::Value =
                serde_json::from_slice(&fs::read(&status).unwrap()).unwrap();
            said["id"] = "approved".into();
            said["current_version"] = "1".into();
            write_whole(&status, said.to_string().as_bytes(), 0o600).unwrap();
            write_whole(&approval, receipt("approved").as_bytes(), 0o600).unwrap();
            let removed = remove(&place, false, &mut || {
                if replaced {
                    write_whole(&approval, receipt("another").as_bytes(), 0o600).unwrap();
                }
                drop(child.try_wait());
            });
            assert!(!status.exists());
            assert_eq!(place.program().exists(), replaced, "{removed:?}");
            if replaced {
                let why = removed.unwrap_err();
                assert!(why.contains("You approved a Home update."), "{why}");
            }
            assert_eq!(mine(&place), 4);
        }
    }

    #[test]
    fn a_folder_gets_its_right_back_and_never_through_a_link() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let sealed = root.path().join("sealed");
        let link = root.path().join("link");
        fs::create_dir(&sealed).unwrap();
        fs::set_permissions(&sealed, fs::Permissions::from_mode(0o500)).unwrap();
        std::os::unix::fs::symlink(&sealed, &link).unwrap();
        let mode = || sealed.metadata().unwrap().mode() & 0o777;
        assert!(make_writable(&link).is_err());
        assert_eq!(mode(), 0o500);
        make_writable(&sealed).unwrap();
        assert_eq!(mode(), 0o700);
    }

    #[test]
    fn a_strange_folder_or_a_running_update_removes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let place = furnished(root.path());
        let lock = place.home.join(".local/bin/.elastos.install.lock");
        let held = fs::File::create(&lock).unwrap();
        // SAFETY: the descriptor belongs to `held`.
        assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX) }, 0);
        assert!(remove(&place, true, &mut || {})
            .unwrap_err()
            .contains("updated"));
        // For every copy of the descriptor, also one that a start of another
        // program in this process holds for a moment.
        // SAFETY: as above.
        assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_UN) }, 0);
        let journal = place.home.join(".local/bin/.elastos.update-journal.json");
        let record = updates::tests::cut_off(&place.data);
        write_whole(&journal, record.to_string().as_bytes(), 0o600).unwrap();
        let why = remove(&place, true, &mut || {}).unwrap_err();
        assert!(why.contains("Run the Home installer again to restore it"));
        assert!(!why.contains("Start Home"), "{why}");
        // Home that is not ready cannot be started, only installed again.
        write_whole(&place.setup_pending(), b"", 0o600).unwrap();
        let why = remove(&place, true, &mut || {}).unwrap_err();
        assert!(why.contains("interrupted") && why.contains("Select Install"));
        assert!(!why.contains("Start Home"), "{why}");
        // Neither a start nor Install goes on from a record that Home cannot read.
        for ready in [false, true] {
            if ready {
                fs::remove_file(place.setup_pending()).unwrap();
            }
            write_whole(&journal, b"{}", 0o600).unwrap();
            let why = remove(&place, true, &mut || {}).unwrap_err();
            assert!(why.contains(&*journal.to_string_lossy()), "{why}");
            assert!(why.contains("Ask for help at"), "{why}");
            assert!(!why.contains("Start Home") && !why.contains("Select Install"));
        }
        fs::remove_file(&journal).unwrap();
        fs::create_dir(place.data.join("managed-install")).unwrap();
        assert!(remove(&place, true, &mut || {})
            .unwrap_err()
            .contains("administrator"));
        fs::remove_dir(place.data.join("managed-install")).unwrap();

        let outside = root.path().join("outside");
        write_whole(&outside.join("keep"), b"", 0o644).unwrap();
        fs::remove_dir_all(place.data.join("tools")).unwrap();
        std::os::unix::fs::symlink(&outside, place.data.join("tools")).unwrap();
        assert!(remove(&place, false, &mut || {})
            .unwrap_err()
            .contains("link"));
        let real = place.data.with_file_name("moved");
        fs::rename(&place.data, &real).unwrap();
        std::os::unix::fs::symlink(&real, &place.data).unwrap();
        assert!(remove(&place, true, &mut || {})
            .unwrap_err()
            .contains("link"));
        let place = Place {
            data: real,
            ..place
        };
        assert!(remove(&place, true, &mut || {})
            .unwrap_err()
            .contains("not Home"));
        assert!(place.program().exists() && outside.join("keep").exists());
        assert_eq!(mine(&place), 4);
    }

    #[test]
    fn a_folder_that_holds_the_home_folder_is_never_removed() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("elastos");
        let home = data.join("me");
        fs::create_dir_all(&home).unwrap();
        let place = Place {
            data: data.clone(),
            ..Place::under(home.clone(), |_| None, home.join("x"))
        };
        assert!(remove(&place, true, &mut || {})
            .unwrap_err()
            .contains("home folder"));
        let place = Place {
            data: home.join("elastos"),
            home: home.join("elastos"),
            ..place
        };
        fs::create_dir_all(&place.data).unwrap();
        assert!(remove(&place, true, &mut || {})
            .unwrap_err()
            .contains("home folder"));
        assert!(place.data.exists());
    }

    /// Only a full disk costs what Home keeps for it, and then the work goes on.
    #[test]
    fn work_on_a_full_disk_gets_the_room_that_home_kept() {
        let root = tempfile::tempdir().unwrap();
        let place = fake_home(root.path());
        let reserve = place.data.join(RESERVE);
        let failing = |code: i32| {
            write_whole(&reserve, b"room", 0o600).unwrap();
            with_room(&place.data, || match reserve.exists() {
                true => Err(io::Error::from_raw_os_error(code)),
                false => Ok(()),
            })
        };
        assert!(failing(libc::EACCES).is_err());
        assert!(reserve.exists());
        for full in [libc::ENOSPC, libc::EDQUOT] {
            failing(full).unwrap();
            assert!(!reserve.exists());
        }
        let again = with_room(&place.data, || {
            Err::<(), _>(io::ErrorKind::StorageFull.into())
        });
        assert_eq!(again.unwrap_err().kind(), io::ErrorKind::StorageFull);
    }

    /// A Home of which one of the things is missing that a removal has to write.
    fn missing(root: &Path, what: &str) -> Place {
        let place = furnished(root);
        let folder = place.program().parent().unwrap().to_owned();
        let lock = folder.join(".elastos.install.lock");
        if what != "lock" {
            write_whole(&lock, b"", 0o600).unwrap();
        }
        match what {
            "folder" => fs::remove_dir_all(&folder).unwrap(),
            "controller" => fs::remove_dir_all(place.data.join("update-controller")).unwrap(),
            _ => {}
        }
        place
    }

    const WRITTEN: [&str; 4] = ["folder", "lock", "controller", "approval"];

    /// A removal writes its locks and their folders first. On a full disk Home goes
    /// all the same, and what is the person's stays.
    #[test]
    fn home_goes_from_a_full_disk() {
        for what in WRITTEN {
            let root = tempfile::tempdir().unwrap();
            let place = missing(root.path(), what);
            let reserve = place.data.join(RESERVE);
            write_whole(&reserve, b"room", 0o600).unwrap();
            FULL.set(true);
            let left = remove(&place, false, &mut || {});
            FULL.set(false);
            let left = left.unwrap_or_else(|why| panic!("{what}: {why}"));
            assert!(
                left.len() == 1 && left[0].contains(LOCK),
                "{what}: {left:?}"
            );
            assert!(!reserve.exists() && !place.program().exists(), "{what}");
            assert_eq!(mine(&place), 4, "{what}");
        }
    }

    /// When nothing is kept any more, the person reads that the disk is full, and
    /// not that an update or its files are at fault. Nothing of Home goes.
    #[test]
    fn a_full_disk_without_kept_room_is_named_as_that() {
        for what in WRITTEN {
            let root = tempfile::tempdir().unwrap();
            let place = missing(root.path(), what);
            STAYS_FULL.set(true);
            let left = remove(&place, false, &mut || {});
            STAYS_FULL.set(false);
            assert_eq!(left, Err(words::DISK_FULL.to_owned()), "{what}");
            assert_eq!(place.program().exists(), what != "folder", "{what}");
            assert!(place.data.join("libexec").exists(), "{what}");
            assert_eq!(mine(&place), 4, "{what}");
        }
    }

    /// A link on the way to that room leads to a folder that is not Home's.
    /// Nothing goes there, and the work says that the disk is full.
    #[test]
    fn a_link_never_leads_a_full_disk_out_of_homes_folder() {
        for linked in ["ElastOS", "ElastOS/System", RESERVE] {
            let root = tempfile::tempdir().unwrap();
            let place = fake_home(root.path());
            let kept = place.data.join(RESERVE);
            write_whole(&kept, b"room", 0o600).unwrap();
            let link = place.data.join(linked);
            let outside = root.path().join("outside");
            fs::rename(&link, &outside).unwrap();
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let full = with_room(&place.data, || {
                Err::<(), _>(io::ErrorKind::StorageFull.into())
            });
            assert_eq!(full.unwrap_err().kind(), io::ErrorKind::StorageFull);
            assert_eq!(fs::read(&kept).unwrap(), b"room", "{linked}");
            assert!(look(&link).unwrap().unwrap().is_symlink(), "{linked}");
        }
    }

    #[test]
    fn the_list_is_that_of_the_installer() {
        let script = include_str!("../../../../scripts/install.sh");
        let runtime = include_str!("../../elastos-server/src/disk_reserve.rs");
        assert!(script.contains(RESERVE) && runtime.contains(RESERVE));
        let start = script.find("RELEASE_FILES = (").unwrap();
        let list = &script[start..start + script[start..].find(")\n").unwrap()];
        let names: Vec<_> = list.split('"').skip(1).step_by(2).collect();
        assert_eq!(names, RELEASE_FILES);
        assert!(script.contains(&format!("PATH_PROFILE_MARKER=\"{PROFILE_MARKER}\"")));
        assert!(script.contains(BROWSER_ACCESS));
        assert!(script.contains(&format!("\"{LOCK}\"")));
    }
}
