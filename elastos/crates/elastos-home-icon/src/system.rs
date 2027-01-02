//! What the two systems keep about a program: that it starts at sign-in, that
//! it stands among the apps, and which program opens a page.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::place::{write_whole, Place, ID, NAME, PART};

/// Said by the entry for sign-in: start Home and open no page.
pub const QUIET: &str = "--quiet";
const ICON_SVG: &[u8] = include_bytes!("../pictures/home.svg");

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One word of an `Exec=` line, by the rules of the desktop entry format.
fn exec_word(text: &str) -> String {
    let mut word = String::from("\"");
    for letter in text.chars() {
        match letter {
            '"' | '`' | '$' | '\\' => word.extend(['\\', '\\', letter]),
            '%' => word.push_str("%%"),
            _ => word.push(letter),
        }
    }
    word + "\""
}

fn sign_in_file(place: &Place) -> PathBuf {
    if cfg!(target_os = "macos") {
        place.config.join(format!("{ID}.plist"))
    } else {
        place.config.join(format!("{ID}.desktop"))
    }
}

fn sign_in_text(exe: &Path, mac: bool) -> String {
    let exe = exe.to_string_lossy();
    if mac {
        let exe = xml(&exe);
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{ID}</string>
    <key>AssociatedBundleIdentifiers</key>
    <string>{ID}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>{QUIET}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
        )
    } else {
        format!(
            "[Desktop Entry]\nType=Application\nName={NAME}\nComment=Starts your Home when you sign in\nExec={} {QUIET}\nIcon={ID}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
            exec_word(&exe)
        )
    }
}

pub fn starts_with_computer(place: &Place) -> bool {
    fs::read_to_string(sign_in_file(place)).is_ok_and(|text| {
        // A desktop's own settings switch an entry off with one of these.
        !text.contains("\nHidden=true") && !text.contains("\nX-GNOME-Autostart-enabled=false")
    })
}

/// The entry only names this program. It holds from the next sign-in on.
pub fn start_with_computer(place: &Place, on: bool) -> io::Result<()> {
    let file = sign_in_file(place);
    if on {
        let text = sign_in_text(&place.exe, cfg!(target_os = "macos"));
        write_whole(&file, text.as_bytes(), 0o644)
    } else {
        gone(fs::remove_file(file))
    }
}

