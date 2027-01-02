//! "Direct line", a connection module: two owners swap one text once, and from
//! then on their Homes send their packets straight to each other. No third
//! computer takes part. One of the two must be reachable for the other: in the
//! same house, over a private line they have already, or through one opened
//! port of a router.
//!
//! The contract with Home is `docs/CONNECTION_MODULE.md`. [`engine`] has the
//! rules, [`wire`] the packets; this file has the sockets, the threads and the
//! functions that Home calls. Nothing here reads or writes a file: Home keeps
//! the notes. A panic never leaves the module; it ends its lines, and then no
//! question is answered any more.
mod engine;
mod house;
mod wire;

use engine::{Effect, Engine, Millis, Notes, HOME_PORTS};
use std::ffi::c_void;
use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wire::Key;

const VERSION: u32 = 1;
/// The largest packet of Home with the head of this module and room to spare.
const LARGEST: usize = 2048;
const TICK: Duration = Duration::from_millis(500);
/// How often this computer looks whether it has other numbers.
const LOOK_AROUND: u32 = 20;
const LOOK_UPS: usize = 4;

type Deliver = unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize);
type KeepNotes = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32;
type AnswerTo = unsafe extern "C" fn(*mut c_void, *const u8, usize);

#[repr(C)]
pub struct Host {
    size: u32,
    version: u32,
    context: *mut c_void,
    own_key: *const u8,
    deliver: Deliver,
}

#[repr(C)]
pub struct Module {
    size: u32,
    version: u32,
    start: unsafe extern "C" fn(*const Host, *mut *mut c_void) -> i32,
    send: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
    stop: unsafe extern "C" fn(*mut c_void),
}

#[repr(C)]
pub struct Lines {
    size: u32,
    version: u32,
    open: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, KeepNotes) -> i32,
    ask: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, AnswerTo) -> i32,
}

/// What `open` returns, as the contract names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opened {
    Fine = 0,
    NotesUnread = 1,
    PlaceTaken = 2,
    Failed = 3,
}

/// A function of Home and the value it wants back.
struct Call<F>(*mut c_void, F);
// SAFETY: the contract lets every thread call `deliver` and `keep`, and keeps
// their context valid until the process ends.
unsafe impl<F> Send for Call<F> {}
// SAFETY: as above.
unsafe impl<F> Sync for Call<F> {}

struct Running {
    engine: Mutex<Engine>,
    sockets: Vec<UdpSocket>,
    deliver: Call<Deliver>,
    keep: Call<KeepNotes>,
    began: Instant,
    ended: AtomicBool,
    look_ups: AtomicUsize,
}

struct Handle {
    own: Key,
    deliver: Deliver,
    context: *mut c_void,
    running: Option<Arc<Running>>,
    threads: Vec<JoinHandle<()>>,
}

impl Running {
    fn now(&self) -> Millis {
        self.began.elapsed().as_millis() as Millis
    }

