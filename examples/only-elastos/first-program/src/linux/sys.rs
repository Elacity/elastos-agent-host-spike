//! The few things that only process 1 asks Linux for.

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

pub const PLAIN: libc::c_ulong = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
pub const DEVICES: libc::c_ulong = libc::MS_NOSUID | libc::MS_NOEXEC;
pub const SYSTEM: libc::c_ulong = libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV;
/// People's files are never programs.
pub const PEOPLE: libc::c_ulong = PLAIN | libc::MS_NOATIME;

fn text(word: &str) -> Result<CString, String> {
    CString::new(word).map_err(|_| "a name has a zero byte".to_owned())
}

fn last(what: &str) -> String {
    format!("{what}: {}", io::Error::last_os_error())
}

pub fn mount(
    from: &str,
    to: &str,
    kind: &str,
    flags: libc::c_ulong,
    more: &str,
) -> Result<(), String> {
    let (from, at, kind, more) = (text(from)?, text(to)?, text(kind)?, text(more)?);
    // SAFETY: all four texts end with a zero byte and live through the call.
    let done = unsafe {
        libc::mount(
            from.as_ptr(),
            at.as_ptr(),
            kind.as_ptr(),
            flags,
            more.as_ptr().cast(),
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(last(to))
    }
}

pub fn move_mount(from: &str, to: &str) -> Result<(), String> {
    mount(from, to, "", libc::MS_MOVE, "")
}

/// Show `from`, which is on the read-only system, at `to` as well. It stays
/// read-only there: Linux takes the limits of the first mount over.
pub fn show(from: &str, to: &str) -> Result<(), String> {
    mount(from, to, "", libc::MS_BIND, "")
}

pub fn unmount(at: &str) -> Result<(), String> {
    let name = text(at)?;
    // SAFETY: the text ends with a zero byte and lives through the call.
    if unsafe { libc::umount2(name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(last(at))
    }
}

/// Close everything that is open below `at`, the last first, and then `at`.
pub fn unmount_whole(at: &str) -> Result<(), String> {
    let open = std::fs::read_to_string("/proc/self/mounts").map_err(|error| error.to_string())?;
    let below = format!("{at}/");
    for place in open
        .lines()
        .rev()
        .filter_map(|line| line.split(' ').nth(1))
        .filter(|place| place.starts_with(&below))
    {
        unmount(place)?;
    }
    unmount(at)
}

/// Make `to` the root of this program and of all that it starts.
pub fn go_over_to(to: &str) -> Result<(), String> {
    let (to, here, root) = (text(to)?, text(".")?, text("/")?);
    // SAFETY: the texts end with a zero byte and live through the calls.
    let done = unsafe {
        libc::chdir(to.as_ptr()) == 0
            && libc::mount(
                here.as_ptr(),
                root.as_ptr(),
                std::ptr::null(),
                libc::MS_MOVE,
                std::ptr::null(),
            ) == 0
            && libc::chroot(here.as_ptr()) == 0
            && libc::chdir(root.as_ptr()) == 0
    };
    if done {
        Ok(())
    } else {
        Err(last("the system on the disk does not open"))
    }
}

pub fn load_driver(file: &Path) -> io::Result<()> {
    let file = File::open(file)?;
    let none = c"";
    // SAFETY: the descriptor is open and the text lives through the call.
    let done = unsafe { libc::syscall(libc::SYS_finit_module, file.as_raw_fd(), none.as_ptr(), 0) };
    match done {
        0 => Ok(()),
        _ => match io::Error::last_os_error() {
            error if error.raw_os_error() == Some(libc::EEXIST) => Ok(()),
            error => Err(error),
        },
    }
}

/// Speak and listen where Linux has its screen now. A driver can bring the
/// screen after this program has started. Without one nothing changes.
pub fn use_the_screen() {
    let mut how = OpenOptions::new();
    how.read(true).write(true).custom_flags(libc::O_NOCTTY);
    if let Ok(screen) = how.open("/dev/console") {
        for own in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            // SAFETY: both descriptors are open, and nothing here owns the first three.
            unsafe { libc::dup2(screen.as_raw_fd(), own) };
        }
    }
}

/// Tells when something new appears in a folder.
pub struct Watch(OwnedFd);

impl Watch {
    pub fn new(folder: &str) -> Result<Self, String> {
        let folder = text(folder)?;
        // SAFETY: Linux gives a new descriptor or -1.
        let made = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if made < 0 {
            return Err(last("the devices cannot be watched"));
        }
        // SAFETY: Linux just gave us this descriptor.
        let watch = Self(unsafe { OwnedFd::from_raw_fd(made) });
        // SAFETY: the text ends with a zero byte and lives through the call.
        let added = unsafe {
            libc::inotify_add_watch(watch.0.as_raw_fd(), folder.as_ptr(), libc::IN_CREATE)
        };
        if added < 0 {
            return Err(last("the devices cannot be watched"));
        }
        Ok(watch)
    }

    /// Whether something appeared before the time ran out.
    pub fn wait(&self, longest: Duration) -> Result<bool, String> {
        let came = ready(&[self.0.as_raw_fd()], Some(longest))?[0];
        let mut news = [0u8; 4096];
        if came {
            // SAFETY: the buffer is ours and its length goes with it. What it
            // says does not matter: the caller looks at the folder again.
            unsafe { libc::read(self.0.as_raw_fd(), news.as_mut_ptr().cast(), news.len()) };
        }
        Ok(came)
    }
}

/// Wait until one of these has something to read, or until the time is over.
pub fn ready(from: &[RawFd], longest: Option<Duration>) -> Result<Vec<bool>, String> {
    let mut asked: Vec<libc::pollfd> = from
        .iter()
        .map(|&fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let time = longest.map_or(-1, |time| {
        i32::try_from(time.as_millis().max(1)).unwrap_or(i32::MAX)
    });
    // SAFETY: the list is ours and its length goes with it.
    let done = unsafe { libc::poll(asked.as_mut_ptr(), asked.len() as libc::nfds_t, time) };
    if done < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error.to_string());
        }
        return Ok(vec![false; from.len()]);
    }
    Ok(asked.iter().map(|one| one.revents != 0).collect())
}

