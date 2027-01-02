//! Gets Home: everything that the installer's one command does, without a
//! terminal and without any other tool. The release is checked before
//! anything is written, and Home's own installation writer then checks it
//! once more and does every change in one step that can be taken back.

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::get;
use crate::place::{
    free_bytes, installation, read_at_most, safe_folder, Installation, Place, KEPT_FREE,
};
use crate::release::{self, Maker, Release};
use crate::system::{gone, spawn_fresh};
use crate::words::Trouble;

/// The steps that the page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Check,
    Get,
    Place,
    Parts,
}

const CANDIDATE: &str = ".elastos.install.icon-";

pub type Seen<'a> = dyn FnMut(Step, u64, u64) + 'a;

/// The maker's name and address, which lie beside the program in a download.
pub fn maker(place: &Place) -> Result<Maker, Trouble> {
    let beside = place.exe.parent().unwrap_or(Path::new("/"));
    let file = match place.bundle() {
        Some(bundle) => bundle.join("Contents/Resources/maker.json"),
        None => beside.join("maker.json"),
    };
    let text = fs::read(&file).map_err(|_| Trouble::NoMaker)?;
    serde_json::from_slice(&text).map_err(|_| Trouble::NoMaker)
}

/// A file that goes away when it is no longer needed.
struct Passing(PathBuf);

