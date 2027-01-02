//! The module as Home uses it: through its tables, over real sockets.
use super::*;
use serde_json::{json, Value};
use std::net::SocketAddr;

/// What Home holds for one module: its packets, its notes and a disk that can be full.
#[derive(Default)]
struct Home {
    got: Mutex<Vec<(Key, Vec<u8>)>>,
    notes: Mutex<Vec<u8>>,
    full: AtomicBool,
}

unsafe extern "C" fn deliver(home: *mut c_void, peer: *const u8, packet: *const u8, len: usize) {
    // SAFETY: `home` is leaked by `Loaded::start`; the module gives a key and `len` bytes.
    unsafe {
        let packet = std::slice::from_raw_parts(packet, len).to_vec();
        let home = &*home.cast::<Home>();
        home.got.lock().unwrap().push((*peer.cast(), packet));
    }
}

unsafe extern "C" fn keep(home: *mut c_void, notes: *const u8, len: usize) -> i32 {
    // SAFETY: as in `deliver`.
    let (home, notes) = unsafe {
        (
            &*home.cast::<Home>(),
            std::slice::from_raw_parts(notes, len),
        )
    };
    if home.full.load(Ordering::Acquire) {
        return 1;
    }
    *home.notes.lock().unwrap() = notes.to_vec();
    0
}

unsafe extern "C" fn hear(said: *mut c_void, text: *const u8, len: usize) {
    // SAFETY: `said` is the caller's own string, and `text` has `len` bytes.
    unsafe {
        let text = std::slice::from_raw_parts(text, len);
        *said.cast::<String>() = String::from_utf8(text.to_vec()).unwrap();
    }
}

struct Loaded {
    home: &'static Home,
    handle: *mut c_void,
}

impl Loaded {
    fn start(key: u8, home: &'static Home) -> (Self, i32) {
        let host = Box::leak(Box::new(Host {
            size: size_of::<Host>() as u32,
            version: 1,
            context: std::ptr::from_ref(home).cast_mut().cast(),
            own_key: Box::leak(Box::new([key; 32])).as_ptr(),
            deliver,
        }));
        let mut handle = std::ptr::null_mut();
        let notes = home.notes.lock().unwrap().clone();
        // SAFETY: the calls of the contract, in their order.
        let opened = unsafe {
            assert_eq!(
                ((*elastos_carrier_library_v1()).start)(host, &mut handle),
                0
            );
            let lines = &*elastos_carrier_lines_v1();
            (lines.open)(handle, notes.as_ptr(), notes.len(), host.context, keep)
        };
        (Self { home, handle }, opened)
    }

    fn ask(&self, question: Value) -> Value {
        let (question, mut said) = (question.to_string(), String::new());
        // SAFETY: a call of the contract; `said` lives through it.
        let status = unsafe {
            let said = (&raw mut said).cast();
            let (at, len) = (question.as_ptr(), question.len());
            ((*elastos_carrier_lines_v1()).ask)(self.handle, at, len, said, hear)
        };
        assert_eq!(status, 0);
        serde_json::from_str(&said).unwrap()
    }

    fn send(&self, to: u8, packet: &[u8]) {
        // SAFETY: a call of the contract.
        unsafe {
            let send = (*elastos_carrier_library_v1()).send;
            send(
                self.handle,
                [to; 32].as_ptr(),
                packet.as_ptr(),
                packet.len(),
            );
        }
    }

    fn stop(self) {
        // SAFETY: the last call with this handle.
        unsafe { ((*elastos_carrier_library_v1()).stop)(self.handle) };
    }

    fn state(&self) -> String {
        let shown = self.ask(json!({"list": {}}));
        shown["lines"][0]["state"].as_str().unwrap_or("").to_owned()
    }
}

fn home() -> &'static Home {
    Box::leak(Box::default())
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn arrives(from: &Loaded, to: &Loaded, to_key: u8, packet: &[u8]) {
    let known = to.home.got.lock().unwrap().len();
    until("a packet arrives", || {
        from.send(to_key, packet);
        to.home.got.lock().unwrap()[known..]
            .iter()
            .any(|(_, got)| got == packet)
    });
}

#[test]
fn two_modules_on_real_sockets_swap_one_text_and_keep_their_line() {
    let (a, opened) = Loaded::start(1, home());
    assert_eq!(opened, 0);
    let (b, opened) = Loaded::start(2, home());
    assert_eq!(opened, 0);
    let made = a.ask(json!({"make": {"name": "Ben", "outside": "127.0.0.1"}}));
    let text = made["text"].as_str().unwrap();
    b.ask(json!({"add": {"name": "Anna", "text": text}}));
    until("connected", || {
        a.state() == "connected" && b.state() == "connected"
    });
    arrives(&a, &b, 2, &[7; 1200]);
    arrives(&b, &a, 1, &[8; 1200]);
    let from_b = a.home.got.lock().unwrap()[0].0;
    assert_eq!(from_b, [2; 32]);

    // Both stop. The notes are all that is left, and the port stays the same.
    let port = made["port"].clone();
    let (home_a, home_b) = (a.home, b.home);
    a.stop();
    b.stop();
    let (a, _) = Loaded::start(1, home_a);
    let (b, _) = Loaded::start(2, home_b);
    assert_eq!(a.ask(json!({"list": {}}))["port"], port);
    arrives(&a, &b, 2, b"again");
    a.stop();
    b.stop();
}