    /// Ask the engine, and do what it wants once it is free again. Changes of
    /// the notes are stored while it waits: no packet may see them earlier.
    fn with<T>(
        self: &Arc<Self>,
        act: impl FnOnce(&mut Engine, Millis, engine::Keep<'_>) -> (T, Vec<Effect>),
    ) -> Option<T> {
        if self.ended.load(Ordering::Acquire) {
            return None;
        }
        // A panic under the lock poisons it: the rules may be half applied.
        let mut engine = self.engine.lock().ok()?;
        let mut keep = |text: &str| {
            // SAFETY: Home's own function with its own value; `text` lives through the call.
            unsafe { (self.keep.1)(self.keep.0, text.as_ptr(), text.len()) == 0 }
        };
        let now = self.now();
        let (value, effects) = act(&mut engine, now, &mut keep);
        drop(engine);
        for effect in effects {
            self.perform(effect);
        }
        Some(value)
    }

    fn perform(self: &Arc<Self>, effect: Effect) {
        if self.ended.load(Ordering::Acquire) {
            return;
        }
        match effect {
            Effect::Send(way, packet) => {
                let fits = |socket: &&UdpSocket| {
                    socket
                        .local_addr()
                        .is_ok_and(|own| own.is_ipv4() == way.to.is_ipv4())
                };
                if let Some(socket) = self.sockets.iter().find(fits) {
                    // A packet that cannot be sent is lost. Home sends it again.
                    let _ = house::send(socket, &packet, way);
                }
            }
            // SAFETY: Home's own function with its own value; both buffers live through the call.
            Effect::Deliver(peer, packet) => unsafe {
                (self.deliver.1)(self.deliver.0, peer.as_ptr(), packet.as_ptr(), packet.len());
            },
            Effect::LookUp(name) => self.look_up(name),
        }
    }

    /// The system may take long for a name, and nothing else waits for it.
    fn look_up(self: &Arc<Self>, name: String) {
        if self.look_ups.fetch_add(1, Ordering::AcqRel) >= LOOK_UPS {
            self.look_ups.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let running = self.clone();
        let asked = std::thread::Builder::new().spawn(move || {
            let found: Vec<IpAddr> = (name.as_str(), 0)
                .to_socket_addrs()
                .map(|found| found.map(|address| address.ip()).take(4).collect())
                .unwrap_or_default();
            running.look_ups.fetch_sub(1, Ordering::AcqRel);
            running.guard(|| {
                running.with(|engine, now, _| (engine.looked_up(now, &name, found), Vec::new()));
            });
        });
        if asked.is_err() {
            self.look_ups.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Run a part of the module. When it panics, the module does nothing more.
    fn guard(&self, act: impl FnOnce()) {
        if catch_unwind(AssertUnwindSafe(act)).is_err() {
            self.ended.store(true, Ordering::Release);
        }
    }

    fn read(self: &Arc<Self>, socket: &UdpSocket) {
        let mut buffer = [0u8; LARGEST];
        while !self.ended.load(Ordering::Acquire) {
            match house::receive(socket, &mut buffer) {
                Ok((length, from)) => {
                    let packet = &buffer[..length];
                    self.with(|engine, now, keep| ((), engine.receive(now, from, packet, keep)));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                // The system tells of a packet that did not arrive, or is in trouble for a moment.
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    fn watch(self: &Arc<Self>) {
        let mut round = 0u32;
        while !self.ended.load(Ordering::Acquire) {
            if round.is_multiple_of(LOOK_AROUND) {
                // A look that failed keeps what was known.
                if let Some(local) = house::look_around() {
                    self.with(|engine, now, _| (engine.set_local(now, local), Vec::new()));
                }
            }
            round = round.wrapping_add(1);
            self.with(|engine, now, _| ((), engine.tick(now)));
            std::thread::sleep(TICK);
        }
    }
}

/// The sockets of this port, both kinds of address where the computer has both.
fn sockets(port: u16) -> std::io::Result<Vec<UdpSocket>> {
    let older = UdpSocket::bind(("0.0.0.0", port))?;
    older.set_broadcast(true)?;
    let mut sockets = vec![older];
    match house::newer_socket(port) {
        Ok(newer) => sockets.push(newer),
        // Another program has it: the port is not ours.
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => return Err(error),
        Err(_) => {}
    }
    for socket in &sockets {
        house::keep_whole(socket);
        house::tell_where(socket);
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    }
    Ok(sockets)
}

impl Handle {
    fn open(&mut self, notes: &[u8], context: *mut c_void, keep: KeepNotes) -> Opened {
        if self.running.is_some() {
            return Opened::Failed;
        }
        let keep = Call(context, keep);
        let (notes, sockets) = if notes.is_empty() {
            match first_time(&keep) {
                Some(first) => first,
                None => return Opened::Failed,
            }
        } else {
            let notes = std::str::from_utf8(notes).ok().and_then(Notes::read);
            let Some(notes) = notes else {
                return Opened::NotesUnread;
            };
            match again(|| sockets(notes.port)) {
                Ok(sockets) => (notes, sockets),
                Err(why) => return why,
            }
        };
        let began = Instant::now();
        let mut engine = Engine::new(self.own, notes, 0);
        engine.set_local(0, house::look_around().unwrap_or_default());
        let running = Arc::new(Running {
            engine: Mutex::new(engine),
            sockets,
            deliver: Call(self.context, self.deliver),
            keep,
            began,
            ended: AtomicBool::new(false),
            look_ups: AtomicUsize::new(0),
        });
        for index in 0..=running.sockets.len() {
            let own = running.clone();
            let thread = std::thread::Builder::new()
                .name("direct-line".into())
                .spawn(move || {
                    own.guard(|| match own.sockets.get(index) {
                        Some(socket) => own.read(socket),
                        None => own.watch(),
                    })
                });
            match thread {
                Ok(thread) => self.threads.push(thread),
                Err(_) => {
                    running.ended.store(true, Ordering::Release);
                    self.join();
                    return Opened::Failed;
                }
            }
        }
        self.running = Some(running);
        Opened::Fine
    }

    fn join(&mut self) {
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// The first time on this Home: a port that is free now and stays this one,
/// because a router may be told of it.
fn first_time(keep: &Call<KeepNotes>) -> Option<(Notes, Vec<UdpSocket>)> {
    for _ in 0..32 {
        let mut random = [0u8; 2];
        getrandom::getrandom(&mut random).ok()?;
        // Below the ports that systems give to anybody who asks for one.
        let port = HOME_PORTS.start + u16::from_be_bytes(random) % HOME_PORTS.len() as u16;
        if let Ok(sockets) = sockets(port) {
            let notes = Notes::new(port);
            let text = notes.write();
            // SAFETY: Home's own function with its own value; `text` lives through the call.
            let kept = unsafe { (keep.1)(keep.0, text.as_ptr(), text.len()) };
            return (kept == 0).then_some((notes, sockets));
        }
    }
    None
}

/// The port of the notes. A Home that ended just now may still hold it. Only
/// a port that is in use is called taken: any other trouble is not a program
/// that the owner could close.
fn again<T>(mut bind: impl FnMut() -> std::io::Result<T>) -> Result<T, Opened> {
    let mut why = Opened::Failed;
    for attempt in 0..15 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        why = match bind() {
            Ok(bound) => return Ok(bound),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => Opened::PlaceTaken,
            Err(_) => Opened::Failed,
        };
    }
    Err(why)
}

/// # Safety
/// Home gives a host of version 1 that stays valid, and room for the handle.
unsafe extern "C" fn start(host: *const Host, handle: *mut *mut c_void) -> i32 {
    // SAFETY: the contract, as above. The size tells whether it is that host.
    let (host, own) = unsafe {
        let host = &*host;
        if host.version != VERSION || host.size as usize != size_of::<Host>() {
            return 1;
        }
        (host, *host.own_key.cast::<Key>())
    };
    let made = Handle {
        own,
        deliver: host.deliver,
        context: host.context,
        running: None,
        threads: Vec::new(),
    };
    // SAFETY: the contract gives room for one pointer.
    unsafe { *handle = Box::into_raw(Box::new(made)).cast() };
    0
}

/// # Safety
/// The handle of `start`, and buffers that live through the call. Home makes
/// one call at a time.
unsafe extern "C" fn send(handle: *mut c_void, peer: *const u8, packet: *const u8, length: usize) {
    // SAFETY: the contract, as above.
    let (handle, peer, packet) = unsafe {
        (
            &*handle.cast::<Handle>(),
            &*peer.cast::<Key>(),
            std::slice::from_raw_parts(packet, length),
        )
    };
    if let Some(running) = &handle.running {
        running.guard(|| {
            running.with(|engine, now, _| ((), engine.send(now, peer, packet)));
        });
    }
}

/// # Safety
/// The handle of `start`, for the last time.
unsafe extern "C" fn stop(handle: *mut c_void) {
    // SAFETY: the contract, as above.
    let mut handle = unsafe { Box::from_raw(handle.cast::<Handle>()) };
    if let Some(running) = handle.running.take() {
        running.ended.store(true, Ordering::Release);
    }
    handle.join();
}

/// # Safety
/// As for `send`. `notes` may be null when there are none.
unsafe extern "C" fn open(
    handle: *mut c_void,
    notes: *const u8,
    length: usize,
    context: *mut c_void,
    keep: KeepNotes,
) -> i32 {
    // SAFETY: the contract, as above.
    let (handle, notes) = unsafe {
        let notes = match length {
            0 => &[][..],
            _ => std::slice::from_raw_parts(notes, length),
        };
        (&mut *handle.cast::<Handle>(), notes)
    };
    let opened = catch_unwind(AssertUnwindSafe(|| handle.open(notes, context, keep)));
    opened.unwrap_or(Opened::Failed) as i32
}

/// # Safety
/// As for `send`.
unsafe extern "C" fn ask(
    handle: *mut c_void,
    question: *const u8,
    length: usize,
    context: *mut c_void,
    answer: AnswerTo,
) -> i32 {
    // SAFETY: the contract, as above.
    let (handle, question) = unsafe {
        (
            &*handle.cast::<Handle>(),
            std::slice::from_raw_parts(question, length),
        )
    };
    let (Some(running), Ok(question)) = (&handle.running, std::str::from_utf8(question)) else {
        return 1;
    };
    let mut said = None;
    running.guard(|| said = running.with(|engine, now, keep| engine.ask(now, question, keep)));
    let Some(said) = said else { return 1 };
    // SAFETY: Home's own function with its own value; `said` lives through the call.
    unsafe { answer(context, said.as_ptr(), said.len()) };
    0
}

static MODULE: Module = Module {
    size: size_of::<Module>() as u32,
    version: VERSION,
    start,
    send,
    stop,
};

static LINES: Lines = Lines {
    size: size_of::<Lines>() as u32,
    version: VERSION,
    open,
    ask,
};

#[no_mangle]
pub extern "C" fn elastos_carrier_library_v1() -> *const Module {
    &MODULE
}

#[no_mangle]
pub extern "C" fn elastos_carrier_lines_v1() -> *const Lines {
    &LINES
}

#[cfg(test)]
mod tests;
