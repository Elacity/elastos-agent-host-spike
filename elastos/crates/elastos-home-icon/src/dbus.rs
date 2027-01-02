//! The small part of D-Bus that a sign in the tray needs: values, messages and
//! one connection to the person's own session. No library of the repository
//! speaks it, and the protocol is short.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    Int(i32),
    Uint(u32),
    /// A number of another size, which is only ever read here.
    Number(char, u64),
    Text(String),
    Path(String),
    Signature(String),
    List(String, Vec<Value>),
    Group(Vec<Value>),
    Pair(Box<Value>, Box<Value>),
    Any(Box<Value>),
}

pub fn text(text: impl Into<String>) -> Value {
    Value::Text(text.into())
}

/// A map from names to values of any kind.
pub fn names(all: Vec<(&str, Value)>) -> Value {
    let pair =
        |(name, value)| Value::Pair(Box::new(text(name)), Box::new(Value::Any(Box::new(value))));
    Value::List("{sv}".into(), all.into_iter().map(pair).collect())
}

impl Value {
    pub fn kind(&self) -> String {
        match self {
            Self::Byte(_) => "y".into(),
            Self::Bool(_) => "b".into(),
            Self::Int(_) => "i".into(),
            Self::Uint(_) => "u".into(),
            Self::Number(kind, _) => kind.to_string(),
            Self::Text(_) => "s".into(),
            Self::Path(_) => "o".into(),
            Self::Signature(_) => "g".into(),
            Self::List(of, _) => format!("a{of}"),
            Self::Group(all) => format!("({})", all.iter().map(Self::kind).collect::<String>()),
            Self::Pair(a, b) => format!("{{{}{}}}", a.kind(), b.kind()),
            Self::Any(_) => "v".into(),
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) | Self::Path(text) => Some(text),
            _ => None,
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Byte(byte) => out.push(*byte),
            Self::Bool(on) => number(out, u32::from(*on)),
            Self::Int(value) => number(out, *value as u32),
            Self::Uint(value) => number(out, *value),
            Self::Number(kind, value) => {
                let size = size_of_kind(*kind);
                pad(out, size);
                out.extend(&value.to_le_bytes()[..size]);
            }
            Self::Text(text) | Self::Path(text) => {
                number(out, text.len() as u32);
                out.extend(text.as_bytes());
                out.push(0);
            }
            Self::Signature(text) => {
                out.push(text.len() as u8);
                out.extend(text.as_bytes());
                out.push(0);
            }
            Self::List(of, all) => {
                number(out, 0);
                let length = out.len() - 4;
                pad(out, alignment(of));
                let start = out.len();
                all.iter().for_each(|one| one.write(out));
                let size = (out.len() - start) as u32;
                out[length..length + 4].copy_from_slice(&size.to_le_bytes());
            }
            Self::Group(all) => {
                pad(out, 8);
                all.iter().for_each(|one| one.write(out));
            }
            Self::Pair(a, b) => {
                pad(out, 8);
                a.write(out);
                b.write(out);
            }
            Self::Any(value) => {
                Self::Signature(value.kind()).write(out);
                value.write(out);
            }
        }
    }
}

fn number(out: &mut Vec<u8>, value: u32) {
    pad(out, 4);
    out.extend(value.to_le_bytes());
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn size_of_kind(kind: char) -> usize {
    match kind {
        'n' | 'q' => 2,
        'x' | 't' | 'd' => 8,
        _ => 4,
    }
}

fn alignment(signature: &str) -> usize {
    match signature.chars().next() {
        Some('y' | 'g' | 'v') => 1,
        Some('n' | 'q') => 2,
        Some('x' | 't' | 'd' | '(' | '{') => 8,
        _ => 4,
    }
}

fn bad() -> io::Error {
    io::Error::other("not a D-Bus message")
}

/// The length of the first whole type of a signature.
fn first_type(signature: &str, depth: usize) -> io::Result<usize> {
    if depth > 32 {
        return Err(bad());
    }
    match signature.as_bytes().first().ok_or_else(bad)? {
        b'a' => Ok(1 + first_type(&signature[1..], depth + 1)?),
        open @ (b'(' | b'{') => {
            let close = if *open == b'(' { b')' } else { b'}' };
            let mut at = 1;
            while *signature.as_bytes().get(at).ok_or_else(bad)? != close {
                at += first_type(&signature[at..], depth + 1)?;
            }
            Ok(at + 1)
        }
        b'y' | b'b' | b'i' | b'u' | b'h' | b'n' | b'q' | b'x' | b't' | b'd' | b's' | b'o'
        | b'g' | b'v' => Ok(1),
        _ => Err(bad()),
    }
}

struct Reading<'a> {
    bytes: &'a [u8],
    at: usize,
    swapped: bool,
}

