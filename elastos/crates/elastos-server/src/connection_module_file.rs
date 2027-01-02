//! What Home looks at before the system may load a connection module.
//!
//! The moment the system loads a library, code runs that nobody has looked at:
//! that of the module, and that of every other library the module names. Home
//! has checked the module's own bytes. So it reads in these bytes what else the
//! system would load with them, and loads a module only when that is a part of
//! the operating system. Nor may a setting of this process send the system to
//! another file, and an ElastOS that Apple knows by its maker takes only
//! modules of the same maker, as the system itself would.
//!
//! This is about the moment of loading. A module that runs is a part of Home and
//! can load what it likes; `docs/CONNECTION_MODULE.md` says so to its owner.
use anyhow::Context;
use std::ffi::OsString;
use std::path::Path;

/// The C library of Linux and what belongs to it. Another library may be there
/// or not, and in another version, so a module brings it inside its own file.
const OF_LINUX: &[&str] = &[
    "ld-linux-aarch64.so.1",
    "ld-linux-x86-64.so.2",
    "libc.so.6",
    "libdl.so.2",
    "libgcc_s.so.1",
    "libm.so.6",
    "libpthread.so.0",
    "libresolv.so.2",
    "librt.so.1",
    "libutil.so.1",
];
/// Folders that macOS itself keeps from every program, also with system rights.
const OF_MACOS: &[&str] = &["/usr/lib/", "/System/Library/"];

/// What cargo itself sets for a test program, which no Home has.
#[cfg(test)]
const FROM_CARGO: &str = if cfg!(target_os = "macos") {
    "DYLD_FALLBACK_LIBRARY_PATH"
} else {
    "LD_LIBRARY_PATH"
};

/// Call it with the private copy, right before the system opens it. `not_here`
/// is said of a file that is no whole library for this computer.
pub(super) fn before_loading(copy: &Path, not_here: &'static str) -> anyhow::Result<()> {
    let names = std::env::vars_os().map(|(name, _)| name);
    #[cfg(test)]
    let names = names.filter(|name| name != FROM_CARGO);
    if let Some(name) = setting_for_loading(names) {
        anyhow::bail!(
            say!("server.home_was_started_with_the_setting_name_which"),
            name = shown(&name)
        );
    }
    let file = std::fs::read(copy).context(not_here)?;
    let wishes = if cfg!(target_os = "macos") {
        of_a_mac_library(&file, MAC_PROCESSOR)
    } else {
        of_a_linux_library(&file, LINUX_PROCESSOR)
    }
    .context(not_here)?;
    if let Some(library) = wishes.libraries.iter().find(|name| !of_the_system(name)) {
        anyhow::bail!(
            say!("server.this_module_needs_library_which_is_not_a_part"),
            library = shown(library)
        );
    }
    if let Some(folder) = wishes.folders.iter().find(|name| !folder_of_macos(name)) {
        anyhow::bail!(
            say!("server.this_module_tells_the_computer_to_look_for"),
            folder = shown(folder)
        );
    }
    #[cfg(target_os = "macos")]
    maker::is_ours(copy)?;
    Ok(())
}

/// A name out of a file or a setting, as a person may read it.
fn shown(name: &str) -> String {
    let mut text: String = name.chars().take(100).collect();
    if text.len() < name.len() {
        text.push('…');
    }
    text.escape_debug().to_string()
}

/// The first setting that tells the system what to load, or where to look for
/// it. An empty one is there too.
fn setting_for_loading(mut names: impl Iterator<Item = OsString>) -> Option<String> {
    let tells = |name: &OsString| {
        let name = name.as_encoded_bytes();
        name.starts_with(b"LD_") || name.starts_with(b"DYLD_")
    };
    Some(names.find(tells)?.to_string_lossy().into_owned())
}

/// Whether the system gives this library from a place that is only its own.
fn of_the_system(name: &str) -> bool {
    if !cfg!(target_os = "macos") {
        return OF_LINUX.contains(&name);
    }
    // macOS looks for a library that it does not have in other folders.
    folder_of_macos(name) && (Path::new(name).exists() || in_the_cache_of_macos(name))
}

fn folder_of_macos(name: &str) -> bool {
    cfg!(target_os = "macos")
        && OF_MACOS.iter().any(|folder| name.starts_with(folder))
        && !name.split('/').any(|part| part == ".." || part == ".")
}

/// macOS keeps its own libraries in one large file and not under their names.
/// The question exists since macOS 11, which is the first that does so.
fn in_the_cache_of_macos(name: &str) -> bool {
    type Asked = unsafe extern "C" fn(*const std::ffi::c_char) -> bool;
    let Ok(name) = std::ffi::CString::new(name) else {
        return false;
    };
    let Ok(system) = dlopen2::raw::Library::open_self() else {
        return false;
    };
    // SAFETY: `mach-o/dyld.h` fixes the type of this function, and `name` lives
    // through the call.
    unsafe {
        system
            .symbol::<Asked>("_dyld_shared_cache_contains_path")
            .is_ok_and(|asked| asked(name.as_ptr()))
    }
}

