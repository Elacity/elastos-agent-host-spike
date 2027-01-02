//! Process 1.

mod address;
mod door;
mod home;
mod parts;
mod screen;
mod sys;

use crate::state::{Other, Slot, State};
use crate::statement::{self, Statement, Trust};
use parts::Disk;
use screen::say;
use serde_json::Value;
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Where people's part of the disk stands. Home's data folder is in it.
const PEOPLE: &str = "/people";
const DATA: &str = "/people/elastos";
/// What the image itself says: its version, the makers, Home's fixed parts.
const IMAGE: &str = "/etc/elastos-image.json";
const FIND_DISK: Duration = Duration::from_secs(60);

/// What the start program told us, from `/proc/cmdline`.
struct Told {
    slot: Slot,
    trying: bool,
    /// The number of the part of the disk that this system came from.
    part: String,
}

impl Told {
    fn read() -> Result<Self, String> {
        let line = fs::read_to_string("/proc/cmdline").map_err(|error| error.to_string())?;
        let word = |name: &str| {
            line.split_whitespace()
                .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
        };
        Ok(Self {
            slot: word("elastos.slot")
                .and_then(Slot::read)
                .ok_or("the start program named no system")?,
            trying: word("elastos.trying") == Some("1"),
            part: word("elastos.part").unwrap_or_default().to_lowercase(),
        })
    }
}

/// Never returns: when process 1 ends, Linux stops the computer.
pub fn first_program() -> ! {
    let second = std::env::args().nth(1).as_deref() == Some("second");
    let went = std::panic::catch_unwind(|| match second {
        false => open_the_system(),
        true => run_the_system(),
    });
    let why = match went {
        Ok(Err(why)) => why,
        Ok(Ok(never)) => match never {},
        Err(_) => "the first program of this computer has a fault".into(),
    };
    say(&format!("This computer cannot start Home: {why}."));
    if Told::read().is_ok_and(|told| told.trying) {
        say("It goes back to the earlier version now.");
        sys::power(sys::Power::Restart);
    }
    say("Your files are as they were. Type restart or off.");
    loop {
        match screen::line().as_deref() {
            Some("off") => sys::power(sys::Power::Off),
            Some("restart") | None => sys::power(sys::Power::Restart),
            Some(_) => say("Type restart or off."),
        }
    }
}

enum Never {}

/// The first half runs from memory. It finds the disk and goes over to the
/// read-only system on it.
fn open_the_system() -> Result<Never, String> {
    sys::mount("proc", "/proc", "proc", sys::PLAIN, "")?;
    sys::mount("sysfs", "/sys", "sysfs", sys::PLAIN, "")?;
    sys::mount("devtmpfs", "/dev", "devtmpfs", sys::DEVICES, "mode=0755")?;
    for name in fs::read_to_string("/drivers/order")
        .unwrap_or_default()
        .lines()
    {
        // A driver without its device is no fault: other computers have it.
        if let Err(error) = sys::load_driver(&Path::new("/drivers").join(name)) {
            say(&format!("The driver {name} was not loaded: {error}"));
        }
    }
    let told = Told::read()?;
    let disk = parts::wait_for(&told.part, FIND_DISK)?;
    let system = disk.part(slot_name(told.slot))?;
    sys::mount(&system, "/system", "squashfs", sys::SYSTEM, "")?;
    for place in ["/proc", "/sys", "/dev"] {
        sys::move_mount(place, &format!("/system{place}"))?;
    }
    sys::go_over_to("/system")?;
    let error = Command::new("/sbin/elastos-fixed-host-init")
        .arg("second")
        .env_clear()
        .exec();
    Err(format!("the system on the disk does not start: {error}"))
}

const fn slot_name(slot: Slot) -> &'static str {
    match slot {
        Slot::A => "elastos-a",
        Slot::B => "elastos-b",
    }
}

/// What this computer runs and what it can do about it.
struct System {
    told: Told,
    disk: Disk,
    trust: Trust,
    now: Statement,
}

impl System {
    fn read() -> Result<(Self, Value), String> {
        let image = fs::read(IMAGE).map_err(|error| format!("{IMAGE}: {error}"))?;
        let image: Value = serde_json::from_slice(&image).map_err(|error| error.to_string())?;
        let trust = Trust::read(&image["trust"])?;
        let told = Told::read()?;
        let disk = parts::wait_for(&told.part, FIND_DISK)?;
        let now = statement::stated(&mut disk.open(slot_name(told.slot), false)?, &trust)
            .map_err(|why| format!("the system on the disk is not whole: {why}"))?;
        let system = Self {
            told,
            disk,
            trust,
            now,
        };
        Ok((system, image))
    }

