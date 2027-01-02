//! A stop can reach a host while it is still starting. The process listens
//! from its first moment and keeps the stop, so that a start under way ends in
//! order and nothing it began outlives it.
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;
#[cfg(unix)]
use tokio::signal::unix::{signal, Signal, SignalKind};
use tokio::sync::watch;

static ASKED: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::Sender::new(false));

/// What a start may still take after a stop, to close in order what it opened.
/// The process group is ended by force after 12 seconds at the earliest.
const SETUP_AFTER_STOP: Duration = Duration::from_secs(5);

/// Keeps a stop for every part of this process that looks for one later.
pub fn note_stop() {
    ASKED.send_replace(true);
}

pub fn stop_asked() -> bool {
    *ASKED.borrow()
}

pub async fn asked() {
    let _ = ASKED.subscribe().wait_for(|asked| *asked).await;
}

/// The result of a host's setup. `None` when a stop came and the setup did not
/// end soon after it; what it had opened is dropped then.
pub async fn setup_or_stop<T>(
    setup: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<Option<T>> {
    tokio::pin!(setup);
    tokio::select! {
        biased;
        done = &mut setup => return done.map(Some),
        () = asked() => {}
    }
    match tokio::time::timeout(SETUP_AFTER_STOP, setup).await {
        Ok(done) => done.map(Some),
        Err(_) => Ok(None),
    }
}

/// Every signal that asks a host to stop: Ctrl+C, a stop from the system or
/// the controller, and the close of the terminal window it runs in.
#[cfg(unix)]
pub struct StopSignals {
    interrupt: Signal,
    terminate: Signal,
    /// `None` when the caller asked to outlive the terminal, as `nohup` does.
    hangup: Option<Signal>,
}

#[cfg(unix)]
impl StopSignals {
    /// Registers at once, so a signal is kept until `recv`.
    pub fn listen() -> std::io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: match hangup_is_ignored() {
                true => None,
                false => Some(signal(SignalKind::hangup())?),
            },
        })
    }

    pub async fn recv(&mut self) -> SignalKind {
        let hangup = async {
            match self.hangup.as_mut() {
                Some(hangup) => hangup.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = self.interrupt.recv() => SignalKind::interrupt(),
            _ = self.terminate.recv() => SignalKind::terminate(),
            _ = hangup => {
                leave_terminal();
                SignalKind::hangup()
            }
        }
    }
}

#[cfg(unix)]
fn hangup_is_ignored() -> bool {
    // SAFETY: reads the present action into a zeroed value of its own type.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut now) == 0
            && now.sa_sigaction == libc::SIG_IGN
    }
}

/// The terminal is gone. A line printed to it fails, and a failed print would
/// end the stop halfway, so the standard streams leave it first.
#[cfg(unix)]
fn leave_terminal() {
    use std::os::fd::AsRawFd;
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null");
    let Ok(null) = null else { return };
    for stream in 0..=2 {
        // SAFETY: `stat` is written by `fstat` before it is read, and `null` is open.
        unsafe {
            let mut stat: libc::stat = std::mem::zeroed();
            let kept = libc::fstat(stream, &mut stat) == 0
                && (stat.st_mode & libc::S_IFMT) != libc::S_IFCHR;
            if !kept {
                libc::dup2(null.as_raw_fd(), stream);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};

    #[tokio::test(start_paused = true)]
    async fn a_setup_ends_by_itself_after_a_stop_or_is_dropped() {
        use elastos_common::test_process::TestCommand as _;
        let Some(case) = std::env::var_os("ELASTOS_STOP_REQUEST_CASE") else {
            for case in ["before", "during", "never"] {
                let name = "stop_request::tests::a_setup_ends_by_itself_after_a_stop_or_is_dropped";
                let status = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", name])
                    .env("ELASTOS_STOP_REQUEST_CASE", case)
                    .stdout(Stdio::null())
                    .test_status()
                    .unwrap();
                assert!(status.success(), "{case}");
            }
            return;
        };
        assert!(!stop_asked());
        let setup = |secs| async move {
            tokio::time::sleep(Duration::from_secs(secs)).await;
            Ok(secs)
        };
        assert_eq!(setup_or_stop(setup(60)).await.unwrap(), Some(60));
        if case == "before" {
            note_stop();
        } else {
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                note_stop();
            });
        }
        let long = if case == "never" { 600 } else { 4 };
        let done = setup_or_stop(setup(long)).await.unwrap();
        assert_eq!(done, (case != "never").then_some(4));
        assert!(stop_asked());
        asked().await;
    }

    /// The window closes: the host gets SIGHUP and its terminal is gone. It
    /// still stops in order, also when it prints. `nohup` keeps it running.
    #[tokio::test]
    async fn a_closed_terminal_window_is_a_stop_unless_the_caller_ignores_it() {
        const CASE: &str = "ELASTOS_STOP_HANGUP_CASE";
        if std::env::var_os(CASE).is_some() {
            let mut stop = StopSignals::listen().unwrap();
            println!("host-is-up");
            // Ends when the window closes, which also sends the signal.
            let _ = std::io::Read::read(&mut std::io::stdin(), &mut [0]);
            let got = tokio::time::timeout(Duration::from_secs(2), stop.recv()).await;
            let code = match got {
                Ok(kind) if kind == SignalKind::hangup() => {
                    println!("a line after the window closed");
                    eprintln!("and one more");
                    7
                }
                Ok(_) => 8,
                Err(_) => 9,
            };
            std::process::exit(code);
        }
        for (ignored, expected) in [(false, 7), (true, 9)] {
            let (mut master, mut slave) = (0, 0);
            let null = std::ptr::null_mut();
            // SAFETY: opens a pair of descriptors that this test owns.
            let opened =
                unsafe { libc::openpty(&mut master, &mut slave, null, null as _, null as _) };
            assert_eq!(opened, 0);
            let stream = || {
                use std::os::fd::FromRawFd;
                // SAFETY: a fresh duplicate, owned by the returned value.
                unsafe { Stdio::from_raw_fd(libc::dup(slave)) }
            };
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "stop_request::tests::a_closed_terminal_window_is_a_stop_unless_the_caller_ignores_it",
                    "--nocapture",
                ])
                .env(CASE, "1")
                .stdin(stream())
                .stdout(stream())
                .stderr(stream());
            // SAFETY: only async-signal-safe calls between fork and exec.
            unsafe {
                command.pre_exec(move || {
                    let action = if ignored {
                        libc::SIG_IGN
                    } else {
                        libc::SIG_DFL
                    };
                    libc::signal(libc::SIGHUP, action);
                    // The program of its own terminal window.
                    if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::close(master);
                    Ok(())
                })
            };
            let mut child = command.spawn().unwrap();
            drop(command);
            // SAFETY: this test owns both descriptors and gives them up here.
            let mut window = unsafe {
                libc::close(slave);
                <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(master)
            };
            let mut shown = Vec::new();
            while !String::from_utf8_lossy(&shown).contains("host-is-up") {
                let mut some = [0; 256];
                let read = std::io::Read::read(&mut window, &mut some).unwrap();
                assert!(read > 0, "{}", String::from_utf8_lossy(&shown));
                shown.extend_from_slice(&some[..read]);
            }
            drop(window);
            let status = elastos_common::test_process::finish(&mut child, None)
                .unwrap()
                .status;
            assert_eq!(
                status.code(),
                Some(expected),
                "{ignored} {:?}",
                status.signal()
            );
        }
    }
}
