//! The photo reader: the only process of a Home that unpacks photos.
//!
//! A photo is a file from somebody else, and Home holds the keys. So Home gives
//! the bytes of one photo to this process and gets a small picture back. The
//! reader is the running `elastos` program again. It gets no key, no name of a
//! file or of a person, and no environment. Before it takes the first byte it
//! shuts itself in ([`confine`]): from then on it opens no file, reaches nobody
//! and starts no program. Home makes no pictures without that.
//!
//! A photo that ends this process or takes too long is one that Home cannot
//! show. Home goes on with the next one in a new reader.

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{FromRawFd as _, OwnedFd};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{ensure, Context as _};
use elastos_photo::{Fit, Kind, Unshown};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

#[cfg(target_os = "macos")]
mod apple;

/// The hidden first argument of the reader. It is no command: `main` looks for
/// it before it reads the command line or starts a thread.
pub const READER: &str = "__photo-reader";
/// A reader starts in well under a second; a busy computer may take longer.
const READY: Duration = Duration::from_secs(30);
/// The largest photos take about a second.
const ONE_PHOTO: Duration = Duration::from_secs(30);
/// The largest photo that Home unpacks.
pub(crate) const LARGEST: usize = 64 * 1024 * 1024;
/// More than any answer holds.
const LONGEST_ANSWER: usize = LARGEST + 1024 * 1024;

/// For a tile on a sharp screen.
const SMALL: Fit = Fit {
    short: 288,
    long: 1024,
};
const SMALL_QUALITY: u8 = 78;
/// For a whole window, where the browser cannot draw the photo itself.
const LARGE: Fit = Fit {
    short: 2560,
    long: 2560,
};
const LARGE_QUALITY: u8 = 86;

/// What Home wants to have of a photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Want {
    Small,
    Large,
    /// The same file, turned to the right by this many quarters.
    Turned(u8),
}

/// How a photo came out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Shown {
    /// Nobody looked at it yet.
    #[default]
    Waiting,
    Whole,
    /// The file ends early or a part of it is broken. The rest is there.
    Part,
    Damaged,
    /// No reader on this computer knows this kind of file.
    OtherKind,
    TooLarge,
}

/// What the file says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct About {
    pub(crate) shown: Shown,
    pub(crate) media_type: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) taken: Option<i64>,
    pub(crate) can_turn: bool,
}

// -- Home's side ------------------------------------------------------------

/// A running reader. It ends when this is dropped.
pub(crate) struct Reader {
    /// Ends with this; nobody waits for it.
    _child: tokio::process::Child,
    /// The only thing that the reader has. It ends when this closes.
    line: UnixStream,
    /// Whether it can unpack the photos of an iPhone.
    pub(crate) draws_heic: bool,
}

impl Reader {
    /// Returns when the reader has shut itself in.
    pub(crate) async fn start() -> anyhow::Result<Self> {
        let program = crate::api::browser_front::this_program()?;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let mut command = tokio::process::Command::new(program);
        command.env_clear().current_dir("/");
        #[cfg(not(test))]
        command.arg(READER);
        #[cfg(test)]
        tests::ask_the_test_program(&mut command);
        command
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let child = command.spawn()?;
        // The reader's end lives in the command; without this drop no end of
        // the reader would ever show here.
        drop(command);
        let mut reader = Self {
            _child: child,
            line: UnixStream::from_std(ours)?,
            draws_heic: false,
        };
        let ready = tokio::time::timeout(READY, reader.answer());
        let (_, ready) = ready
            .await
            .context("the photo reader did not get ready")??;
        ensure!(
            matches!(ready[..], [0 | 1]),
            "the photo reader gave a wrong answer"
        );
        reader.draws_heic = ready == [1];
        Ok(reader)
    }

    /// One photo. After an error this reader is of no more use.
    pub(crate) async fn read(
        &mut self,
        want: Want,
        photo: &[u8],
    ) -> anyhow::Result<(About, Vec<u8>)> {
        ensure!(photo.len() <= LARGEST, "the photo is too large");
        let (name, quarters) = match want {
            Want::Small => (b's', 0),
            Want::Large => (b'l', 0),
            Want::Turned(quarters) => (b't', quarters % 4),
        };
        let mut head = vec![name, quarters];
        head.extend((photo.len() as u32).to_be_bytes());
        let one = async {
            self.line.write_all(&head).await?;
            self.line.write_all(photo).await?;
            self.answer().await
        };
        let answer = tokio::time::timeout(ONE_PHOTO, one).await;
        let (about, body) = answer.context("the photo takes too long")??;
        Ok((serde_json::from_slice(&about)?, body))
    }