/// Falsifiers: read bad notes as none, or take another port in silence.
#[test]
fn a_start_that_cannot_keep_its_lines_says_why() {
    let first = home();
    let (one, opened) = Loaded::start(1, first);
    assert_eq!(opened, Opened::Fine as i32);
    let notes = first.notes.lock().unwrap().clone();

    let second = home();
    *second.notes.lock().unwrap() = notes.clone();
    let (other, opened) = Loaded::start(1, second);
    assert_eq!(opened, Opened::PlaceTaken as i32);
    other.stop();
    assert_eq!(*second.notes.lock().unwrap(), notes);
    one.stop();

    let damaged = home();
    *damaged.notes.lock().unwrap() = notes[..notes.len() - 3].to_vec();
    let (other, opened) = Loaded::start(1, damaged);
    assert_eq!(opened, Opened::NotesUnread as i32);
    other.stop();
    assert_eq!(*damaged.notes.lock().unwrap(), notes[..notes.len() - 3]);

    let full = home();
    full.full.store(true, Ordering::Release);
    let (other, opened) = Loaded::start(1, full);
    assert_eq!(opened, Opened::Failed as i32);
    other.stop();
}

#[test]
fn this_computer_knows_its_own_addresses() {
    let found = house::look_around().expect("the system says");
    assert!(found.addresses.iter().all(|own| !own.is_loopback()));
    assert_eq!(house::look_around(), Some(found));
}

#[test]
fn only_a_port_in_use_is_called_taken() {
    use std::io::ErrorKind::{AddrInUse, PermissionDenied};
    let fails = |kind: std::io::ErrorKind| again(|| Err::<(), _>(kind.into()));
    assert_eq!(fails(AddrInUse), Err(Opened::PlaceTaken));
    assert_eq!(fails(PermissionDenied), Err(Opened::Failed));
    // The Home before this one lets go of it a moment later.
    let mut tries = 0;
    let bound = again(|| {
        tries += 1;
        (tries == 3).then_some(7).ok_or(AddrInUse.into())
    });
    assert_eq!(bound, Ok(7));
}

/// A computer with a cable and a radio, or with a private line beside them. A
/// router lets an answer through only from the address that was asked.
#[test]
fn an_answer_leaves_from_the_address_that_was_asked() {
    use crate::wire::{Address, Greeting, Kind, LineKeys, Side};
    let (home, _) = Loaded::start(1, home());
    let made = home.ask(json!({"make": {"name": "Ben", "outside": ""}}));
    let address = Address::read(made["text"].as_str().unwrap()).unwrap();
    let mut own = house::look_around().unwrap().addresses;
    own.retain(IpAddr::is_ipv4);
    // The Mac sends nothing from here to another address.
    if cfg!(target_os = "linux") {
        own.push([127, 0, 0, 1].into());
    }
    // Left alone, the system answers its own address from that address. A
    // computer with one address has only one to answer from. A computer with
    // none of the older kind cannot run this journey.
    let Some(&here) = own.first() else {
        home.stop();
        return;
    };
    let port = made["port"].as_u64().unwrap() as u16;
    let asked = SocketAddr::new(*own.last().unwrap(), port);
    let guest = UdpSocket::bind((here, 0)).unwrap();
    let hello = Greeting {
        key: [2; 32],
        nonce: [3; 16],
        places: Vec::new(),
    };
    let line = LineKeys::new(&address.secret);
    let hello = line.seal(Side::Guest, Kind::Hello, &hello.write());
    guest.send_to(&hello, asked).unwrap();
    guest
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    for _ in ["the answer", "a question"] {
        let from = guest.recv_from(&mut [0; LARGEST]).unwrap().1;
        assert_eq!(from, asked);
    }
    home.stop();
}

/// Both kinds of address, each through what the system says beside a packet.
#[test]
fn a_socket_knows_which_address_was_asked() {
    let free = || UdpSocket::bind("0.0.0.0:0").and_then(|socket| socket.local_addr());
    let (port, own) = (0..20)
        .find_map(|_| {
            let port = free().unwrap().port();
            sockets(port).ok().map(|own| (port, own))
        })
        .expect("a free port");
    let mut buffer = [0; LARGEST];
    for (socket, ip) in own.iter().zip(["127.0.0.1", "::1"]) {
        let ip: IpAddr = ip.parse().unwrap();
        let guest = UdpSocket::bind((ip, 0)).unwrap();
        guest.send_to(b"there?", (ip, port)).unwrap();
        let (length, way) = house::receive(socket, &mut buffer).unwrap();
        assert_eq!(&buffer[..length], b"there?");
        assert_eq!((way.to, way.by), (guest.local_addr().unwrap(), Some(ip)));
        // The path that names the asked address, without the fallback of send.
        assert_eq!(house::send_asked(socket, b"here", way).unwrap(), 4);
        assert_eq!(
            guest.recv_from(&mut buffer).unwrap(),
            (4, (ip, port).into())
        );
        // Without an address the system chooses one.
        let way = engine::Way { by: None, ..way };
        assert_eq!(house::send(socket, b"here", way).unwrap(), 4);
    }
}
