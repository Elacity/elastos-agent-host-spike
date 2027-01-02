//! The few words of D-Bus that Home needs to talk to a desktop's key store.
//!
//! One connection, one question at a time, only over a local socket of the same
//! account. Every message is short, and every wait ends at one moment in time.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Instant;

use zeroize::Zeroizing;

const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
/// What Home sends is a few hundred bytes. The room is taken at once, so no
/// copy of a key stays behind when the message grows.
const LONGEST_SENT: usize = 8 * 1024;
const LONGEST_READ: usize = 1024 * 1024;
const DEEPEST: usize = 16;
/// Signals and answers to nobody that may come before the answer.
const MOST_SKIPPED: usize = 4096;

#[derive(Debug, PartialEq)]
pub(super) enum BusError {
    /// There is no bus here, or it does not take this program.
    NoBus,
    /// The other side answered with an error of this name.
    Refused(String),
    /// Nothing came in time, or something that is no answer.
    Broken,
}

impl From<std::io::Error> for BusError {
    fn from(_: std::io::Error) -> Self {
        Self::Broken
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Byte(u8),
    Bool(bool),
    U32(u32),
    /// A number that Home does not use.
    Number,
    Str(String),
    Path(String),
    Signature(String),
    /// `ay`, which is how a key travels.
    Bytes(Zeroizing<Vec<u8>>),
    /// The signature of one entry, and the entries.
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    Entry(Box<(Value, Value)>),
    Variant(Box<Value>),
}

impl Value {
    pub(super) fn text(text: &str) -> Self {
        Self::Str(text.to_owned())
    }

    pub(super) fn variant(value: Value) -> Self {
        Self::Variant(Box::new(value))
    }

