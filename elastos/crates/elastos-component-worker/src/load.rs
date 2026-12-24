//! Single-use custody of admitted bytes. Only a matching Run can consume them.

#[path = "resident.rs"]
mod resident;

use std::io::{self, Read, StdinLock, Write};
use std::time::{Duration, Instant};

use elastos_common::worker_load::{
    self,
    app::{next_frame, Assembly},
    Event, Load, Loaded, Order, Outcome, WireError,
};
use sha2::{Digest, Sha256};

const FRAME_TIME: Duration = Duration::from_secs(5);

pub fn set_stdin_nonblocking() -> io::Result<()> {
    // The launcher gives the worker its own stdin pipe read end. There are no
    // mutable file status flags to preserve on that end.
    if set_stdin_nonblocking_fd() == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn set_stdin_nonblocking_fd() -> i64 {
    // Musl's fcntl ORs O_LARGEFILE into an F_SETFL argument. The worker
    // filter admits only descriptor 0, F_SETFL, and O_NONBLOCK. This is
    // that call, with no extra flag bit.
    unsafe {
        libc::syscall(
            libc::SYS_fcntl,
            libc::STDIN_FILENO as libc::c_long,
            libc::F_SETFL as libc::c_long,
            libc::O_NONBLOCK as libc::c_long,
        ) as i64
    }
}

#[cfg(not(target_os = "linux"))]
fn set_stdin_nonblocking_fd() -> i64 {
    unsafe {
        i64::from(libc::fcntl(
            libc::STDIN_FILENO,
            libc::F_SETFL,
            libc::O_NONBLOCK,
        ))
    }
}

pub fn serve(input: StdinLock<'_>, mut output: impl Write + Send + 'static) -> io::Result<()> {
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

    input.deadline = Some(Instant::now() + FRAME_TIME);
    let mut first = [0];
    if input.read(&mut first)? == 0 {
        return Ok(()); // LoadOnly
    }
    if first[0] != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let body = worker_load::read_frame(&mut first.as_slice().chain(&mut input))
        .map_err(wire_error)?
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    let order = custody.loaded.order(&body, custody.next_index);
    let (bus, app) = match order.map_err(wire_error)? {
        Order::Compile { bus } => return compile(custody, bus == 2, output),
        Order::Run { bus, app } => (bus, app),
    };
    let start = match app {
        Some(app) => Some((app, read_start(&mut input)?)),
        None => None,
    };
    // The control reader takes stdin next.
    drop(input);
    resident::run(custody, bus, start, output)
}

/// Compiles the one app this process holds, hands the program to Home and
/// ends. The app itself never runs here.
fn compile(mut custody: Custody, v2: bool, mut output: impl Write) -> io::Result<()> {
    match elastos_compute::providers::compile_app(std::mem::take(&mut custody.bytes), v2)? {
        Some(program) => {
            let mut sent = 0;
            while sent < program.len() {
                output.write_all(&next_frame(&program, &mut sent))?;
            }
        }
        None => custody
            .loaded
            .write_event(&mut output, 2, Event::Ended(Outcome::Trapped))
            .map_err(wire_error)?,
    }
    output.flush()
}

/// Home's first app message follows Run at once. It says who the app runs for.
fn read_start(input: &mut PipeReader<'_>) -> io::Result<Vec<u8>> {
    let mut message = Assembly::default();
    loop {
        input.deadline = Some(Instant::now() + FRAME_TIME);
        let body = worker_load::read_frame(input)
            .map_err(wire_error)?
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        if let Some(message) = message.push(&body).map_err(wire_error)? {
            return Ok(message);
        }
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
        input_waits(timeout).map(drop)
    }
}

/// Whether stdin has bytes, its end or an error to read, within `timeout`
/// milliseconds. The next read decides which. After a signal, look again.
fn input_waits(timeout: libc::c_int) -> io::Result<bool> {
    let mut pipe = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    match unsafe { libc::poll(&mut pipe, 1, timeout) } {
        0 => Ok(false),
        -1 => match io::Error::last_os_error() {
            error if error.kind() == io::ErrorKind::Interrupted => Ok(true),
            error => Err(error),
        },
        _ => Ok(true),
    }
}
