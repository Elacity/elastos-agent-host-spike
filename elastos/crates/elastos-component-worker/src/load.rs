//! Single-use custody of admitted bytes. Only a matching Run can consume them.

#[path = "resident.rs"]
mod resident;

use std::cell::RefCell;
use std::io::{self, Read, StdinLock, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

use elastos_abilities::program::Program;
use elastos_common::worker_load::{
    self,
    app::{next_frame, pack, unpack, Assembly, FromAnswerer, ToAnswerer},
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

pub fn serve(input: StdinLock<'static>, mut output: impl Write + Send + 'static) -> io::Result<()> {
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
        Order::Answer { part } => return answer(custody, part, input, output),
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
    super::large_blocks::keep_for_compiling();
    rayon::share();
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

/// Home's end of the pipe, for a program that answers questions.
struct Asker<W> {
    input: PipeReader<'static>,
    output: W,
}

impl<W: Write> Asker<W> {
    /// Home's next message, or `None` when it closed the pipe. Home may say
    /// nothing for as long as it likes.
    fn next(&mut self) -> io::Result<Option<(ToAnswerer, Vec<u8>)>> {
        self.input.deadline = None;
        let mut first = [0];
        if self.input.read(&mut first)? == 0 {
            return Ok(None);
        }
        let message = read_message(&mut first.as_slice(), &mut self.input)?;
        unpack(message).map(Some).map_err(wire_error)
    }

    fn say(&mut self, head: FromAnswerer, bytes: &[u8]) -> io::Result<()> {
        let message = pack(&head, bytes).map_err(wire_error)?;
        let mut sent = 0;
        while sent < message.len() {
            self.output.write_all(&next_frame(&message, &mut sent))?;
        }
        self.output.flush()
    }

    /// What Home gives a part that wants something for question `number`.
    fn wants(&mut self, number: u64, wish: &[u8]) -> io::Result<Vec<u8>> {
        self.say(FromAnswerer::Wants { number }, wish)?;
        match self.next()? {
            Some((ToAnswerer::Given { number: given }, bytes)) if given == number => Ok(bytes),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

/// Compiles the one program this process holds and answers Home's questions
/// with it, one after the other, until Home closes the pipe. Each question gets
/// a fresh store, and none has a way out of this process but its answer.
fn answer<W: Write + 'static>(
    mut custody: Custody,
    part: bool,
    input: PipeReader<'static>,
    mut output: W,
) -> io::Result<()> {
    let bytes = std::mem::take(&mut custody.bytes);
    let program = match part {
        true => Answerer::Part(Program::new(&bytes)),
        false => match elastos_compute::providers::SpaceProgram::new(&bytes) {
            Ok(program) => Answerer::Space(program),
            Err(_) => {
                custody
                    .loaded
                    .write_event(&mut output, 2, Event::Ended(Outcome::Trapped))
                    .map_err(wire_error)?;
                return output.flush();
            }
        },
    };
    drop(bytes);
    custody
        .loaded
        .write_event(&mut output, 2, Event::GuestReady)
        .map_err(wire_error)?;
    output.flush()?;
    let home = Rc::new(RefCell::new(Asker { input, output }));
    loop {
        let Some((asked, question)) = home.borrow_mut().next()? else {
            return Ok(());
        };
        let ToAnswerer::Asked { number } = asked else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let said = program.ask(&question, number, &home);
        let mut home = home.borrow_mut();
        match said {
            Ok(said) => home.say(FromAnswerer::Said { number }, &said)?,
            Err(why) => home.say(FromAnswerer::Broke { number }, why.as_bytes())?,
        }
    }
}

/// The one program that a worker answers with.
enum Answerer {
    Space(elastos_compute::providers::SpaceProgram),
    /// Or why no compiler takes it. Its owner is told when it is asked.
    Part(Result<Program, String>),
}

impl Answerer {
    fn ask<W: Write + 'static>(
        &self,
        question: &[u8],
        number: u64,
        home: &Rc<RefCell<Asker<W>>>,
    ) -> Result<Vec<u8>, String> {
        let part = match self {
            Self::Space(program) => return program.ask(question).map_err(str::to_owned),
            Self::Part(part) => part.as_ref().map_err(Clone::clone)?,
        };
        let work = serde_json::from_slice(question).map_err(|error| error.to_string())?;
        let home = home.clone();
        let wants = move |wish| {
            let wish = serde_json::to_vec(&wish).ok()?;
            let given = home.borrow_mut().wants(number, &wish);
            // Home is gone, or said something else. Nothing more can be right.
            let given = given.unwrap_or_else(|_| std::process::exit(1));
            serde_json::from_slice(&given).ok()
        };
        let done = part.run(work, Box::new(wants))?;
        serde_json::to_vec(&done).map_err(|error| error.to_string())
    }
}

/// Home's first app message follows Run at once. It says who the app runs for.
fn read_start(input: &mut PipeReader<'_>) -> io::Result<Vec<u8>> {
    read_message(&mut io::empty(), input)
}

/// One whole message. `begun` is what was read of its first frame already.
fn read_message(begun: &mut impl Read, input: &mut PipeReader<'_>) -> io::Result<Vec<u8>> {
    let mut message = Assembly::default();
    loop {
        input.deadline = Some(Instant::now() + FRAME_TIME);
        let body = worker_load::read_frame(&mut begun.by_ref().chain(&mut *input))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compile_order_shares_its_work_and_makes_the_same_program() {
        // A compile order changes its whole process, so it gets one of its own.
        if !elastos_common::test_fixtures::alone(
            module_path!(),
            "a_compile_order_shares_its_work_and_makes_the_same_program",
        ) {
            return;
        }
        let app = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
        let source = elastos_compute::providers::pack_source(&app, std::iter::empty()).unwrap();
        let alone = elastos_compute::providers::compile_app(source.clone(), true)
            .unwrap()
            .unwrap();
        assert_eq!(rayon::helped(), 0);
        let custody = Custody {
            loaded: Loaded {
                activation: "test".into(),
                generation: 1,
                total: source.len() as u64,
                digest: Sha256::digest(&source).into(),
            },
            bytes: source,
            next_index: 1,
        };
        let mut sent = Vec::new();
        compile(custody, true, &mut sent).unwrap();
        assert!(rayon::helped() > 0, "no helping thread was started");
        assert!(
            super::super::large_blocks::keeps(),
            "the compiling process does not keep its freed blocks"
        );
        let mut expected = Vec::new();
        let mut at = 0;
        while at < alone.len() {
            expected.extend(next_frame(&alone, &mut at));
        }
        assert!(sent == expected, "the shared compile made another program");
    }
}