    fn signature(&self, to: &mut String) {
        match self {
            Self::Byte(_) => to.push('y'),
            Self::Bool(_) => to.push('b'),
            Self::U32(_) | Self::Number => to.push('u'),
            Self::Str(_) => to.push('s'),
            Self::Path(_) => to.push('o'),
            Self::Signature(_) => to.push('g'),
            Self::Bytes(_) => to.push_str("ay"),
            Self::Array(entry, _) => {
                to.push('a');
                to.push_str(entry);
            }
            Self::Struct(fields) => {
                to.push('(');
                fields.iter().for_each(|field| field.signature(to));
                to.push(')');
            }
            Self::Entry(pair) => {
                to.push('{');
                pair.0.signature(to);
                pair.1.signature(to);
                to.push('}');
            }
            Self::Variant(_) => to.push('v'),
        }
    }
}

fn signature_of(values: &[Value]) -> String {
    let mut signature = String::new();
    values
        .iter()
        .for_each(|value| value.signature(&mut signature));
    signature
}

/// Where the first type of a signature ends.
fn first_type(signature: &str, depth: usize) -> Result<usize, BusError> {
    if depth > DEEPEST {
        return Err(BusError::Broken);
    }
    let bytes = signature.as_bytes();
    match bytes.first() {
        Some(b'a') => Ok(1 + first_type(&signature[1..], depth + 1)?),
        Some(&open @ (b'(' | b'{')) => {
            let close = if open == b'(' { b')' } else { b'}' };
            let mut end = 1;
            while bytes.get(end) != Some(&close) {
                end += first_type(signature.get(end..).ok_or(BusError::Broken)?, depth + 1)?;
            }
            // An empty struct does not exist.
            if end == 1 {
                return Err(BusError::Broken);
            }
            Ok(end + 1)
        }
        Some(b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b'h') => Ok(1),
        Some(b's' | b'o' | b'g' | b'v') => Ok(1),
        _ => Err(BusError::Broken),
    }
}

fn alignment(kind: u8) -> usize {
    match kind {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

struct Writer(Zeroizing<Vec<u8>>);

impl Writer {
    fn new() -> Self {
        Self(Zeroizing::new(Vec::with_capacity(LONGEST_SENT)))
    }

    fn bytes(&mut self, bytes: &[u8]) -> Result<(), BusError> {
        if self.0.len() + bytes.len() > LONGEST_SENT {
            return Err(BusError::Broken);
        }
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    fn pad(&mut self, to: usize) -> Result<(), BusError> {
        while !self.0.len().is_multiple_of(to) {
            self.bytes(&[0])?;
        }
        Ok(())
    }

    fn number(&mut self, number: u32) -> Result<(), BusError> {
        self.pad(4)?;
        self.bytes(&number.to_le_bytes())
    }

    fn length(&mut self, length: usize) -> Result<(), BusError> {
        self.number(u32::try_from(length).map_err(|_| BusError::Broken)?)
    }

    fn string(&mut self, text: &str) -> Result<(), BusError> {
        if text.contains('\0') {
            return Err(BusError::Broken);
        }
        self.length(text.len())?;
        self.bytes(text.as_bytes())?;
        self.bytes(&[0])
    }

    fn short(&mut self, signature: &str) -> Result<(), BusError> {
        self.bytes(&[u8::try_from(signature.len()).map_err(|_| BusError::Broken)?])?;
        self.bytes(signature.as_bytes())?;
        self.bytes(&[0])
    }

    fn value(&mut self, value: &Value) -> Result<(), BusError> {
        match value {
            Value::Byte(byte) => self.bytes(&[*byte]),
            Value::Bool(yes) => self.number(u32::from(*yes)),
            Value::U32(number) => self.number(*number),
            Value::Number => Err(BusError::Broken),
            Value::Str(text) | Value::Path(text) => self.string(text),
            Value::Signature(signature) => self.short(signature),
            Value::Bytes(bytes) => {
                self.length(bytes.len())?;
                self.bytes(bytes)
            }
            Value::Array(entry, entries) => {
                let kind = *entry.as_bytes().first().ok_or(BusError::Broken)?;
                self.number(0)?;
                let length_at = self.0.len() - 4;
                self.pad(alignment(kind))?;
                let start = self.0.len();
                for entry in entries {
                    self.value(entry)?;
                }
                let length = u32::try_from(self.0.len() - start).map_err(|_| BusError::Broken)?;
                self.0[length_at..length_at + 4].copy_from_slice(&length.to_le_bytes());
                Ok(())
            }
            Value::Struct(fields) => {
                self.pad(8)?;
                fields.iter().try_for_each(|field| self.value(field))
            }
            Value::Entry(pair) => {
                self.pad(8)?;
                self.value(&pair.0)?;
                self.value(&pair.1)
            }
            Value::Variant(value) => {
                let mut signature = String::new();
                value.signature(&mut signature);
                self.short(&signature)?;
                self.value(value)
            }
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    big_endian: bool,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], big_endian: bool) -> Self {
        Self {
            bytes,
            at: 0,
            big_endian,
        }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], BusError> {
        let end = self.at.checked_add(count).ok_or(BusError::Broken)?;
        let taken = self.bytes.get(self.at..end).ok_or(BusError::Broken)?;
        self.at = end;
        Ok(taken)
    }

    fn pad(&mut self, to: usize) -> Result<(), BusError> {
        let padding = self.take(self.at.next_multiple_of(to) - self.at)?;
        if padding.iter().any(|byte| *byte != 0) {
            return Err(BusError::Broken);
        }
        Ok(())
    }

    fn number(&mut self) -> Result<u32, BusError> {
        self.pad(4)?;
        let bytes = self.take(4)?.try_into().expect("four bytes");
        Ok(if self.big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    }

    fn text(&mut self, length: usize) -> Result<String, BusError> {
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| BusError::Broken)?;
        if self.take(1)? != [0] || text.contains('\0') {
            return Err(BusError::Broken);
        }
        Ok(text.to_owned())
    }

    /// One value of the first type in `signature`.
    fn value(&mut self, signature: &str, depth: usize) -> Result<Value, BusError> {
        if depth > DEEPEST {
            return Err(BusError::Broken);
        }
        let kind = *signature.as_bytes().first().ok_or(BusError::Broken)?;
        Ok(match kind {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => match self.number()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return Err(BusError::Broken),
            },
            b'u' => Value::U32(self.number()?),
            b's' => {
                let length = self.number()?;
                Value::Str(self.text(length as usize)?)
            }
            b'o' => {
                let length = self.number()?;
                Value::Path(self.text(length as usize)?)
            }
            b'g' => {
                let length = self.take(1)?[0];
                Value::Signature(self.text(length.into())?)
            }
            b'v' => {
                let length = self.take(1)?[0];
                let inner = self.text(length.into())?;
                if first_type(&inner, depth)? != inner.len() {
                    return Err(BusError::Broken);
                }
                Value::variant(self.value(&inner, depth + 1)?)
            }
            b'a' => {
                let length = self.number()? as usize;
                let entry = &signature[1..first_type(signature, depth)?];
                self.pad(alignment(entry.as_bytes()[0]))?;
                if entry == "y" {
                    return Ok(Value::Bytes(Zeroizing::new(self.take(length)?.to_vec())));
                }
                let end = self.at.checked_add(length).ok_or(BusError::Broken)?;
                let mut entries = Vec::new();
                while self.at < end {
                    entries.push(self.value(entry, depth + 1)?);
                }
                if self.at != end {
                    return Err(BusError::Broken);
                }
                Value::Array(entry.to_owned(), entries)
            }
            b'(' | b'{' => {
                self.pad(8)?;
                let inside = &signature[1..first_type(signature, depth)? - 1];
                let mut fields = self.values(inside, depth + 1)?;
                if kind == b'(' {
                    Value::Struct(fields)
                } else {
                    match (fields.pop(), fields.pop(), fields.is_empty()) {
                        (Some(value), Some(key), true) => Value::Entry(Box::new((key, value))),
                        _ => return Err(BusError::Broken),
                    }
                }
            }
            b'n' | b'q' => self.skip(2)?,
            b'i' | b'h' => self.skip(4)?,
            b'x' | b't' | b'd' => self.skip(8)?,
            _ => return Err(BusError::Broken),
        })
    }

    fn skip(&mut self, size: usize) -> Result<Value, BusError> {
        self.pad(size)?;
        self.take(size)?;
        Ok(Value::Number)
    }

    fn values(&mut self, signature: &str, depth: usize) -> Result<Vec<Value>, BusError> {
        let mut rest = signature;
        let mut values = Vec::new();
        while !rest.is_empty() {
            let end = first_type(rest, depth)?;
            values.push(self.value(&rest[..end], depth)?);
            rest = &rest[end..];
        }
        Ok(values)
    }
}

/// One whole message, of which Home reads what it needs.
#[derive(Debug, Default)]
pub(super) struct Message {
    kind: u8,
    answers: Option<u32>,
    error: Option<String>,
    pub(super) values: Vec<Value>,
    /// What a question is about. Home asks and is never asked.
    #[cfg(test)]
    pub(super) serial: u32,
    #[cfg(test)]
    pub(super) path: String,
    #[cfg(test)]
    pub(super) member: String,
}

/// What a message is about, as it is written.
struct Header<'a> {
    kind: u8,
    serial: u32,
    /// Field number and value, in the order of the numbers.
    fields: Vec<(u8, Value)>,
    values: &'a [Value],
}

fn written(message: Header<'_>) -> Result<Writer, BusError> {
    let mut body = Writer::new();
    for value in message.values {
        body.value(value)?;
    }
    let mut fields = message.fields;
    if !message.values.is_empty() {
        fields.push((8, Value::Signature(signature_of(message.values))));
    }
    let fields = fields
        .into_iter()
        .map(|(number, value)| Value::Struct(vec![Value::Byte(number), Value::variant(value)]))
        .collect();
    let mut whole = Writer::new();
    // Little-endian, protocol version 1.
    whole.bytes(&[b'l', message.kind, 0, 1])?;
    whole.length(body.0.len())?;
    whole.number(message.serial)?;
    whole.value(&Value::Array("(yv)".into(), fields))?;
    whole.pad(8)?;
    whole.bytes(&body.0)?;
    Ok(whole)
}

fn understood(bytes: &[u8]) -> Result<Message, BusError> {
    let big_endian = bytes.first() == Some(&b'B');
    let mut reader = Reader::new(bytes, big_endian);
    let start = reader.take(4)?;
    let mut message = Message {
        kind: start[1],
        ..Message::default()
    };
    let body = reader.number()? as usize;
    let serial = reader.number()?;
    if serial == 0 {
        return Err(BusError::Broken);
    }
    #[cfg(test)]
    {
        message.serial = serial;
    }
    let Value::Array(_, fields) = reader.value("a(yv)", 0)? else {
        return Err(BusError::Broken);
    };
    let mut signature = String::new();
    for field in fields {
        let Value::Struct(field) = field else {
            return Err(BusError::Broken);
        };
        let [Value::Byte(number), Value::Variant(value)] = &field[..] else {
            return Err(BusError::Broken);
        };
        match (number, &**value) {
            #[cfg(test)]
            (1, Value::Path(path)) => message.path.clone_from(path),
            #[cfg(test)]
            (3, Value::Str(name)) => message.member.clone_from(name),
            (4, Value::Str(name)) => message.error = Some(name.clone()),
            (5, Value::U32(number)) => message.answers = Some(*number),
            (8, Value::Signature(text)) => signature.clone_from(text),
            (4 | 5 | 8, _) => return Err(BusError::Broken),
            _ => {}
        }
    }
    reader.pad(8)?;
    if bytes.len() - reader.at != body {
        return Err(BusError::Broken);
    }
    // The body counts from its own start, which lies at a multiple of eight.
    let mut reader = Reader::new(&bytes[reader.at..], big_endian);
    message.values = reader.values(&signature, 0)?;
    if reader.at != body {
        return Err(BusError::Broken);
    }
    Ok(message)
}

/// A local place where a bus listens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Address {
    File(PathBuf),
    Abstract(Vec<u8>),
}

impl Address {
    /// The first local place in a list as `DBUS_SESSION_BUS_ADDRESS` has it.
    /// Home takes no other kind, so a key never leaves the computer.
    pub(super) fn first_local(list: &str) -> Option<Self> {
        list.split(';').find_map(|address| {
            let places = address.strip_prefix("unix:")?;
            places.split(',').find_map(|place| {
                let (name, value) = place.split_once('=')?;
                let value = unescaped(value)?;
                match name {
                    "path" if value.starts_with(b"/") => {
                        use std::os::unix::ffi::OsStringExt;
                        Some(Self::File(std::ffi::OsString::from_vec(value).into()))
                    }
                    "abstract" if !value.is_empty() => Some(Self::Abstract(value)),
                    _ => None,
                }
            })
        })
    }

