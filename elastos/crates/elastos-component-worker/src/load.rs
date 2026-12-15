//! Single-use custody of admitted bytes. This worker does not start a guest.

use std::io::{self, Read, StdinLock, Write};
use std::time::{Duration, Instant};

use elastos_common::worker_load::{self, Load, Loaded, WireError};
use sha2::{Digest, Sha256};

const FRAME_TIME: Duration = Duration::from_secs(5);

pub fn set_stdin_nonblocking() -> io::Result<()> {
    // The launcher gives the worker its own stdin pipe read end. There are no
    // mutable file status flags to preserve on that end.
    // musl adds O_LARGEFILE to F_SETFL. The worker filter accepts exactly
    // O_NONBLOCK, so pass the flags directly to the Linux kernel.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_fcntl,
            libc::STDIN_FILENO as libc::c_long,
            libc::F_SETFL as libc::c_long,
            libc::O_NONBLOCK as libc::c_long,
        )
    };
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFL, libc::O_NONBLOCK) };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn serve(input: StdinLock<'_>, mut output: impl Write) -> io::Result<()> {
    let mut input = PipeReader {
        input,
        deadline: Some(Instant::now() + FRAME_TIME),
    };
    let Some(first) = read_load(&mut input)? else {
        // Preserve the clean launcher shutdown before a Load starts.
        return Ok(());
    };
    let mut custody = Custody::begin(first)?;
    while !custody.complete() {
        input.deadline = Some(Instant::now() + FRAME_TIME);
        let next = read_load(&mut input)?.ok_or(io::ErrorKind::UnexpectedEof)?;
        custody.accept(next)?;
    }

    let actual: [u8; 32] = Sha256::digest(&custody.bytes).into();
    if custody.loaded.digest != actual {
        return Err(io::ErrorKind::InvalidData.into());
    }
    custody.loaded.write(&mut output).map_err(wire_error)?;
    output.flush()?;

    // Loaded is the final reply. Keep the exact bytes until EOF or refusal.
    input.deadline = None;
    let end = input.read(&mut [0]);
    drop(custody);
    match end? {
        0 => Ok(()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn read_load(input: &mut impl Read) -> io::Result<Option<Load>> {
    worker_load::read_frame(input)
        .and_then(|body| body.as_deref().map(Load::decode).transpose())
        .map_err(wire_error)
}

fn wire_error(error: WireError) -> io::Error {
    match error {
        WireError::Io(error) => error,
        _ => io::ErrorKind::InvalidData.into(),
    }
}

struct Custody {
    loaded: Loaded,
    bytes: Vec<u8>,
    next_index: u64,
}

impl Custody {
    fn begin(first: Load) -> io::Result<Self> {
        let Some(admitted) = first.admitted.as_ref() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if first.index != 0 || first.seq != 1 || first.chunk.len() as u64 > first.total {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::with_capacity(first.total as usize);
        bytes.extend(first.chunk);
        Ok(Self {
            loaded: Loaded {
                activation: first.activation,
                generation: first.generation,
                total: first.total,
                digest: admitted.digest,
            },
            bytes,
            next_index: 1,
        })
    }

    fn accept(&mut self, load: Load) -> io::Result<()> {
        if load.activation != self.loaded.activation
            || load.generation != self.loaded.generation
            || load.total != self.loaded.total
            || load.index != self.next_index
            || load.seq != self.next_index + 1
            || (self.bytes.len() + load.chunk.len()) as u64 > self.loaded.total
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.bytes.extend(load.chunk);
        self.next_index += 1;
        Ok(())
    }

    fn complete(&self) -> bool {
        self.bytes.len() as u64 == self.loaded.total
    }
}

struct PipeReader<'a> {
    input: StdinLock<'a>,
    deadline: Option<Instant>,
}

impl Read for PipeReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            self.check_deadline()?;
            match self.input.read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.wait_readable()?;
                }
                result => {
                    self.check_deadline()?;
                    return result;
                }
            }
        }
    }
}

impl PipeReader<'_> {
    fn check_deadline(&self) -> io::Result<()> {
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn wait_readable(&self) -> io::Result<()> {
        let mut pipe = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout = match self.deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                // Round up to a millisecond. read() rechecks the exact deadline.
                left.as_nanos().div_ceil(1_000_000) as libc::c_int
            }
            None => -1,
        };
        // Poll reports hangup too. The next read decides between bytes and EOF.
        if unsafe { libc::poll(&mut pipe, 1, timeout) } == -1 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        Ok(())
    }
}