impl Reading<'_> {
    fn align(&mut self, to: usize) {
        self.at = self.at.next_multiple_of(to);
    }

    fn some(&mut self, count: usize) -> io::Result<&[u8]> {
        let end = self.at.checked_add(count).ok_or_else(bad)?;
        let some = self.bytes.get(self.at..end).ok_or_else(bad)?;
        self.at = end;
        Ok(some)
    }

    fn sized(&mut self, size: usize) -> io::Result<u64> {
        self.align(size);
        let swapped = self.swapped;
        let mut bytes = [0; 8];
        bytes[..size].copy_from_slice(self.some(size)?);
        if swapped {
            bytes[..size].reverse();
        }
        Ok(u64::from_le_bytes(bytes))
    }

    fn string(&mut self, length: usize) -> io::Result<String> {
        let text = String::from_utf8(self.some(length)?.to_vec()).map_err(|_| bad())?;
        (self.some(1)? == [0]).then_some(text).ok_or_else(bad)
    }

    fn all(&mut self, mut signature: &str, depth: usize) -> io::Result<Vec<Value>> {
        let mut all = Vec::new();
        while !signature.is_empty() {
            let first = first_type(signature, 0)?;
            all.push(self.value(&signature[..first], depth)?);
            signature = &signature[first..];
        }
        Ok(all)
    }

    fn value(&mut self, signature: &str, depth: usize) -> io::Result<Value> {
        if depth > 32 {
            return Err(bad());
        }
        let kind = signature.chars().next().ok_or_else(bad)?;
        Ok(match kind {
            'y' => Value::Byte(self.some(1)?[0]),
            'b' => Value::Bool(self.sized(4)? != 0),
            'i' => Value::Int(self.sized(4)? as u32 as i32),
            'u' => Value::Uint(self.sized(4)? as u32),
            'h' | 'n' | 'q' | 'x' | 't' | 'd' => {
                Value::Number(kind, self.sized(size_of_kind(kind))?)
            }
            's' | 'o' => {
                let length = self.sized(4)? as usize;
                let string = self.string(length)?;
                if kind == 's' {
                    Value::Text(string)
                } else {
                    Value::Path(string)
                }
            }
            'g' => {
                let length = usize::from(self.some(1)?[0]);
                Value::Signature(self.string(length)?)
            }
            'v' => {
                let length = usize::from(self.some(1)?[0]);
                let inner = self.string(length)?;
                if first_type(&inner, 0)? != inner.len() {
                    return Err(bad());
                }
                Value::Any(Box::new(self.value(&inner, depth + 1)?))
            }
            'a' => {
                let of = &signature[1..];
                let length = self.sized(4)? as usize;
                self.align(alignment(of));
                let end = self.at.checked_add(length).ok_or_else(bad)?;
                if end > self.bytes.len() {
                    return Err(bad());
                }
                let mut all = Vec::new();
                while self.at < end {
                    all.push(self.value(of, depth + 1)?);
                }
                Value::List(of.into(), all)
            }
            '(' => {
                self.align(8);
                Value::Group(self.all(&signature[1..signature.len() - 1], depth + 1)?)
            }
            '{' => {
                self.align(8);
                let both = self.all(&signature[1..signature.len() - 1], depth + 1)?;
                let [a, b] = <[Value; 2]>::try_from(both).map_err(|_| bad())?;
                Value::Pair(Box::new(a), Box::new(b))
            }
            _ => return Err(bad()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Call = 1,
    Answer = 2,
    Refusal = 3,
    Signal = 4,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub kind: Kind,
    pub quiet: bool,
    pub serial: u32,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub error: String,
    pub to: String,
    pub from: String,
    pub answers: u32,
    pub body: Vec<Value>,
}

impl Message {
    fn new(kind: Kind) -> Self {
        let none = String::new;
        Self {
            kind,
            quiet: false,
            serial: 0,
            path: none(),
            interface: none(),
            member: none(),
            error: none(),
            to: none(),
            from: none(),
            answers: 0,
            body: Vec::new(),
        }
    }

    pub fn call(to: &str, path: &str, interface: &str, member: &str, body: Vec<Value>) -> Self {
        Self {
            to: to.into(),
            body,
            ..Self::signal(path, interface, member, vec![]).of_kind(Kind::Call)
        }
    }

    fn of_kind(self, kind: Kind) -> Self {
        Self { kind, ..self }
    }

    pub fn signal(path: &str, interface: &str, member: &str, body: Vec<Value>) -> Self {
        Self {
            path: path.into(),
            interface: interface.into(),
            member: member.into(),
            body,
            ..Self::new(Kind::Signal)
        }
    }

    pub fn answer(&self, body: Vec<Value>) -> Self {
        Self {
            to: self.from.clone(),
            answers: self.serial,
            body,
            ..Self::new(Kind::Answer)
        }
    }

    pub fn refuse(&self) -> Self {
        Self {
            error: "org.freedesktop.DBus.Error.UnknownMethod".into(),
            body: vec![text("not here")],
            ..self.answer(vec![]).of_kind(Kind::Refusal)
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        self.body.iter().for_each(|value| value.write(&mut body));
        let signature: String = self.body.iter().map(Value::kind).collect();
        let mut fields = Vec::new();
        let mut field = |number: u8, value: Value| {
            fields.push(Value::Group(vec![
                Value::Byte(number),
                Value::Any(Box::new(value)),
            ]));
        };
        if !self.path.is_empty() {
            field(1, Value::Path(self.path.clone()));
        }
        for (number, value) in [
            (2, &self.interface),
            (3, &self.member),
            (4, &self.error),
            (6, &self.to),
        ] {
            if !value.is_empty() {
                field(number, text(value.as_str()));
            }
        }
        if self.answers != 0 {
            field(5, Value::Uint(self.answers));
        }
        if !signature.is_empty() {
            field(8, Value::Signature(signature));
        }
        let mut out = vec![b'l', self.kind as u8, u8::from(self.quiet), 1];
        number(&mut out, body.len() as u32);
        number(&mut out, self.serial);
        Value::List("(yv)".into(), fields).write(&mut out);
        pad(&mut out, 8);
        out.extend(body);
        out
    }

    pub fn read(from: &mut impl Read) -> io::Result<Self> {
        const LARGEST: usize = 4 << 20;
        let mut bytes = vec![0; 16];
        from.read_exact(&mut bytes)?;
        let swapped = match bytes[0] {
            b'l' => false,
            b'B' => true,
            _ => return Err(bad()),
        };
        let mut start = Reading {
            bytes: &bytes,
            at: 4,
            swapped,
        };
        let (body, serial, fields) = (
            start.sized(4)? as usize,
            start.sized(4)? as u32,
            start.sized(4)? as usize,
        );
        if body > LARGEST || fields > LARGEST {
            return Err(bad());
        }
        let head = (16 + fields).next_multiple_of(8);
        bytes.resize(head + body, 0);
        from.read_exact(&mut bytes[16..])?;
        let kind = match bytes[1] {
            1 => Kind::Call,
            2 => Kind::Answer,
            3 => Kind::Refusal,
            4 => Kind::Signal,
            _ => return Err(bad()),
        };
        let mut message = Self {
            serial,
            quiet: bytes[2] & 1 != 0,
            ..Self::new(kind)
        };
        let mut signature = String::new();
        let mut reading = Reading {
            bytes: &bytes[..head],
            at: 12,
            swapped,
        };
        let Value::List(_, all) = reading.value("a(yv)", 0)? else {
            return Err(bad());
        };
        for field in all {
            let Value::Group(field) = field else {
                return Err(bad());
            };
            let [Value::Byte(number), Value::Any(value)] = &field[..] else {
                return Err(bad());
            };
            match (number, &**value) {
                (1, Value::Path(text)) => message.path = text.clone(),
                (2, Value::Text(text)) => message.interface = text.clone(),
                (3, Value::Text(text)) => message.member = text.clone(),
                (4, Value::Text(text)) => message.error = text.clone(),
                (5, Value::Uint(serial)) => message.answers = *serial,
                (6, Value::Text(text)) => message.to = text.clone(),
                (7, Value::Text(text)) => message.from = text.clone(),
                (8, Value::Signature(text)) => signature = text.clone(),
                _ => {}
            }
        }
        let mut reading = Reading {
            bytes: &bytes[head..],
            at: 0,
            swapped,
        };
        message.body = reading.all(&signature, 0)?;
        Ok(message)
    }
}

/// The person's own session, as the desktop names it.
pub fn connect() -> io::Result<UnixStream> {
    let named = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    let usual = std::env::var("XDG_RUNTIME_DIR").map(|dir| format!("unix:path={dir}/bus"));
    let mut last = io::Error::other("this session has no D-Bus");
    for address in named
        .split(';')
        .filter(|one| !one.is_empty())
        .map(str::to_owned)
        .chain(usual.ok())
    {
        match connect_to(&address) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = error,
        }
    }
    Err(last)
}

pub fn connect_to(address: &str) -> io::Result<UnixStream> {
    greet(open(address)?)
}

fn open(address: &str) -> io::Result<UnixStream> {
    let parts = address.strip_prefix("unix:").ok_or_else(bad)?;
    for part in parts.split(',') {
        if let Some(path) = part.strip_prefix("path=") {
            return UnixStream::connect(unescaped(path)?);
        }
        #[cfg(target_os = "linux")]
        if let Some(name) = part.strip_prefix("abstract=") {
            use std::os::linux::net::SocketAddrExt;
            let name = std::os::unix::net::SocketAddr::from_abstract_name(unescaped(name)?)?;
            return UnixStream::connect_addr(&name);
        }
    }
    Err(bad())
}

fn unescaped(text: &str) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        rest = after;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let (two, after) = rest.split_at_checked(2).ok_or_else(bad)?;
        let two = std::str::from_utf8(two).map_err(|_| bad())?;
        bytes.push(u8::from_str_radix(two, 16).map_err(|_| bad())?);
        rest = after;
    }
    String::from_utf8(bytes).map_err(|_| bad())
}

/// Says who this is. The session checks it against the connection itself.
fn greet(mut stream: UnixStream) -> io::Result<UnixStream> {
    let who = crate::release::hex(crate::place::me().to_string().as_bytes());
    stream.write_all(format!("\0AUTH EXTERNAL {who}\r\n").as_bytes())?;
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        line.extend(byte);
        if line.len() > 1024 {
            return Err(bad());
        }
    }
    if !line.starts_with(b"OK ") {
        return Err(bad());
    }
    stream.write_all(b"BEGIN\r\n")?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rich() -> Message {
        let menu = Value::Group(vec![
            Value::Int(-7),
            names(vec![
                ("label", text("Öffnen")),
                ("enabled", Value::Bool(false)),
            ]),
            Value::List("v".into(), vec![Value::Any(Box::new(Value::Byte(3)))]),
        ]);
        let mut message = Message::call(
            "org.example.Name",
            "/a/b",
            "org.example",
            "Do",
            vec![
                Value::Uint(9),
                menu,
                Value::List("s".into(), vec![]),
                Value::Path("/".into()),
            ],
        );
        message.serial = 77;
        message
    }

    #[test]
    fn a_message_comes_back_as_it_was() {
        let message = rich();
        let bytes = message.bytes();
        assert_eq!(Message::read(&mut &bytes[..]).unwrap(), message);
        let answer = Message {
            serial: 5,
            ..message.answer(vec![Value::Bool(true)])
        };
        assert_eq!(Message::read(&mut &answer.bytes()[..]).unwrap(), answer);
        assert_eq!(answer.answers, 77);
    }

    #[test]
    fn the_bytes_are_those_of_the_standard() {
        // `Hello`, as every client of the reference program sends it.
        let mut hello = Message::call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            vec![],
        );
        hello.serial = 1;
        let mut expected = b"l\x01\x00\x01\0\0\0\0\x01\0\0\0\x6d\0\0\0".to_vec();
        expected.extend(b"\x01\x01o\0\x15\0\0\0/org/freedesktop/DBus\0\0\0");
        expected.extend(b"\x02\x01s\0\x14\0\0\0org.freedesktop.DBus\0\0\0\0");
        expected.extend(b"\x03\x01s\0\x05\0\0\0Hello\0\0\0");
        expected.extend(b"\x06\x01s\0\x14\0\0\0org.freedesktop.DBus\0\0\0\0");
        assert_eq!(hello.bytes(), expected);
    }

    #[test]
    fn a_broken_message_is_refused_and_never_read_beyond_its_end() {
        let bytes = rich().bytes();
        for end in 0..bytes.len() {
            assert!(Message::read(&mut &bytes[..end]).is_err(), "{end}");
        }
        for at in 0..bytes.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut changed = bytes.clone();
                changed[at] = value;
                let _ = Message::read(&mut &changed[..]);
            }
        }
        assert!(first_type(&"a".repeat(100), 0).is_err());
        assert!(first_type("(s", 0).is_err());
    }

    #[test]
    fn an_address_is_read_with_its_escapes() {
        assert_eq!(unescaped("/tmp/a%20b").unwrap(), "/tmp/a b");
        assert!(unescaped("%2").is_err());
        assert!(open("tcp:host=a").is_err());
    }
}