    fn connect(&self) -> Result<UnixStream, BusError> {
        match self {
            Self::File(path) => UnixStream::connect(path).map_err(|_| BusError::NoBus),
            #[cfg(target_os = "linux")]
            Self::Abstract(name) => {
                use std::os::linux::net::SocketAddrExt;
                let address = std::os::unix::net::SocketAddr::from_abstract_name(name)
                    .map_err(|_| BusError::NoBus)?;
                UnixStream::connect_addr(&address).map_err(|_| BusError::NoBus)
            }
            #[cfg(not(target_os = "linux"))]
            Self::Abstract(_) => Err(BusError::NoBus),
        }
    }
}

fn unescaped(text: &str) -> Option<Vec<u8>> {
    let mut bytes = text.bytes();
    let mut plain = Vec::new();
    while let Some(byte) = bytes.next() {
        plain.push(if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
        } else {
            byte
        });
    }
    (!plain.contains(&0)).then_some(plain)
}

/// Whether this account, or the system itself, listens at the other end.
#[cfg(target_os = "linux")]
fn own_bus(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut peer = std::mem::MaybeUninit::<libc::ucred>::zeroed();
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the stream owns the descriptor, and there is room for one ucred.
    let peer = unsafe {
        let asked = libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            peer.as_mut_ptr().cast(),
            &mut size,
        );
        if asked != 0 || size as usize != std::mem::size_of::<libc::ucred>() {
            return false;
        }
        peer.assume_init()
    };
    peer.uid == nix::unistd::Uid::effective().as_raw() || peer.uid == 0
}