/// What the system would load with a library, and where it would look for it.
#[derive(Debug, Default, PartialEq)]
struct Wishes {
    libraries: Vec<String>,
    folders: Vec<String>,
}

const LINUX_PROCESSOR: u16 = if cfg!(target_arch = "x86_64") {
    62
} else {
    183
};
const MAC_PROCESSOR: u32 = if cfg!(target_arch = "x86_64") {
    0x0100_0007
} else {
    0x0100_000c
};

fn part(file: &[u8], at: u64, length: u64) -> Option<&[u8]> {
    let at = usize::try_from(at).ok()?;
    file.get(at..at.checked_add(usize::try_from(length).ok()?)?)
}

fn u16_at(file: &[u8], at: u64) -> Option<u16> {
    Some(u16::from_le_bytes(part(file, at, 2)?.try_into().ok()?))
}

fn u32_at(file: &[u8], at: u64) -> Option<u32> {
    Some(u32::from_le_bytes(part(file, at, 4)?.try_into().ok()?))
}

fn u64_at(file: &[u8], at: u64) -> Option<u64> {
    Some(u64::from_le_bytes(part(file, at, 8)?.try_into().ok()?))
}

/// The text that starts here and ends with a zero byte, inside `area`.
fn text_at(area: &[u8], at: u64) -> Option<String> {
    let text = area.get(usize::try_from(at).ok()?..)?;
    let end = text.iter().position(|byte| *byte == 0)?;
    let text = std::str::from_utf8(&text[..end]).ok()?;
    (!text.is_empty()).then(|| text.to_owned())
}

/// Reads an ELF library in the way the system does, which goes by the addresses
/// in memory. `None`: it is damaged, says a thing twice, or is not for this
/// processor.
fn of_a_linux_library(file: &[u8], processor: u16) -> Option<Wishes> {
    const LIBRARY: u16 = 3;
    let form = part(file, 0, 6)?;
    if form != b"\x7fELF\x02\x01"
        || u16_at(file, 16)? != LIBRARY
        || u16_at(file, 18)? != processor
        || u16_at(file, 54)? != 56
    {
        return None;
    }
    let (first, count) = (u64_at(file, 32)?, u16_at(file, 56)?);
    let (mut loaded, mut table) = (Vec::new(), None);
    for index in 0..u64::from(count) {
        let at = first.checked_add(index * 56)?;
        let (kind, offset) = (u32_at(file, at)?, u64_at(file, at.checked_add(8)?)?);
        let (address, length) = (u64_at(file, at + 16)?, u64_at(file, at + 32)?);
        match kind {
            1 => loaded.push((offset, address, length)),
            2 if table.is_some() => return None,
            2 => table = Some((offset, address, length)),
            _ => {}
        }
    }
    // Where the bytes at an address come from. Two answers are none.
    let place = |address: u64, length: u64| {
        let mut places = loaded.iter().filter_map(|(offset, start, size)| {
            let inside = address.checked_sub(*start)?;
            (inside.checked_add(length)? <= *size).then(|| offset.checked_add(inside))?
        });
        let place = places.next()?;
        places.next().is_none().then_some(place)
    };
    let (offset, address, length) = table?;
    if place(address, length)? != offset {
        return None;
    }
    let (mut texts, mut size, mut ended) = (None, None, false);
    let (mut libraries, mut folders) = (Vec::new(), Vec::new());
    for entry in part(file, offset, length)?.chunks_exact(16) {
        let value = u64_at(entry, 8)?;
        match u64_at(entry, 0)? {
            0 => {
                ended = true;
                break;
            }
            5 if texts.replace(value).is_some() => return None,
            10 if size.replace(value).is_some() => return None,
            // Needed; and the ones that a library adds, stands for, or is watched by.
            1 | 0x7fff_fffd | 0x7fff_ffff | 0x6fff_fefb | 0x6fff_fefc => libraries.push(value),
            15 | 29 => folders.push(value),
            _ => {}
        }
    }
    if !ended {
        return None;
    }
    let texts = part(file, place(texts?, size?)?, size?)?;
    let read = |all: Vec<u64>| {
        let texts = all.into_iter().map(|at| text_at(texts, at));
        texts.collect::<Option<Vec<_>>>()
    };
    Some(Wishes {
        libraries: read(libraries)?,
        folders: read(folders)?,
    })
}

