//! One deadline for a short test command, including its pipes.

use crate::test_fixtures::output_within;
use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const LIMIT: Duration = Duration::from_secs(60);

pub trait TestCommand {
    /// Capture both streams with closed input.
    fn test_output(&mut self) -> io::Result<Output>;
    /// Keep the command's own stream settings, as Command::status does.
    fn test_status(&mut self) -> io::Result<ExitStatus>;
}

impl TestCommand for Command {
    fn test_output(&mut self) -> io::Result<Output> {
        run(self, LIMIT)
    }

    fn test_status(&mut self) -> io::Result<ExitStatus> {
        let mut child = self.spawn()?;
        finish(&mut child, None)
            .map(|output| output.status)
            .map_err(|error| named(self, LIMIT, error))
    }
}

fn timed_out(who: impl std::fmt::Display, limit: Duration) -> io::Error {
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("test");
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("{name} timed out waiting for {who} after {limit:?}"),
    )
}

fn run(command: &mut Command, limit: Duration) -> io::Result<Output> {
    output_within(command, limit).map_err(|error| named(command, limit, error))
}

fn named(command: &Command, limit: Duration, error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::TimedOut {
        timed_out(command.get_program().to_string_lossy(), limit)
    } else {
        error
    }
}

/// Finish an already started child. Send all input and close the pipe while
/// reading both streams. A descendant can keep any of the three pipes open.
pub fn finish(child: &mut Child, input: Option<Vec<u8>>) -> io::Result<Output> {
    finish_within(child, input, LIMIT)
}

/// Use the remaining time of a test that already has a shorter deadline.
pub fn finish_within(
    child: &mut Child,
    input: Option<Vec<u8>>,
    limit: Duration,
) -> io::Result<Output> {
    let limit = limit.min(LIMIT);
    let end = Instant::now() + limit;
    let pid = child.id();
    finish_until(child, input, end, || {
        timed_out(format_args!("child {pid}"), limit)
    })
}

pub(crate) fn finish_until(
    child: &mut Child,
    input: Option<Vec<u8>>,
    end: Instant,
    timeout: impl Fn() -> io::Error + Copy,
) -> io::Result<Output> {
    let stdout = child.stdout.take().map(read);
    let stderr = child.stderr.take().map(read);
    let stdin = child.stdin.take();
    let written = input.map(|bytes| {
        background(move || {
            stdin
                .ok_or_else(|| io::Error::other("missing child input"))?
                .write_all(&bytes)
        })
    });
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            child.kill()?;
            child.wait()?;
            return Err(timeout());
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    };
    receive(written, end, timeout)?;
    Ok(Output {
        status,
        stdout: receive(stdout, end, timeout)?,
        stderr: receive(stderr, end, timeout)?,
    })
}

fn background<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> mpsc::Receiver<io::Result<T>> {
    let (send, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(work());
    });
    result
}

fn read(mut pipe: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    background(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

fn receive<T: Default>(
    result: Option<mpsc::Receiver<io::Result<T>>>,
    end: Instant,
    timeout: impl Fn() -> io::Error,
) -> io::Result<T> {
    let Some(result) = result else {
        return Ok(T::default());
    };
    result
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => timeout(),
            mpsc::RecvTimeoutError::Disconnected => io::Error::other("child pipe task stopped"),
        })?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::process_identity::process_is_absent;
    use std::process::Stdio;

    #[test]
    fn timeout_names_the_test_and_reaps_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let mut command = Command::new("sh");
        command
            .args(["-c", "echo $$ > \"$1\" && exec sleep 30", "sh"])
            .arg(&pid);
        let start = Instant::now();
        let error = run(&mut command, Duration::from_secs(1)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(20));
        let message = error.to_string();
        assert!(message.contains("timeout_names_the_test_and_reaps_the_program"));
        assert!(message.contains("waiting for sh"));
        let pid = std::fs::read_to_string(pid).unwrap();
        assert!(process_is_absent(pid.trim().parse().unwrap()));
    }

    #[test]
    fn status_preserves_redirected_input_and_output() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in");
        let output = dir.path().join("out");
        std::fs::write(&input, b"sent").unwrap();
        let status = Command::new("cat")
            .stdin(std::fs::File::open(input).unwrap())
            .stdout(std::fs::File::create(&output).unwrap())
            .test_status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read(output).unwrap(), b"sent");
    }

    #[test]
    fn a_descendant_cannot_hold_the_output_pipes_open_past_the_deadline() {
        let mut child = Command::new("sh")
            .args(["-c", "sleep 3 & exit 0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        let error = finish_within(&mut child, None, Duration::from_millis(300)).unwrap_err();
        assert!(child.try_wait().unwrap().unwrap().success());
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn blocked_input_cannot_hold_the_test_open() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        let input = vec![0; 2_000_000];
        let error = finish_within(&mut child, Some(input), Duration::from_millis(300)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(20));
        assert!(error.to_string().contains(&child.id().to_string()));
        assert!(process_is_absent(child.id()));
    }

    #[test]
    fn input_and_both_outputs_can_exceed_pipe_capacity() {
        let mut child = Command::new("sh")
            .args(["-c", "head -c 300000 /dev/zero >&2; cat; exit 3"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = vec![42; 300_000];
        let output =
            finish_within(&mut child, Some(input.clone()), Duration::from_secs(5)).unwrap();
        assert_eq!(output.stdout, input);
        assert_eq!(output.stderr, vec![0; 300_000]);
        assert_eq!(output.status.code(), Some(3));
    }
}