pub fn gone(done: io::Result<()>) -> io::Result<()> {
    match done {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Where the program stays on this computer. A download is opened from a disk
/// image or a folder of downloads, which can go away.
pub fn settled(place: &Place) -> bool {
    match place.bundle() {
        Some(bundle) => {
            let folder = bundle.parent().unwrap_or(&bundle);
            folder == Path::new("/Applications") || folder == place.apps
        }
        // A Mac program outside an app is a developer's build.
        None if cfg!(target_os = "macos") => true,
        None => place.exe.starts_with("/usr/") || place.exe.starts_with(&place.own),
    }
}

/// Puts the program among this person's apps and returns its new place.
pub fn settle(place: &Place) -> Result<PathBuf, String> {
    if settled(place) {
        return Ok(place.exe.clone());
    }
    match place.bundle() {
        Some(bundle) => settle_app(place, &bundle, Path::new("/Applications")),
        None => settle_file(place).map_err(|error| error.to_string()),
    }
}

fn settle_app(place: &Place, bundle: &Path, all_apps: &Path) -> Result<PathBuf, String> {
    let inside = place.exe.strip_prefix(bundle).map_err(|e| e.to_string())?;
    let name = format!("{NAME}.app");
    let mut last = String::new();
    for folder in [all_apps, &place.apps] {
        let target = folder.join(&name);
        let fresh = folder.join(format!(".{name}.{}", std::process::id()));
        let old = folder.join(format!(".{name}.old.{}", std::process::id()));
        let done = (|| -> Result<(), String> {
            if folder == place.apps {
                fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            } else if !folder.is_dir() {
                return Err(format!("{} is no folder", folder.display()));
            }
            // The person has just let the system check and open these very
            // files, so the copy is not asked about again.
            let copied = Command::new("/usr/bin/ditto")
                .arg("--noqtn")
                .args([bundle, &fresh])
                .stdin(Stdio::null())
                .output()
                .map_err(|e| e.to_string())?;
            if !copied.status.success() {
                return Err(String::from_utf8_lossy(&copied.stderr).into_owned());
            }
            if target.exists() {
                fs::rename(&target, &old).map_err(|e| e.to_string())?;
            }
            fs::rename(&fresh, &target).map_err(|error| {
                let _ = fs::rename(&old, &target);
                error.to_string()
            })
        })();
        let _ = fs::remove_dir_all(&fresh);
        match done {
            Ok(()) => {
                let _ = fs::remove_dir_all(&old);
                return Ok(target.join(inside));
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn settle_file(place: &Place) -> io::Result<PathBuf> {
    place.make_own()?;
    let target = place.own.join(PART);
    write_whole(&target, &fs::read(&place.exe)?, 0o755)?;
    // A later installation from here still knows the maker.
    let maker = "maker.json";
    if let Ok(text) = fs::read(place.exe.with_file_name(maker)) {
        write_whole(&place.own.join(maker), &text, 0o644)?;
    }
    let icon = place.own.join("home.svg");
    write_whole(&icon, ICON_SVG, 0o644)?;
    let entry = app_entry(&target.to_string_lossy(), &icon.to_string_lossy());
    let file = place.apps.join(format!("{ID}.desktop"));
    write_whole(&file, entry.as_bytes(), 0o644)?;
    Ok(target)
}

/// The entry among the apps of a Linux desktop. The three extra words stand in
/// the menu of the icon, also where the desktop has no place for a sign.
pub fn app_entry(exe: &str, icon: &str) -> String {
    let exe = exec_word(exe);
    let more = |id: &str, name: &str, word: &str| {
        format!("\n[Desktop Action {id}]\nName={name}\nExec={exe} {word}\n")
    };
    format!(
        "[Desktop Entry]\nType=Application\nName={NAME}\nComment=Your own Home, on your own computer\nExec={exe}\nIcon={icon}\nTerminal=false\nCategories=Utility;\nStartupNotify=false\nActions=page;stop;remove;\n{}{}{}",
        more("page", "Is Home running?", "--page"),
        more("stop", "Stop Home", "--stop"),
        more("remove", "Remove Home…", "--remove"),
    )
}

/// Opens an address with the program that this person uses for it. Whoever
/// names a program in `BROWSER`, as for other commands, gets that one.
pub fn open(address: &str) -> io::Result<()> {
    let own = std::env::var_os("BROWSER").map(PathBuf::from);
    let own = own.filter(|program| program.is_absolute() && address.starts_with("http"));
    let mut openers: Vec<(PathBuf, &[&str])> = own.into_iter().map(|own| (own, &[][..])).collect();
    if cfg!(target_os = "macos") {
        openers.push(("/usr/bin/open".into(), &[]));
    } else {
        openers.push(("xdg-open".into(), &[]));
        openers.push(("gio".into(), &["open"]));
    }
    try_openers(Purpose::Open, address, openers)
}

enum Purpose {
    Open,
    Notice,
}

fn try_openers(
    purpose: Purpose,
    address: &str,
    openers: Vec<(PathBuf, &[&str])>,
) -> io::Result<()> {
    let mut last = io::Error::other("no program opens a page");
    for (opener, words) in openers {
        let mut command = Command::new(&opener);
        command
            .args(words)
            .arg(address)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let started = Instant::now();
        match spawn_fresh(&mut command).and_then(|mut child| child.wait()) {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => {
                let delivered = match purpose {
                    // An attached browser can exit long after it used the one-use address.
                    Purpose::Open => started.elapsed() >= Duration::from_secs(5),
                    // Closing a Zenity dialog returns 1 after the person saw it.
                    Purpose::Notice => opener.ends_with("zenity") && status.code() == Some(1),
                };
                if delivered {
                    return Ok(());
                }
                last = io::Error::other(format!("opener exited with {status}"));
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Desktop launches have no terminal. Keep the one-use address out of the notice.
pub fn open_failed(log_file: bool) {
    let message = if log_file {
        "The log did not open. Choose a text editor for log files and try again."
    } else {
        "The browser did not open. Choose a default browser in your computer’s settings, then open ElastOS Home again."
    };
    let notices: Vec<(PathBuf, &[&str])> = if cfg!(target_os = "macos") {
        vec![(
            "/usr/bin/osascript".into(),
            &[
                "-e",
                "on run argv",
                "-e",
                "display alert \"ElastOS Home\" message (item 1 of argv)",
                "-e",
                "end run",
            ],
        )]
    } else {
        linux_notices(|name| std::env::var_os(name))
    };
    if try_openers(Purpose::Notice, message, notices).is_err() {
        eprintln!("{message}");
    }
}

fn linux_notices(
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(PathBuf, &'static [&'static str])> {
    let mut notices: Vec<(PathBuf, &[&str])> = Vec::new();
    // Without a display, GTK exits with the same code as a dismissed dialog.
    if ["DISPLAY", "WAYLAND_DISPLAY"]
        .into_iter()
        .any(|name| get(name).is_some_and(|value| !value.is_empty()))
    {
        notices.push((
            "zenity".into(),
            &["--error", "--title=ElastOS Home", "--text"],
        ));
        notices.push(("kdialog".into(), &["--title", NAME, "--error"]));
    }
    notices.push(("notify-send".into(), &[NAME]));
    notices
}

/// Starts a program whose file was written a moment ago. Linux refuses that
/// while another start of this process still holds the file open.
pub fn spawn_fresh(command: &mut Command) -> io::Result<Child> {
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) && tries < 200 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
}

#[cfg(test)]
#[path = "../../elastos-common/tests/fixtures/program_dir.rs"]
mod program_dir;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_browser_failure_does_not_open_the_address_again() {
        let root = tempfile::tempdir().unwrap();
        let reopened = root.path().join("reopened");
        try_openers(
            Purpose::Open,
            reopened.to_str().unwrap(),
            vec![
                ("/bin/sh".into(), &["-c", "sleep 5 && exit 1"]),
                ("/bin/sh".into(), &["-c", r#": > "$0""#]),
            ],
        )
        .unwrap();
        assert!(!reopened.exists());
    }

    #[test]
    fn dialogs_need_a_display_but_notify_send_does_not() {
        let programs = |notices: Vec<(PathBuf, &[&str])>| {
            notices
                .into_iter()
                .map(|(path, _)| path)
                .collect::<Vec<_>>()
        };
        let headless = [PathBuf::from("notify-send")];
        assert_eq!(programs(linux_notices(|_| None)), headless);
        assert_eq!(programs(linux_notices(|_| Some("".into()))), headless);
        for display in ["DISPLAY", "WAYLAND_DISPLAY"] {
            let notices = linux_notices(|name| (name == display).then(|| "display".into()));
            assert_eq!(
                programs(notices),
                ["zenity", "kdialog", "notify-send"].map(PathBuf::from)
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_busy_notice_program_runs_when_the_writer_closes() {
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("notice");
        write_whole(&program, b"#!/bin/sh\nexit 0\n", 0o755).unwrap();
        let writer = fs::OpenOptions::new().write(true).open(&program).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(writer);
        });
        let result = try_openers(Purpose::Notice, "message", vec![(program, &[])]);
        release.join().unwrap();
        result.unwrap();
    }

    #[test]
    fn dismissing_zenity_does_not_show_another_notice() {
        let root = program_dir::ProgramDir::new().unwrap();
        let zenity = root.path().join("zenity");
        let repeated = root.path().join("repeated");
        write_whole(&zenity, b"#!/bin/sh\nexit 1\n", 0o755).unwrap();
        try_openers(
            Purpose::Notice,
            repeated.to_str().unwrap(),
            vec![
                (zenity, &["--error"]),
                ("/bin/sh".into(), &["-c", r#": > "$0""#]),
            ],
        )
        .unwrap();
        assert!(!repeated.exists());
    }

    #[test]
    fn only_zenity_exit_one_counts_as_dismissal() {
        let root = program_dir::ProgramDir::new().unwrap();
        let zenity = root.path().join("zenity");
        write_whole(&zenity, b"#!/bin/sh\nexit 255\n", 0o755).unwrap();
        let error =
            try_openers(Purpose::Notice, "message", vec![(zenity, &["--error"])]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        let other = (PathBuf::from("/bin/sh"), &["-c", "exit 1"][..]);
        let error = try_openers(Purpose::Notice, "message", vec![other]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn a_failed_opener_tries_the_next_one_and_reports_exhaustion() {
        let root = tempfile::tempdir().unwrap();
        let opened = root.path().join("opened");
        let fails: (PathBuf, &[&str]) = ("/bin/sh".into(), &["-c", "exit 1"]);
        try_openers(
            Purpose::Open,
            opened.to_str().unwrap(),
            vec![fails.clone(), ("/bin/sh".into(), &["-c", r#": > "$0""#])],
        )
        .unwrap();
        assert!(opened.exists());
        let error = try_openers(Purpose::Open, "page", vec![fails]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    fn place(root: &Path, exe: &Path) -> Place {
        Place::under(root.to_path_buf(), |_| None, exe.to_path_buf())
    }

    #[test]
    fn it_starts_with_the_computer_only_while_the_person_wants_it() {
        let root = tempfile::tempdir().unwrap();
        let place = place(
            root.path(),
            Path::new("/Applications/A & B.app/Contents/MacOS/x"),
        );
        assert!(!starts_with_computer(&place));
        start_with_computer(&place, true).unwrap();
        assert!(starts_with_computer(&place));
        let text = fs::read_to_string(sign_in_file(&place)).unwrap();
        assert!(text.contains(QUIET), "{text}");
        start_with_computer(&place, false).unwrap();
        start_with_computer(&place, false).unwrap();
        assert!(!starts_with_computer(&place));
        let off = "[Desktop Entry]\nHidden=true\n";
        write_whole(&sign_in_file(&place), off.as_bytes(), 0o644).unwrap();
        assert!(!starts_with_computer(&place));
    }

    #[test]
    fn a_path_with_strange_letters_stays_one_word() {
        assert_eq!(exec_word("/a b/c$d%e\"f"), "\"/a b/c\\\\$d%%e\\\\\"f\"");
        let text = sign_in_text(Path::new("/A & <B>/x"), true);
        assert!(text.contains("<string>/A &amp; &lt;B&gt;/x</string>"));
        assert!(sign_in_text(Path::new("/a b/x"), false).contains("\nExec=\"/a b/x\" --quiet\n"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_reads_the_entry_for_sign_in() {
        let root = tempfile::tempdir().unwrap();
        let place = place(
            root.path(),
            Path::new("/Applications/A & B.app/Contents/MacOS/x"),
        );
        start_with_computer(&place, true).unwrap();
        let output = Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(sign_in_file(&place))
            .output()
            .unwrap();
        let entry: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            entry["ProgramArguments"][0],
            "/Applications/A & B.app/Contents/MacOS/x"
        );
        assert_eq!(entry["ProgramArguments"][1], QUIET);
        assert_eq!(entry["RunAtLoad"], true);
        assert_eq!(entry["KeepAlive"], serde_json::Value::Null);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_download_moves_among_the_apps_and_replaces_the_older_one() {
        let root = tempfile::tempdir().unwrap();
        let download = root.path().join("Volumes/ElastOS Home.app");
        let exe = download.join("Contents/MacOS/ElastOS Home");
        write_whole(&exe, b"new", 0o755).unwrap();
        let place = place(&root.path().join("me"), &exe);
        assert_eq!(place.bundle(), Some(download.clone()));
        assert!(!settled(&place));
        let all = root.path().join("Applications");
        let inside = "ElastOS Home.app/Contents/MacOS/ElastOS Home";
        write_whole(&all.join(inside), b"old", 0o755).unwrap();
        write_whole(&all.join("ElastOS Home.app/Contents/leftover"), b"", 0o644).unwrap();
        assert_eq!(
            settle_app(&place, &download, &all).unwrap(),
            all.join(inside)
        );
        assert_eq!(fs::read(all.join(inside)).unwrap(), b"new");
        assert!(!all.join("ElastOS Home.app/Contents/leftover").exists());
        assert_eq!(fs::read_dir(&all).unwrap().count(), 1);
        // No right to write there, or no such folder: this person's own folder of apps.
        use std::os::unix::fs::PermissionsExt;
        let closed = root.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o555)).unwrap();
        for none in [closed, root.path().join("nothing/here")] {
            assert_eq!(
                settle_app(&place, &download, &none).unwrap(),
                place.apps.join(inside)
            );
            assert!(!none.join("ElastOS Home.app").exists());
            fs::remove_dir_all(&place.apps).unwrap();
        }
        let settled_place = Place {
            exe: place.apps.join(inside),
            ..place
        };
        assert!(settled(&settled_place));
    }

    #[test]
    fn a_single_file_stays_in_its_own_folder_and_gets_an_entry_among_the_apps() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("Downloads/elastos-home-icon");
        write_whole(&exe, b"program", 0o755).unwrap();
        let place = place(root.path(), &exe);
        let target = settle_file(&place).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"program");
        let entry = fs::read_to_string(place.apps.join(format!("{ID}.desktop"))).unwrap();
        assert!(
            entry.contains(&format!("\nExec=\"{}\"\n", target.display())),
            "{entry}"
        );
        assert!(entry.contains("--stop") && entry.contains("--remove"));
        assert!(!entry.contains("Terminal=true"));
    }
}