/// Bytes over bytes: the file keeps its length and its place on the disk.
pub fn write_in_place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    if file.metadata()?.len() != bytes.len() as u64 {
        return Err(io::Error::other("the file has another length"));
    }
    file.write_all_at(bytes, 0)?;
    file.sync_all()
}

/// Everything is on the disk, and the next reader gets it from there.
pub fn settle(file: &File) -> io::Result<()> {
    let mut writer = file;
    writer.flush()?;
    file.sync_all()?;
    // SAFETY: plain numbers and an open descriptor.
    match unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) } {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// A computer without a clock of its own starts in 1970, and then every
/// signature of today looks wrong. It is never earlier than its own system.
pub fn not_before(made: i64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    if made > 0 && now < made as u64 {
        // SAFETY: all fields are plain numbers, so zero is a value.
        let mut time: libc::timespec = unsafe { std::mem::zeroed() };
        time.tv_sec = made as _;
        // SAFETY: `time` lives through the call.
        unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &time) };
    }
}

#[derive(Clone, Copy)]
pub enum Power {
    Restart,
    Off,
}

pub fn power(how: Power) -> ! {
    let how = match how {
        Power::Restart => libc::RB_AUTOBOOT,
        Power::Off => libc::RB_POWER_OFF,
    };
    loop {
        // SAFETY: plain calls without memory.
        unsafe {
            libc::sync();
            libc::reboot(how);
        }
        // A computer that cannot switch itself off stays here.
        std::thread::park_timeout(Duration::from_secs(1));
    }
}