/// Only tests talk to a bus on another system, and only to their own.
#[cfg(not(target_os = "linux"))]
fn own_bus(_: &UnixStream) -> bool {
    true
}

pub(super) struct Bus {
    stream: UnixStream,
    serial: u32,
    until: Instant,
}

impl Bus {
    pub(super) fn connect(address: &Address, until: Instant) -> Result<Self, BusError> {
        let stream = address.connect()?;
        if !own_bus(&stream) {
            return Err(BusError::NoBus);
        }
        let mut bus = Self {
            stream,
            serial: 0,
            until,
        };
        let account = hex::encode(nix::unistd::Uid::effective().to_string());
        bus.send(format!("\0AUTH EXTERNAL {account}\r\n").as_bytes())?;
        if !bus.line()?.starts_with(b"OK ") {
            return Err(BusError::NoBus);
        }
        bus.send(b"BEGIN\r\n")?;
        let own_name = "org.freedesktop.DBus";
        bus.call(own_name, "/org/freedesktop/DBus", own_name, "Hello", &[])?;
        Ok(bus)
    }

    pub(super) fn call(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        values: &[Value],
    ) -> Result<Vec<Value>, BusError> {
        self.serial += 1;
        let serial = self.serial;
        let message = written(Header {
            kind: METHOD_CALL,
            serial,
            fields: vec![
                (1, Value::Path(path.into())),
                (2, Value::text(interface)),
                (3, Value::text(member)),
                (6, Value::text(destination)),
            ],
            values,
        })?;
        self.send(&message.0)?;
        for _ in 0..MOST_SKIPPED {
            let message = self.receive()?;
            if message.answers != Some(serial) {
                continue;
            }
            return match message.kind {
                METHOD_RETURN => Ok(message.values),
                ERROR => Err(BusError::Refused(message.error.unwrap_or_default())),
                _ => Err(BusError::Broken),
            };
        }
        Err(BusError::Broken)
    }