impl Drop for Passing {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Writes what a command says to the log, one whole line at a time: its two
/// voices come at once and may not run into each other.
fn keep(from: impl Read, mut log: &fs::File, mut line: impl FnMut(&str)) {
    for said in BufReader::new(from).split(b'\n').map_while(Result::ok) {
        let said = String::from_utf8_lossy(&said).into_owned();
        let _ = log.write_all(format!("{said}\n").as_bytes());
        line(&said);
    }
}

/// One command of Home. Its words go to the log; the last one that names an
/// error is given back.
fn command(
    place: &Place,
    program: &Path,
    args: &[&str],
    line: impl FnMut(&str),
) -> Result<(), String> {
    let log = log(place).map_err(|error| error.to_string())?;
    let from = log.metadata().map_err(|error| error.to_string())?.len();
    let mut child = spawn_fresh(
        Command::new(program)
            .args(args)
            .env("HOME", &place.home)
            .current_dir(&place.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .map_err(|error| error.to_string())?;
    if let (Some(out), Some(errors)) = (child.stdout.take(), child.stderr.take()) {
        std::thread::scope(|both| {
            both.spawn(|| keep(errors, &log, |_| {}));
            keep(out, &log, line);
        });
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(());
    }
    Err(last_error(place, from).unwrap_or_else(|| format!("{} ended with {status}", args[0])))
}

/// Everything that Home says goes here, because no terminal shows it.
pub fn log(place: &Place) -> std::io::Result<fs::File> {
    const LARGE: u64 = 4 << 20;
    place.make_own()?;
    let path = place.log();
    if fs::metadata(&path).is_ok_and(|found| found.len() > LARGE) {
        fs::rename(&path, path.with_extension("previous.log"))?;
    }
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// The last line since `from` that names an error.
pub fn last_error(place: &Place, from: u64) -> Option<String> {
    let bytes = read_at_most(&place.log(), 64 << 20).ok()?;
    let text = String::from_utf8_lossy(bytes.get(from as usize..)?).into_owned();
    let lines = || {
        text.lines()
            .rev()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    lines()
        .find(|line| line.starts_with("Error:"))
        .or_else(|| lines().next())
        .map(|line| line.trim_start_matches("Error:").trim().to_owned())
}

/// The Linux of this computer: its version, and the parts it started with.
/// A list that nobody can read is empty.
struct Linux {
    version: String,
    parts: String,
}

fn this_linux() -> Option<Linux> {
    let read = |path| fs::read_to_string(path).unwrap_or_default();
    cfg!(target_os = "linux").then(|| Linux {
        version: read("/proc/sys/kernel/osrelease"),
        parts: read("/sys/kernel/security/lsm"),
    })
}

/// Home's helpers start only on Linux 6.2 or newer with Landlock on. The same
/// two questions as `require_linux_version` in `scripts/install.sh`: a version
/// that cannot be read is a no, a list that cannot be read says nothing.
fn runs_home(linux: &Linux) -> Result<(), Trouble> {
    let version = linux.version.trim();
    let mut numbers = version.split(|c: char| !c.is_ascii_digit());
    let mut next = || numbers.next()?.parse::<u64>().ok();
    if next().zip(next()).is_none_or(|found| found < (6, 2)) {
        return Err(Trouble::OldLinux(format!("This is Linux “{version}”.")));
    }
    let parts = linux.parts.trim();
    if !parts.is_empty() && !parts.split(',').any(|part| part == "landlock") {
        let why = format!("Linux started with these parts: {parts}");
        return Err(Trouble::NoLandlock(why));
    }
    Ok(())
}

/// An installation that was cut off leaves its journal beside the program. Setup
/// refuses until `install-release` has put that right, so nothing goes on from
/// there. A place that cannot be looked at is left to `install-release` too.
fn cut_off(place: &Place) -> bool {
    let journal = place
        .program()
        .with_file_name(".elastos.update-journal.json");
    !matches!(fs::symlink_metadata(journal), Err(error) if error.kind() == ErrorKind::NotFound)
}

pub fn install(place: &Place, maker: &Maker, seen: &mut Seen) -> Result<(), Trouble> {
    install_on(this_linux(), place, maker, seen)
}

fn install_on(
    linux: Option<Linux>,
    place: &Place,
    maker: &Maker,
    seen: &mut Seen,
) -> Result<(), Trouble> {
    let placed = match installation(place) {
        Installation::Managed => return Err(Trouble::Managed),
        Installation::Ready { .. } => return Ok(()),
        // The program is in its place; what comes after that is missing.
        Installation::Unfinished => !cut_off(place),
        Installation::None => false,
    };
    // Before anything is downloaded or changed, as the installer does.
    linux.as_ref().map_or(Ok(()), runs_home)?;
    if placed {
        return finish(place, seen);
    }
    seen(Step::Check, 0, 0);
    let platform = release::platform().ok_or(Trouble::OtherComputer)?;
    install_for(place, maker, platform, system_glibc, seen)
}

fn system_glibc() -> Option<String> {
    if cfg!(target_os = "linux") {
        Command::new("getconf")
            .arg("GNU_LIBC_VERSION")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
    } else {
        None
    }
}

fn install_for(
    place: &Place,
    maker: &Maker,
    platform: &str,
    system: fn() -> Option<String>,
    seen: &mut Seen,
) -> Result<(), Trouble> {
    let program = place.program();
    let folder = program.parent().ok_or(Trouble::Folder(String::new()))?;
    safe_folder(folder).map_err(Trouble::Folder)?;
    safe_folder(&place.data).map_err(Trouble::Folder)?;

    let from = get::Maker::at(&maker.publisher_gateway).map_err(Trouble::NoAnswer)?;
    let head = from.small("release-head.json").map_err(Trouble::NoAnswer)?;
    let signed = from.small("release.json").map_err(Trouble::NoAnswer)?;
    let (mut release, suffix) = release::admit_for(
        &head,
        &signed,
        &maker.maintainer_did,
        platform,
        system().as_deref().map(str::trim_end),
    )
    .map_err(|why| match why.as_str() {
        "NOT_FOR_THIS_COMPUTER" => Trouble::OtherComputer,
        _ => Trouble::NotFromMaker(why),
    })?;
    // The signed release names the bytes of its installer, and that names how
    // Home finds its updates.
    let installer = from.small("install.sh").map_err(Trouble::NoAnswer)?;
    if release::hex(&Sha256::digest(&installer)) != release.installer_sha256 {
        return Err(Trouble::NotFromMaker(
            "install.sh differs from the signed release".into(),
        ));
    }
    let installer = String::from_utf8_lossy(&installer).into_owned();

    let mut artifact = format!("{platform}{suffix}");
    let candidate = loop {
        let candidate = download(place, &from, &artifact, &release, seen)?;
        if starts(&candidate.0, &release) {
            break candidate;
        }
        // Only a failed start of the verified second program permits a static retry.
        if artifact == platform {
            return Err(Trouble::NotPlaced(
                "the program does not start or names another version".into(),
            ));
        }
        release = release::admit_release(&head, &signed, &maker.maintainer_did, platform)
            .map_err(Trouble::NotFromMaker)?;
        artifact = platform.to_owned();
    };
    seen(Step::Place, 0, 0);
    write_in(
        place,
        &release,
        &maker.publisher_gateway,
        &installer,
        [&head, &signed],
        &candidate.0,
    )?;
    drop(candidate);
    finish(place, seen)
}

fn download(
    place: &Place,
    from: &get::Maker,
    artifact: &str,
    release: &Release,
    seen: &mut Seen,
) -> Result<Passing, Trouble> {
    let program = place.program();
    let folder = program.parent().ok_or(Trouble::Folder(String::new()))?;
    let needed = release.size.unwrap_or(0).saturating_add(KEPT_FREE);
    if free_bytes(folder).map_err(|e| Trouble::Folder(e.to_string()))? < needed {
        return Err(Trouble::DiskFull);
    }
    let io = |error: std::io::Error| match error.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => Trouble::DiskFull,
        _ => Trouble::Folder(error.to_string()),
    };
    make_folder(folder, 0o755).map_err(io)?;
    make_folder(&place.data, 0o700).map_err(io)?;
    place.make_own().map_err(io)?;
    // Left behind by an installation that was cut off.
    for old in fs::read_dir(folder).map_err(io)?.flatten() {
        if old.file_name().to_string_lossy().starts_with(CANDIDATE) {
            let _ = fs::remove_file(old.path());
        }
    }
    let candidate = Passing(folder.join(format!("{CANDIDATE}{}", std::process::id())));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&candidate.0)
        .map_err(io)?;
    let mut shown = u64::MAX;
    from.large(
        &format!("artifacts/elastos-{artifact}"),
        &release.sha256,
        release.size,
        &mut file,
        |have, all| {
            // One message for each percent is enough.
            let all = all.unwrap_or(0);
            let now = (have * 100).checked_div(all).unwrap_or(have >> 20);
            if now != shown {
                shown = now;
                seen(Step::Get, have, all);
            }
            Ok(())
        },
    )
    .map_err(|why| {
        if why.contains("checksum") || why.contains("larger") {
            Trouble::NotFromMaker(why)
        } else {
            Trouble::NoAnswer(why)
        }
    })?;
    file.sync_all().map_err(io)?;
    drop(file);
    Ok(candidate)
}

fn starts(candidate: &Path, release: &Release) -> bool {
    // The program names its own version, and says nothing else.
    let named = spawn_fresh(
        Command::new(candidate)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .and_then(|child| child.wait_with_output());
    let expected = format!("elastos {}\n", release.version);
    named.is_ok_and(|out| {
        out.status.success() && out.stderr.is_empty() && out.stdout == expected.as_bytes()
    })
}

fn make_folder(folder: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if folder.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(folder)?;
    // Whatever this session masks away.
    fs::set_permissions(folder, fs::Permissions::from_mode(mode))
}

/// Hands the checked release to its own installation writer.
fn write_in(
    place: &Place,
    release: &Release,
    gateway: &str,
    installer: &str,
    signed: [&[u8]; 2],
    candidate: &Path,
) -> Result<(), Trouble> {
    let refused = |why: String| {
        eprintln!("{why}");
        Trouble::NotPlaced(why)
    };
    let program = place.program();
    let gateway = gateway.trim_end_matches('/');
    let sources = release::sources(release, gateway, installer, &program.to_string_lossy());
    let mut files = Vec::new();
    for (name, bytes) in [
        (
            "sources",
            serde_json::to_vec_pretty(&sources).unwrap_or_default(),
        ),
        ("head", signed[0].to_vec()),
        ("release", signed[1].to_vec()),
    ] {
        let file = Passing(place.own.join(format!("new-{name}.json")));
        crate::place::write_whole(&file.0, &bytes, 0o600)
            .map_err(|error| refused(error.to_string()))?;
        files.push(file);
    }
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let (data, program) = (text(&place.data), text(&program));
    let own: Vec<String> = files.iter().map(|file| text(&file.0)).collect();
    let runtime = text(candidate);
    let mut args = vec![
        "install-release",
        "--data-dir",
        &data,
        "--binary",
        &program,
        "--candidate",
        &runtime,
        &own[0],
        &own[1],
        &own[2],
        "--check",
    ];
    command(place, candidate, &args, |_| {}).map_err(refused)?;
    // Parts of an earlier installation do not make this one ready: `finish`
    // has to come to its end first.
    let parts = fs::remove_file(place.data.join("components.json"));
    gone(parts).map_err(|error| refused(error.to_string()))?;
    args.pop();
    command(place, candidate, &args, |_| {}).map_err(refused)
}

/// Everything after the program is in its place. Each try does all of it, in
/// this order: Home does not start before its protected files were checked.
fn finish(place: &Place, seen: &mut Seen) -> Result<(), Trouble> {
    seen(Step::Place, 0, 0);
    // Setup writes the manifest and Home before the last app. Keep the
    // pending state across retries and restarts, including a stopped setup.
    let pending = place.setup_pending();
    let failed = |error: std::io::Error| Trouble::NotPlaced(error.to_string());
    crate::place::write_whole(&pending, b"", 0o600).map_err(failed)?;
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let id = std::process::id();
    let data = text(&place.data);
    let backup = text(
        &place
            .data
            .join(format!("backups/principal-root-upgrade-{now}-{id}")),
    );
    let args = [
        "principal-root-upgrade",
        "--data-dir",
        &data,
        "--backup-dir",
        &backup,
    ];
    command(place, &place.program(), &args, |_| {}).map_err(Trouble::NotChecked)?;
    parts(place, seen)?;
    fs::remove_file(pending).map_err(failed)
}

/// `[12/41] name …`, as Home's setup writes when no terminal watches.
fn part_of(line: &str) -> Option<(u64, u64)> {
    let (count, _) = line.trim_start().strip_prefix('[')?.split_once(']')?;
    let (at, all) = count.split_once('/')?;
    let (at, all) = (at.trim().parse().ok()?, all.trim().parse().ok()?);
    (at <= all).then_some((at, all))
}

fn parts(place: &Place, seen: &mut Seen) -> Result<(), Trouble> {
    seen(Step::Parts, 0, 0);
    let done = command(place, &place.program(), &["setup"], |line| {
        if let Some((at, all)) = part_of(line) {
            seen(Step::Parts, at, all);
        }
    });
    done.map_err(|why| {
        if why.contains("free space") || why.contains("disk space") {
            Trouble::DiskFull
        } else {
            Trouble::NoParts(why)
        }
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::get::tests::{serve, Files};
    use crate::process::tests::{fake_program, said};
    use crate::release::tests::{did, head_for, maker_key, payload, sealed};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    type Requests = Arc<Mutex<Vec<String>>>;

    /// A maker's place with one release, and an empty computer in the same
    /// home folder.
    pub fn a_release() -> (tempfile::TempDir, Place, Maker, Files) {
        let (root, place, maker, files, _) = release_with(
            release::platform().unwrap(),
            fs::read(fake_program()).unwrap(),
            None,
        );
        (root, place, maker, files)
    }

    fn release_with(
        platform: &str,
        program: Vec<u8>,
        glibc: Option<Vec<u8>>,
    ) -> (tempfile::TempDir, Place, Maker, Files, Requests) {
        // Folders above must belong to this person or the system.
        let root = tempfile::tempdir_in(std::env::var_os("HOME").unwrap()).unwrap();
        let place = Place::under(
            root.path().to_path_buf(),
            |_| None,
            root.path().join("icon"),
        );
        let key = maker_key();
        let installer = include_bytes!("../../../../scripts/install.sh");
        let files = Files::default();
        let mut data = payload(&program, installer);
        if let Some(other) = glibc {
            let mut entry = data["platforms"][release::platform().unwrap()].take();
            entry["glibc"] = json!({"min_version": "2.35", "binary": {
                "cid": "second", "sha256": release::hex(&Sha256::digest(&other)), "size": other.len()
            }});
            data["platforms"] = json!({(platform): entry});
            files
                .lock()
                .unwrap()
                .insert(format!("artifacts/elastos-{platform}-glibc"), other);
        }
        let signed = sealed(&data, "elastos.release.v1", &key);
        let head = sealed(&head_for(&signed), "elastos.release.head.v1", &key);
        files.lock().unwrap().extend([
            ("release-head.json".to_owned(), head),
            ("release.json".to_owned(), signed),
            ("install.sh".to_owned(), installer.to_vec()),
            (format!("artifacts/elastos-{platform}"), program),
        ]);
        let (publisher_gateway, asked) = serve(files.clone(), None);
        let maker = Maker {
            maintainer_did: did(&key),
            publisher_gateway,
        };
        (root, place, maker, files, asked)
    }

    const LINUX: &str = "x86_64-linux";
    const GLIBC: &str = "artifacts/elastos-x86_64-linux-glibc";
    const STATIC: &str = "artifacts/elastos-x86_64-linux";
    const FAILS: &[u8] = b"#!/bin/sh\necho \"$1\" >> \"${0%/*}/attempts\"\nexit 1\n";

    fn artifacts(asked: &Requests) -> Vec<String> {
        asked
            .lock()
            .unwrap()
            .iter()
            .filter(|path| path.starts_with("artifacts/"))
            .map(|path| path.split('@').next().unwrap().to_owned())
            .collect()
    }

    fn install_linux(place: &Place, maker: &Maker) -> Result<(), Trouble> {
        install_for(
            place,
            maker,
            LINUX,
            || Some("glibc 2.35\n".into()),
            &mut |_, _, _| {},
        )
    }

    /// The same versions and lists as in the installer's own two tests.
    #[test]
    fn a_linux_that_cannot_run_home_is_refused_before_any_download_or_change() {
        let on = |version: &str, parts: &str| {
            Some(Linux {
                version: format!("{version}\n"),
                parts: parts.into(),
            })
        };
        let good = "lockdown,capability,landlock,yama";
        let (_root, place, maker, _, asked) = release_with(
            release::platform().unwrap(),
            fs::read(fake_program()).unwrap(),
            None,
        );
        let refused = |linux| {
            let why = install_on(linux, &place, &maker, &mut |_, _, _| panic!("a step began"))
                .unwrap_err();
            assert_eq!(why.again(false), "", "trying again cannot help");
            why
        };
        for unfinished in [false, true] {
            if unfinished {
                crate::place::write_whole(&place.program(), b"x", 0o755).unwrap();
                assert_eq!(installation(&place), Installation::Unfinished);
            }
            for version in ["6.1.0-13-amd64", "5.15.148-tegra", "5.4.0", "4.20", "6", ""] {
                let why = refused(on(version, good));
                assert!(matches!(why, Trouble::OldLinux(_)), "{version}: {why:?}");
                assert!(why.exact().contains(version));
            }
            for parts in ["lockdown,capability,yama", "capability,landlock_old"] {
                let why = refused(on("6.8.0-45-generic", parts));
                assert!(matches!(why, Trouble::NoLandlock(_)), "{parts}: {why:?}");
                assert!(why.exact().contains(parts));
            }
            assert!(asked.lock().unwrap().is_empty());
            assert!(!place.data.exists() && !place.own.exists());
        }
        fs::remove_file(place.program()).unwrap();
        for version in ["6.2.0-1-generic", "6.12.3", "10.0.1"] {
            runs_home(&on(version, good).unwrap()).unwrap();
        }
        // Nobody can read the list: that is not a no.
        install_on(on("6.8.0", ""), &place, &maker, &mut |_, _, _| {}).unwrap();
        assert!(matches!(installation(&place), Installation::Ready { .. }));

        let installer = include_str!("../../../../scripts/install.sh");
        assert!(installer.contains("< 6002 ))"));
        assert!(installer.contains("cat /sys/kernel/security/lsm"));
    }

    #[test]
    fn linux_installs_the_signed_glibc_program() {
        let program = fs::read(fake_program()).unwrap();
        let (_root, place, maker, _, asked) =
            release_with(LINUX, FAILS.to_vec(), Some(program.clone()));
        install_linux(&place, &maker).unwrap();
        assert_eq!(artifacts(&asked), [GLIBC]);
        assert_eq!(fs::read(place.program()).unwrap(), program);
    }

    #[test]
    fn linux_retries_static_only_after_a_failed_version_check() {
        for works in [true, false] {
            let program = if works {
                fs::read(fake_program()).unwrap()
            } else {
                FAILS.to_vec()
            };
            let (_root, place, maker, _, asked) =
                release_with(LINUX, program.clone(), Some(FAILS.to_vec()));
            let result = install_linux(&place, &maker);
            assert_eq!(artifacts(&asked), [GLIBC, STATIC]);
            let attempts = place.program().with_file_name("attempts");
            if works {
                result.unwrap();
                assert_eq!(fs::read_to_string(attempts).unwrap(), "--version\n");
                assert_eq!(fs::read(place.program()).unwrap(), program);
            } else {
                assert!(matches!(result, Err(Trouble::NotPlaced(_))));
                assert_eq!(
                    fs::read_to_string(attempts).unwrap(),
                    "--version\n--version\n"
                );
                assert!(!place.program().exists());
            }
        }
    }

    #[test]
    fn a_missing_or_corrupt_glibc_download_never_requests_static() {
        for missing in [true, false] {
            let (_root, place, maker, files, asked) = release_with(
                LINUX,
                fs::read(fake_program()).unwrap(),
                Some(FAILS.to_vec()),
            );
            if missing {
                files.lock().unwrap().remove(GLIBC).unwrap();
            } else {
                files.lock().unwrap().get_mut(GLIBC).unwrap()[0] ^= 1;
            }
            let error = install_linux(&place, &maker).unwrap_err();
            if missing {
                assert!(matches!(error, Trouble::NoAnswer(_)));
            } else {
                assert!(matches!(error, Trouble::NotFromMaker(why) if why.contains("checksum")));
            }
            let paths = artifacts(&asked);
            assert!(!paths.is_empty() && paths.iter().all(|path| path == GLIBC));
            assert!(!place.program().exists());
        }
    }

    #[test]
    fn a_stale_parts_list_that_cannot_be_removed_stops_placement() {
        let (_root, place, maker, _) = a_release();
        fs::create_dir_all(place.data.join("components.json")).unwrap();
        fs::create_dir_all(place.data.join("capsules/home")).unwrap();
        let trouble = install(&place, &maker, &mut |_, _, _| {}).unwrap_err();
        assert!(matches!(trouble, Trouble::NotPlaced(_)), "{trouble:?}");
        assert_eq!(said(&place), ["install-release --check"]);
        assert_eq!(installation(&place), Installation::None);
    }

    #[test]
    fn home_is_checked_then_placed_then_gets_its_parts() {
        let (_root, place, maker, _) = a_release();
        let mut steps = Vec::new();
        install(&place, &maker, &mut |step, have, all| {
            steps.push((step, have, all))
        })
        .unwrap();
        assert_eq!(
            said(&place),
            [
                "install-release --check",
                "install-release",
                "principal-root-upgrade",
                "setup"
            ]
        );
        assert_eq!(
            installation(&place),
            Installation::Ready {
                version: "3.1.0".into()
            }
        );
        assert_eq!(
            fs::read(place.program()).unwrap(),
            fs::read(fake_program()).unwrap()
        );
        assert_eq!(steps[0], (Step::Check, 0, 0));
        assert!(steps
            .iter()
            .any(|step| matches!(step, (Step::Get, have, all) if have == all)));
        assert_eq!(
            steps[steps.len() - 3..],
            [
                (Step::Parts, 0, 0),
                (Step::Parts, 1, 2),
                (Step::Parts, 2, 2)
            ]
        );
        // Nothing passing stays, and a second press changes nothing.
        assert_eq!(
            fs::read_dir(place.program().parent().unwrap())
                .unwrap()
                .count(),
            1
        );
        assert_eq!(fs::read_dir(&place.own).unwrap().count(), 1);
        install(&place, &maker, &mut |_, _, _| panic!("nothing to do")).unwrap();
    }

    #[test]
    fn a_release_of_somebody_else_changes_nothing() {
        for name in [
            "release.json",
            "release-head.json",
            "install.sh",
            "artifacts",
        ] {
            let (_root, place, maker, files) = a_release();
            for (path, bytes) in files.lock().unwrap().iter_mut() {
                if path.starts_with(name) {
                    let at = bytes.len() / 2;
                    bytes[at] ^= 1;
                }
            }
            let trouble = install(&place, &maker, &mut |_, _, _| {}).unwrap_err();
            assert!(
                matches!(trouble, Trouble::NotFromMaker(_)),
                "{name}: {trouble:?}"
            );
            assert_eq!(said(&place), [""; 0], "{name}");
            assert!(!place.program().exists());
            assert_eq!(installation(&place), Installation::None);
        }
    }

    #[test]
    fn what_stops_an_installation_has_its_own_name_and_a_second_try_goes_on() {
        let (_root, place, maker, files) = a_release();
        let run = || install(&place, &maker, &mut |_, _, _| {});
        let release = files.lock().unwrap().remove("release.json").unwrap();
        assert!(matches!(run().unwrap_err(), Trouble::NoAnswer(_)));
        files.lock().unwrap().insert("release.json".into(), release);
        fs::create_dir_all(&place.data).unwrap();
        let fail = |name: &str| place.data.join(format!("fail-{name}"));
        fs::write(fail("install-release"), "refused here").unwrap();
        assert_eq!(
            run().unwrap_err(),
            Trouble::NotPlaced("refused here".into())
        );
        assert_eq!(installation(&place), Installation::None);
        fs::remove_file(fail("install-release")).unwrap();
        fs::write(fail("setup"), "no way out on port 4433").unwrap();
        assert_eq!(
            run().unwrap_err(),
            Trouble::NoParts("no way out on port 4433".into())
        );
        assert_eq!(installation(&place), Installation::Unfinished);
        fs::write(fail("setup"), "not enough free space: this needs 3 GB").unwrap();
        assert_eq!(run().unwrap_err(), Trouble::DiskFull);
        fs::remove_file(fail("setup")).unwrap();
        run().unwrap();
        assert_eq!(
            said(&place)
                .iter()
                .filter(|line| *line == "install-release")
                .count(),
            1
        );
        fs::create_dir(place.data.join("managed-install")).unwrap();
        assert_eq!(run().unwrap_err(), Trouble::Managed);
    }

    /// The power went after the program was in its place, before the journal went.
    #[test]
    fn an_installation_that_was_cut_off_is_put_right_by_the_next_try() {
        let (_root, place, maker, _) = a_release();
        let program = fs::read(fake_program()).unwrap();
        crate::place::write_whole(&place.program(), &program, 0o755).unwrap();
        let name = ".elastos.update-journal.json";
        let journal = place.program().with_file_name(name);
        crate::place::write_whole(&journal, b"{}", 0o600).unwrap();
        fs::create_dir_all(&place.data).unwrap();
        assert_eq!(installation(&place), Installation::Unfinished);
        install(&place, &maker, &mut |_, _, _| {}).unwrap();
        assert_eq!(
            said(&place),
            [
                "install-release --check",
                "install-release",
                "principal-root-upgrade",
                "setup"
            ]
        );
        assert!(!journal.exists());
        assert!(matches!(installation(&place), Installation::Ready { .. }));
        let writer = include_str!("../../elastos-server/src/install_transaction.rs");
        assert!(writer.contains(&format!("const JOURNAL: &str = \"{name}\";")));
    }

    #[test]
    fn every_try_checks_the_protected_files_until_that_is_done() {
        for earlier_parts in [false, true] {
            let (_root, place, maker, _) = a_release();
            let run = || install(&place, &maker, &mut |_, _, _| {});
            let fail = place.data.join("fail-principal-root-upgrade");
            crate::place::write_whole(&fail, b"rerun the upgrade", 0o600).unwrap();
            if earlier_parts {
                fs::create_dir_all(place.data.join("capsules/home")).unwrap();
                fs::write(place.data.join("components.json"), "{}").unwrap();
            }
            for _ in 0..2 {
                let trouble = run().unwrap_err();
                assert_eq!(trouble, Trouble::NotChecked("rerun the upgrade".into()));
                assert_eq!(installation(&place), Installation::Unfinished);
            }
            fs::remove_file(&fail).unwrap();
            run().unwrap();
            assert_eq!(
                said(&place),
                [
                    "install-release --check",
                    "install-release",
                    "principal-root-upgrade",
                    "principal-root-upgrade",
                    "principal-root-upgrade",
                    "setup"
                ]
            );
        }
    }

    #[test]
    fn the_steps_of_setup_are_counted() {
        assert_eq!(part_of("[ 3/41] home 12 KB ... ok (0.1 s)"), Some((3, 41)));
        assert_eq!(part_of("[install] home capsule metadata ..."), None);
        assert_eq!(part_of("[9/3] x"), None);
        assert_eq!(part_of("Installing Home."), None);
    }

    #[test]
    fn two_voices_of_one_command_stay_whole_lines() {
        let root = tempfile::tempdir().unwrap();
        let place = Place::under(
            root.path().to_path_buf(),
            |_| None,
            root.path().join("icon"),
        );
        // Written in pieces, as a program writes that has no buffer.
        let script = "for n in 1 2 3 4 5 6 7 8 9; do printf '[%s/9] ' $n; printf 'part\\n'; \
                      printf 'Error: ' >&2; printf 'reason %s\\n' $n >&2; done; exit 1";
        let mut parts = 0;
        let why = command(&place, Path::new("/bin/sh"), &["-c", script], |line| {
            parts += usize::from(part_of(line).is_some());
        });
        assert_eq!((why.unwrap_err().as_str(), parts), ("reason 9", 9));
        let log = fs::read_to_string(place.log()).unwrap();
        assert_eq!(log.lines().count(), 18);
        for line in log.lines() {
            assert!(
                line.ends_with("] part") || line.starts_with("Error: reason "),
                "{log}"
            );
        }
    }

    #[test]
    fn a_download_names_its_maker() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("ElastOS Home.app/Contents");
        let maker_text = br#"{"maintainer_did":"did:key:z1","publisher_gateway":"https://m"}"#;
        for (exe, file) in [
            (
                app.join("MacOS/ElastOS Home"),
                app.join("Resources/maker.json"),
            ),
            (
                root.path().join("bin/icon"),
                root.path().join("bin/maker.json"),
            ),
        ] {
            let place = Place::under(root.path().to_path_buf(), |_| None, exe);
            assert_eq!(maker(&place).unwrap_err(), Trouble::NoMaker);
            crate::place::write_whole(&file, maker_text, 0o644).unwrap();
            assert_eq!(maker(&place).unwrap().publisher_gateway, "https://m");
        }
    }
}