    #[cfg(test)]
    pub(crate) async fn end_for_test(&mut self) {
        self._child.kill().await.unwrap();
    }

    async fn answer(&mut self) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
        let mut parts = [Vec::new(), Vec::new()];
        for part in &mut parts {
            let length = self.line.read_u32().await? as usize;
            ensure!(
                length <= LONGEST_ANSWER,
                "the photo reader's answer is too long"
            );
            part.resize(length, 0);
            self.line.read_exact(part).await?;
        }
        let [about, body] = parts;
        Ok((about, body))
    }
}

// -- the reader -------------------------------------------------------------

/// Runs the reader when this process was started as one. `main` calls this
/// before it starts a thread, so [`confine`] holds for all of them.
pub fn run_if_reader() -> anyhow::Result<bool> {
    if std::env::args_os().nth(1).as_deref() != Some(READER.as_ref()) {
        return Ok(false);
    }
    be_the_reader()?;
    Ok(true)
}

fn be_the_reader() -> anyhow::Result<()> {
    crate::api::browser_front::close_all_but(&[])?;
    // SAFETY: Home gives its end of the line as standard input, to nobody else.
    let line = unsafe { File::from_raw_fd(0) };
    // Ctrl+C reaches every process of the terminal. Home says when to finish.
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    // SAFETY: nice only makes this process give way to all others.
    unsafe { libc::nice(10) };
    // The computer's own reader has to be there before the doors close.
    #[cfg(target_os = "macos")]
    let _ = apple::can_read();
    confine()?;
    ensure!(
        File::open("/").is_err() && std::net::UdpSocket::bind(("127.0.0.1", 0)).is_err(),
        "the photo reader could still open files or reach others"
    );
    #[cfg(target_os = "macos")]
    let draws_heic = apple::can_read();
    #[cfg(not(target_os = "macos"))]
    let draws_heic = false;
    give(&line, &[], &[u8::from(draws_heic)])?;

    let mut head = [0u8; 6];
    while (&line).read_exact(&mut head).is_ok() {
        let length = u32::from_be_bytes([head[2], head[3], head[4], head[5]]) as usize;
        ensure!(length <= LARGEST, "a photo that is too large");
        let mut photo = Vec::with_capacity(length);
        (&line).take(length as u64).read_to_end(&mut photo)?;
        ensure!(photo.len() == length, "a photo that ends early");
        let (about, body) = match head[0] {
            b's' => draw(&photo, SMALL, SMALL_QUALITY, draws_heic),
            b'l' => draw(&photo, LARGE, LARGE_QUALITY, draws_heic),
            b't' => {
                let new = elastos_photo::turned(&photo, head[1]).unwrap_or_default();
                (about(&photo), new)
            }
            _ => anyhow::bail!("an unknown wish"),
        };
        give(&line, &serde_json::to_vec(&about)?, &body)?;
    }
    Ok(())
}

fn give(mut to: &File, about: &[u8], body: &[u8]) -> io::Result<()> {
    for part in [about, body] {
        to.write_all(&(part.len() as u32).to_be_bytes())?;
        to.write_all(part)?;
    }
    Ok(())
}

fn why(unshown: Unshown) -> Shown {
    match unshown {
        Unshown::Damaged => Shown::Damaged,
        Unshown::OtherKind => Shown::OtherKind,
        Unshown::TooLarge => Shown::TooLarge,
    }
}

fn about(photo: &[u8]) -> About {
    let kind = Kind::of(photo).map(Kind::media_type).unwrap_or_default();
    match elastos_photo::look(photo) {
        Ok(facts) => About {
            shown: Shown::Whole,
            media_type: kind.into(),
            width: facts.width,
            height: facts.height,
            taken: facts.taken,
            can_turn: facts.can_turn,
        },
        Err(unshown) => About {
            shown: why(unshown),
            media_type: kind.into(),
            ..About::default()
        },
    }
}

fn draw(photo: &[u8], fit: Fit, quality: u8, draws_heic: bool) -> (About, Vec<u8>) {
    let mut about = about(photo);
    if about.shown != Shown::Whole {
        return (about, Vec::new());
    }
    let drawn = match draws_heic && about.media_type == Kind::Heic.media_type() {
        true => system_picture(photo, fit.size(about.width as usize, about.height as usize)),
        false => elastos_photo::picture(photo, fit),
    };
    match drawn {
        Ok(picture) => {
            if !picture.whole {
                about.shown = Shown::Part;
            }
            (about, picture.to_jpeg(quality))
        }
        Err(unshown) => {
            about.shown = why(unshown);
            (about, Vec::new())
        }
    }
}