    fn left(&self) -> Result<std::time::Duration, BusError> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(BusError::Broken);
        }
        Ok(left)
    }

    fn send(&mut self, mut bytes: &[u8]) -> Result<(), BusError> {
        while !bytes.is_empty() {
            self.stream.set_write_timeout(Some(self.left()?))?;
            match self.stream.write(bytes) {
                Ok(0) => return Err(BusError::Broken),
                Ok(sent) => bytes = &bytes[sent..],
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn fill(&mut self, mut bytes: &mut [u8]) -> Result<(), BusError> {
        while !bytes.is_empty() {
            self.stream.set_read_timeout(Some(self.left()?))?;
            match self.stream.read(bytes) {
                Ok(0) => return Err(BusError::Broken),
                Ok(read) => bytes = &mut bytes[read..],
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn line(&mut self) -> Result<Vec<u8>, BusError> {
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            if line.len() == 512 {
                return Err(BusError::Broken);
            }
            let mut byte = [0];
            self.fill(&mut byte)?;
            line.push(byte[0]);
        }
        Ok(line)
    }

    fn receive(&mut self) -> Result<Message, BusError> {
        let mut start = [0; 16];
        self.fill(&mut start)?;
        let number = |at: usize| -> usize {
            let bytes = start[at..at + 4].try_into().expect("four bytes");
            (if start[0] == b'B' {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }) as usize
        };
        if !matches!(start[0], b'l' | b'B') || start[3] != 1 {
            return Err(BusError::Broken);
        }
        let (body, fields) = (number(4), number(12));
        if body > LONGEST_READ || fields > LONGEST_READ {
            return Err(BusError::Broken);
        }
        let whole = (start.len() + fields).next_multiple_of(8) + body;
        let mut bytes = Zeroizing::new(vec![0; whole]);
        bytes[..start.len()].copy_from_slice(&start);
        self.fill(&mut bytes[start.len()..])?;
        understood(&bytes)
    }
}

/// The other end of a bus, for a stand-in store that lives in a test.
#[cfg(test)]
pub(super) mod other_end {
    use super::*;

    pub(in super::super) struct OtherEnd {
        bus: Bus,
    }

    impl OtherEnd {
        /// Take one program in, as a bus does.
        pub(in super::super) fn welcome(stream: UnixStream) -> Result<Self, BusError> {
            let until = Instant::now() + std::time::Duration::from_secs(20);
            let mut bus = Bus {
                stream,
                serial: 0,
                until,
            };
            let account = hex::encode(nix::unistd::Uid::effective().to_string());
            let hello = bus.line()?;
            if hello != format!("\0AUTH EXTERNAL {account}\r\n").as_bytes() {
                bus.send(b"REJECTED EXTERNAL\r\n")?;
                return Err(BusError::NoBus);
            }
            bus.send(b"OK 0123456789abcdef0123456789abcdef\r\n")?;
            assert_eq!(bus.line()?, b"BEGIN\r\n");
            Ok(Self { bus })
        }

        /// Bytes as they are, for what is no answer.
        pub(in super::super) fn raw(&mut self, bytes: &[u8]) -> Result<(), BusError> {
            self.bus.send(bytes)
        }

        pub(in super::super) fn next(&mut self) -> Result<Message, BusError> {
            let call = self.bus.receive()?;
            assert_eq!(call.kind, METHOD_CALL);
            Ok(call)
        }

        pub(in super::super) fn answer(
            &mut self,
            call: &Message,
            answer: Result<Vec<Value>, &str>,
        ) -> Result<(), BusError> {
            // A bus sends signals in between, for example about a new name.
            self.bus.serial += 1;
            let signal = written(Header {
                kind: 4,
                serial: self.bus.serial,
                fields: vec![
                    (1, Value::Path("/org/freedesktop/DBus".into())),
                    (2, Value::text("org.freedesktop.DBus")),
                    (3, Value::text("NameAcquired")),
                ],
                values: &[Value::text(":1.7")],
            })?;
            self.bus.send(&signal.0)?;
            self.bus.serial += 1;
            let mut fields = vec![(5, Value::U32(call.serial))];
            let (kind, values) = match answer {
                Ok(values) => (METHOD_RETURN, values),
                Err(name) => {
                    fields.insert(0, (4, Value::text(name)));
                    (ERROR, vec![Value::text("in words")])
                }
            };
            let message = written(Header {
                kind,
                serial: self.bus.serial,
                fields,
                values: &values,
            })?;
            self.bus.send(&message.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first message of every connection, byte by byte as the D-Bus
    /// specification lays it out.
    #[test]
    fn the_first_call_has_the_bytes_of_the_specification() {
        let message = written(Header {
            kind: METHOD_CALL,
            serial: 1,
            fields: vec![
                (1, Value::Path("/org/freedesktop/DBus".into())),
                (2, Value::text("org.freedesktop.DBus")),
                (3, Value::text("Hello")),
                (6, Value::text("org.freedesktop.DBus")),
            ],
            values: &[],
        })
        .unwrap();
        let mut expected: Vec<u8> = Vec::new();
        expected.extend(b"l\x01\x00\x01");
        expected.extend(0u32.to_le_bytes());
        expected.extend(1u32.to_le_bytes());
        expected.extend(109u32.to_le_bytes());
        expected.extend(b"\x01\x01o\x00\x15\x00\x00\x00/org/freedesktop/DBus\x00\x00\x00");
        expected.extend(b"\x02\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00");
        expected.extend(b"\x03\x01s\x00\x05\x00\x00\x00Hello\x00\x00\x00");
        expected.extend(b"\x06\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00");
        assert_eq!(&message.0[..], &expected[..]);
    }

    fn deep() -> Vec<Value> {
        vec![
            Value::Path("/session".into()),
            Value::Bytes(Zeroizing::new((0..32).collect())),
            Value::Bool(true),
            Value::Array(
                "{sv}".into(),
                vec![Value::Entry(Box::new((
                    Value::text("org.example.Attributes"),
                    Value::variant(Value::Array(
                        "{ss}".into(),
                        vec![
                            Value::Entry(Box::new((Value::text("a"), Value::text("ä b")))),
                            Value::Entry(Box::new((Value::text("cd"), Value::text("")))),
                        ],
                    )),
                )))],
            ),
            Value::Struct(vec![
                Value::Byte(9),
                Value::Array("o".into(), vec![]),
                Value::U32(77),
                Value::Signature("a{sv}".into()),
            ]),
        ]
    }

    #[test]
    fn what_is_written_is_read_again_and_a_cut_message_is_not() {
        let values = deep();
        let message = written(Header {
            kind: METHOD_CALL,
            serial: 5,
            fields: vec![(1, Value::Path("/a".into())), (3, Value::text("Do"))],
            values: &values,
        })
        .unwrap();
        let read = understood(&message.0).unwrap();
        assert_eq!((read.serial, read.kind), (5, METHOD_CALL));
        assert_eq!((&*read.path, &*read.member), ("/a", "Do"));
        assert_eq!(read.values, values);
        for end in 0..message.0.len() {
            assert!(understood(&message.0[..end]).is_err(), "cut at {end}");
        }
        // Whatever one changed byte does, it never ends the program.
        for at in 0..message.0.len() {
            let mut changed = message.0.to_vec();
            changed[at] ^= 0xff;
            let _ = understood(&changed);
        }
    }

    #[test]
    fn a_message_in_the_other_byte_order_is_read_too() {
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend(b"B\x02\x01\x01");
        bytes.extend(4u32.to_be_bytes());
        bytes.extend(3u32.to_be_bytes());
        bytes.extend(15u32.to_be_bytes());
        bytes.extend(b"\x05\x01u\x00\x00\x00\x00\x09");
        bytes.extend(b"\x08\x01g\x00\x01u\x00\x00");
        bytes.extend(77u32.to_be_bytes());
        let message = understood(&bytes).unwrap();
        assert_eq!(message.answers, Some(9));
        assert_eq!(message.values, [Value::U32(77)]);
    }

    #[test]
    fn a_signature_that_nests_without_end_is_refused() {
        assert_eq!(first_type("a{s(oayays)}u", 0), Ok(12));
        for bad in ["", "a", "(", "()", "(s", "a{", "z", "{s"] {
            assert!(first_type(bad, 0).is_err(), "{bad}");
        }
        assert!(first_type(&"a".repeat(300), 0).is_err());
        assert!(first_type(&"(".repeat(300), 0).is_err());
    }

    #[test]
    fn only_a_local_place_is_a_bus() {
        let first = Address::first_local;
        assert_eq!(
            first("unix:path=/run/user/1000/bus,guid=12"),
            Some(Address::File("/run/user/1000/bus".into()))
        );
        assert_eq!(
            first("tcp:host=127.0.0.1,port=1;unix:guid=1,path=/tmp/a%20b"),
            Some(Address::File("/tmp/a b".into()))
        );
        assert_eq!(
            first("unix:abstract=/tmp/dbus-x,guid=1"),
            Some(Address::Abstract(b"/tmp/dbus-x".to_vec()))
        );
        for none in [
            "",
            "tcp:host=127.0.0.1,port=1",
            "nonce-tcp:host=localhost,port=1",
            "unixexec:path=/bin/sh",
            "launchd:env=X",
            "unix:path=relative",
            "unix:path=/a%0",
            "unix:path=/a%00b",
            "unix:tmpdir=/tmp",
        ] {
            assert_eq!(first(none), None, "{none}");
        }
    }

    #[test]
    fn a_text_that_is_too_long_is_not_sent() {
        let mut writer = Writer::new();
        assert!(writer.string(&"x".repeat(LONGEST_SENT)).is_err());
        assert!(Writer::new().string("a\0b").is_err());
    }
}