    /// Read the start words, change them, and write them back in their place.
    fn change(&self, how: impl FnOnce(State) -> Option<State>) -> Result<State, String> {
        let part = self.disk.part("elastos-start")?;
        sys::mount(&part, "/run/start", "vfat", sys::PLAIN, "umask=077")?;
        let done = (|| {
            let path = Path::new("/run/start/elastos/state");
            let state = State::read(&fs::read(path).map_err(|error| error.to_string())?)?;
            let Some(new) = how(state) else {
                return Ok(state);
            };
            sys::write_in_place(path, &new.write())
                .map_err(|error| format!("the start words could not be written: {error}"))?;
            Ok(new)
        })();
        sys::unmount("/run/start")?;
        done
    }

    fn other(&self) -> &'static str {
        slot_name(self.told.slot.other())
    }

    /// The version in the slot that does not run, when it can start.
    fn earlier(&self) -> Result<Statement, String> {
        if self.change(|_| None)?.other != Other::Good {
            return Err("there is no other version on this computer".into());
        }
        statement::stated(&mut self.disk.open(self.other(), false)?, &self.trust)
    }

    /// Check the whole update first, so that one which is refused leaves the
    /// earlier system where it is. Then copy it to the slot that does not run,
    /// read it back, and let the next start try it. Until the last step this
    /// computer starts as before.
    fn take(&self, from: &mut (impl io::Read + io::Seek)) -> Result<Statement, String> {
        let room = self.disk.room(self.other())?;
        let offered = statement::read_system(from, &self.trust, room, |_| Ok(()))?;
        statement::may_update(&self.now, &offered)?;
        from.rewind().map_err(|error| error.to_string())?;
        self.change(|state| Some(state.emptied()))?;
        let mut slot = self.disk.open(self.other(), true)?;
        let new = statement::read_system(from, &self.trust, room, |part| {
            io::Write::write_all(&mut slot, part)
        })?;
        if new != offered {
            return Err("the disk with it changed while it was read".into());
        }
        sys::settle(&slot).map_err(|error| format!("it could not be written: {error}"))?;
        let mut again = self.disk.open(self.other(), false)?;
        if statement::read_system(&mut again, &self.trust, room, |_| Ok(()))? != new {
            return Err("the disk did not keep it".into());
        }
        self.change(|state| Some(state.trying(Other::New)))?;
        Ok(new)
    }
}

/// The second half runs from the disk and stays until the computer stops.
fn run_the_system() -> Result<Never, String> {
    sys::mount("tmpfs", "/run", "tmpfs", sys::PLAIN, "mode=0755,size=16m")?;
    sys::mount("tmpfs", "/tmp", "tmpfs", sys::PLAIN, "mode=1777,size=25%")?;
    for folder in ["/dev/pts", "/run/start"] {
        fs::create_dir(folder).map_err(|error| format!("{folder}: {error}"))?;
    }
    // Every Linux computer has this name. Some kernels look a program up by it
    // when Home starts one that it holds open.
    std::os::unix::fs::symlink("/proc/self/fd", "/dev/fd")
        .map_err(|error| format!("/dev/fd: {error}"))?;
    sys::mount(
        "devpts",
        "/dev/pts",
        "devpts",
        sys::DEVICES,
        "mode=0600,ptmxmode=0666",
    )?;
    sys::mount("cgroup2", "/sys/fs/cgroup", "cgroup2", sys::PLAIN, "")?;
    fs::write("/run/resolv.conf", "").map_err(|error| error.to_string())?;
    let (system, image) = System::read()?;
    say(&format!("\nElastOS {}\n", system.now.version));
    sys::not_before(image["made"].as_i64().unwrap_or_default());
    sys::mount(
        &system.disk.part("elastos-people")?,
        PEOPLE,
        "ext4",
        sys::PEOPLE,
        "",
    )
    .map_err(|why| format!("the part of the disk with your files does not open: {why}"))?;
    let fixed: Vec<&str> = image["parts"]
        .as_array()
        .map(|parts| parts.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    home::lay_out(&fixed)?;
    home::record(image["apps"].as_object())?;
    let ends = home::ends()?;
    address::keep();
    let door = door::open();
    home::stay(&system, door, ends)
}