#[cfg(target_os = "macos")]
fn system_picture(photo: &[u8], size: (usize, usize)) -> Result<elastos_photo::Picture, Unshown> {
    apple::picture(photo, size.0.max(size.1)).ok_or(Unshown::Damaged)
}

#[cfg(not(target_os = "macos"))]
fn system_picture(_photo: &[u8], _size: (usize, usize)) -> Result<elastos_photo::Picture, Unshown> {
    Err(Unshown::OtherKind)
}

// -- shutting the reader in -------------------------------------------------

/// Seatbelt: nothing, but for macOS's own unpacker of film pictures. It is a
/// process of macOS that is shut in itself; the photos of an iPhone need it.
#[cfg(target_os = "macos")]
fn confine() -> anyhow::Result<()> {
    unsafe extern "C" {
        fn sandbox_init(
            profile: *const libc::c_char,
            flags: u64,
            error: *mut *mut libc::c_char,
        ) -> libc::c_int;
    }
    let profile = c"(version 1)\n(deny default)\n\
        (allow mach-lookup (global-name \"com.apple.coremedia.videodecoder\"))\n";
    let mut error = std::ptr::null_mut();
    // SAFETY: both pointers outlive the call. The process ends on an error, so
    // its text is not given back.
    let failed = unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) } != 0;
    ensure!(!failed, "macOS refused the photo reader's limits");
    Ok(())
}

/// seccomp: reading, writing and its own memory. Linux refuses all other calls,
/// also those that only a later Linux has. A photo that would need more memory
/// than any photo does ends the reader.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn confine() -> anyhow::Result<()> {
    const MEMORY: libc::rlim_t = 3 << 30;
    let memory = libc::rlimit {
        rlim_cur: MEMORY,
        rlim_max: MEMORY,
    };
    let mut program = reader_filter();
    let filter = libc::sock_fprog {
        len: program.len().try_into()?,
        filter: program.as_mut_ptr(),
    };
    // SAFETY: both structures outlive the calls, and this is the only thread.
    let installed = unsafe {
        let none: libc::c_ulong = 0;
        let one: libc::c_ulong = 1;
        let filters = libc::c_ulong::from(libc::SECCOMP_MODE_FILTER);
        libc::setrlimit(libc::RLIMIT_AS, &memory) == 0
            && libc::prctl(libc::PR_SET_NO_NEW_PRIVS, one, none, none, none) == 0
            && libc::prctl(libc::PR_SET_SECCOMP, filters, &filter) == 0
    };
    ensure!(
        installed,
        "Linux refused the photo reader's limits: {}",
        io::Error::last_os_error()
    );
    Ok(())
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
fn confine() -> anyhow::Result<()> {
    anyhow::bail!("this computer cannot shut the photo reader in")
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn reader_filter() -> Vec<libc::sock_filter> {
    const ALLOWED: &[libc::c_long] = &[
        libc::SYS_brk,
        libc::SYS_clock_gettime,
        libc::SYS_close,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_futex,
        libc::SYS_getrandom,
        libc::SYS_madvise,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_mremap,
        libc::SYS_munmap,
        libc::SYS_read,
        libc::SYS_restart_syscall,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sched_getaffinity,
        libc::SYS_sched_yield,
        libc::SYS_sigaltstack,
        libc::SYS_write,
        libc::SYS_writev,
    ];
    /// `AUDIT_ARCH_*`: the machine, 64 bits, low byte first.
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = libc::EM_X86_64 as u32 | 0xC000_0000;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = libc::EM_AARCH64 as u32 | 0xC000_0000;
    // Where the kernel puts them in `seccomp_data`.
    const CALL: u32 = 0;
    const MACHINE: u32 = 4;
    let step = |code: u32, value: u32, yes: u8, no: u8| libc::sock_filter {
        code: code as u16,
        jt: yes,
        jf: no,
        k: value,
    };
    let load = |place| step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, place, 0, 0);
    let is = |value, yes, no| step(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, value, yes, no);
    let answer = |what| step(libc::BPF_RET | libc::BPF_K, what, 0, 0);
    let mut program = vec![
        load(MACHINE),
        is(ARCH, 1, 0),
        answer(libc::SECCOMP_RET_KILL_PROCESS),
        load(CALL),
    ];
    for call in ALLOWED {
        program.extend([is(*call as u32, 0, 1), answer(libc::SECCOMP_RET_ALLOW)]);
    }
    program.push(answer(libc::SECCOMP_RET_ERRNO | libc::EPERM as u32));
    program
}