/// Reads a Mach-O library, also one with a part for each kind of Mac. All parts
/// count, because the system chooses. `None`: as above.
fn of_a_mac_library(file: &[u8], processor: u32) -> Option<Wishes> {
    let big = |at: u64| Some(u32::from_be_bytes(part(file, at, 4)?.try_into().ok()?));
    if big(0)? != 0xcafe_babe {
        let (mine, wishes) = of_one_mac_part(file)?;
        return (mine == processor).then_some(wishes);
    }
    const KINDS_OF_MAC: u32 = 8;
    let (mut all, mut mine) = (Wishes::default(), false);
    let count = big(4).filter(|count| *count <= KINDS_OF_MAC)?;
    for index in 0..u64::from(count) {
        let at = 8 + index * 20;
        let one = part(file, big(at + 8)?.into(), big(at + 12)?.into())?;
        let (its, wishes) = of_one_mac_part(one)?;
        if its != big(at)? {
            return None;
        }
        mine |= its == processor;
        all.libraries.extend(wishes.libraries);
        all.folders.extend(wishes.folders);
    }
    mine.then_some(all)
}

fn of_one_mac_part(file: &[u8]) -> Option<(u32, Wishes)> {
    const LIBRARY_OR_BUNDLE: [u32; 2] = [6, 8];
    if u32_at(file, 0)? != 0xfeed_facf || !LIBRARY_OR_BUNDLE.contains(&u32_at(file, 12)?) {
        return None;
    }
    let (count, size) = (u32_at(file, 16)?, u32_at(file, 20)?);
    let mut rest = part(file, 32, size.into())?;
    let mut wishes = Wishes::default();
    for _ in 0..count {
        let (kind, length) = (u32_at(rest, 0)?, u32_at(rest, 4)?);
        if length < 8 {
            return None;
        }
        let command = part(rest, 0, length.into())?;
        rest = &rest[command.len()..];
        // The highest bit says that the system must know the command.
        let list = match kind & 0x7fff_ffff {
            // Needed, may be missing, passed on, wanted later, and in a circle.
            0x0c | 0x18 | 0x1f | 0x20 | 0x23 => &mut wishes.libraries,
            // A folder to look in, and a setting for the system.
            0x1c | 0x27 => &mut wishes.folders,
            _ => continue,
        };
        // Its text may fill the command to the last byte.
        let text = command.get(usize::try_from(u32_at(command, 8)?).ok()?..)?;
        let text = text.split(|byte| *byte == 0).next()?;
        list.push(std::str::from_utf8(text).ok()?.to_owned());
    }
    Some((u32_at(file, 4)?, wishes))
}

/// Who made a program, as Apple has checked it.
#[cfg(target_os = "macos")]
mod maker {
    use super::*;
    use anyhow::ensure;

    /// A module has the maker of this ElastOS. An ElastOS without a maker that
    /// Apple knows, as every release until now, has nothing to compare: then the
    /// publisher that the owner approved is who made the module.
    pub(super) fn is_ours(module: &Path) -> anyhow::Result<()> {
        match of_this_program()? {
            Some(team) => signed_by(&team, module),
            None => Ok(()),
        }
    }

    /// The team that Apple gave the maker of the running program.
    pub(super) fn of_this_program() -> anyhow::Result<Option<String>> {
        const TEAM: u32 = 14;
        extern "C" {
            fn csops(
                process: libc::pid_t,
                question: u32,
                answer: *mut libc::c_void,
                room: libc::size_t,
            ) -> libc::c_int;
        }
        // Eight bytes that say how long it is, and the name with a zero byte.
        let mut answer = [0u8; 128];
        // SAFETY: the system writes at most as much as there is room.
        let asked = unsafe {
            let room = answer.len();
            csops(libc::getpid(), TEAM, answer.as_mut_ptr().cast(), room)
        };
        if asked != 0 {
            let error = std::io::Error::last_os_error();
            // It has no team, or no signature at all.
            let none = matches!(error.raw_os_error(), Some(libc::ENOENT | libc::EINVAL));
            ensure!(none, "macOS does not say who made this program: {error}");
            return Ok(None);
        }
        let team = text_at(&answer, 8).context("macOS names no maker of this program")?;
        Ok(Some(team))
    }

    pub(super) fn signed_by(team: &str, module: &Path) -> anyhow::Result<()> {
        const OTHER: &str = say!("server.this_module_was_not_signed_by_the_maker_of");
        ensure!(team.bytes().all(|byte| byte.is_ascii_alphanumeric()), OTHER);
        let wanted = format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
        let looked = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "-R", &wanted])
            .arg(module)
            .env_clear()
            .stdin(std::process::Stdio::null())
            .output()
            .context(OTHER)?;
        ensure!(looked.status.success(), OTHER);
        Ok(())
    }
}

#[cfg(test)]
#[path = "connection_module_file_tests.rs"]
mod tests;