/// The library's tests run in the test program, which has no `main` of
/// `elastos`. It becomes the reader in this module's own test instead.
#[cfg(test)]
mod tests {
    use super::*;

    const AS_READER: &str = "ELASTOS_TEST_PHOTO_READER";
    const TEST: &str = "photo_reader::tests::the_test_program_as_reader";
    const PHOTO: &[u8] = include_bytes!("../../elastos-photo/tests/files/one-go.jpg");
    const IPHONE: &[u8] = include_bytes!("../../elastos-photo/tests/files/iphone.heic");

    pub(super) fn ask_the_test_program(command: &mut tokio::process::Command) {
        command
            .args(["--exact", TEST, "--nocapture"])
            .env(AS_READER, "1");
    }

    #[test]
    fn the_test_program_as_reader() {
        if std::env::var_os(AS_READER).is_some() {
            be_the_reader().unwrap();
        }
    }

    #[tokio::test]
    async fn a_reader_that_is_shut_in_makes_a_small_picture() {
        let mut reader = Reader::start().await.unwrap();
        let (about, small) = reader.read(Want::Small, PHOTO).await.unwrap();
        assert_eq!(
            (about.shown, about.width, about.height),
            (Shown::Whole, 64, 48)
        );
        assert_eq!(about.media_type, "image/jpeg");
        let facts = elastos_photo::look(&small).unwrap();
        assert_eq!((facts.width, facts.height), (64, 48));

        // What is no photo is said to be none, and the next one still works.
        for (bytes, shown) in [
            (&b"<svg/>"[..], Shown::OtherKind),
            (&PHOTO[..40], Shown::Damaged),
            (&[], Shown::OtherKind),
        ] {
            let (about, small) = reader.read(Want::Small, bytes).await.unwrap();
            assert_eq!((about.shown, small.len()), (shown, 0));
        }
        let cut = &PHOTO[..PHOTO.len() * 3 / 4];
        let (about, small) = reader.read(Want::Small, cut).await.unwrap();
        assert_eq!(about.shown, Shown::Part);
        assert!(!small.is_empty());

        let (_, once) = reader.read(Want::Turned(1), PHOTO).await.unwrap();
        let (about, _) = reader.read(Want::Small, &once).await.unwrap();
        assert_eq!((about.width, about.height), (48, 64));
    }

    /// A Mac draws the photos of an iPhone; Linux says that it does not.
    #[tokio::test]
    async fn an_iphone_photo_is_drawn_where_the_computer_can() {
        let mut reader = Reader::start().await.unwrap();
        assert_eq!(reader.draws_heic, cfg!(target_os = "macos"));
        let (about, small) = reader.read(Want::Small, IPHONE).await.unwrap();
        assert_eq!((about.width, about.height), (48, 64));
        assert_eq!(about.media_type, "image/heic");
        assert!(about.can_turn && about.taken.is_some());
        if !reader.draws_heic {
            assert_eq!((about.shown, small.len()), (Shown::OtherKind, 0));
            return;
        }
        assert_eq!(about.shown, Shown::Whole);
        // It is the same photo as the JPEG, turned as the camera was held.
        let fit = Fit {
            short: 100,
            long: 100,
        };
        let small = elastos_photo::picture(&small, fit).unwrap();
        let (_, turned) = reader.read(Want::Turned(1), PHOTO).await.unwrap();
        let photo = elastos_photo::picture(&turned, fit).unwrap();
        assert_eq!((small.width, small.height), (48, 64));
        let apart: u64 = small
            .rgb
            .iter()
            .zip(&photo.rgb)
            .map(|(one, other)| u64::from(one.abs_diff(*other)))
            .sum();
        assert!(apart < small.rgb.len() as u64 * 8, "{apart}");
    }

    /// A photo that ends the reader costs that photo and no other.
    #[tokio::test]
    async fn a_reader_that_ends_says_so() {
        let mut reader = Reader::start().await.unwrap();
        reader.end_for_test().await;
        assert!(reader.read(Want::Small, PHOTO).await.is_err());
        let mut next = Reader::start().await.unwrap();
        assert!(next.read(Want::Small, PHOTO).await.is_ok());
    }
}
