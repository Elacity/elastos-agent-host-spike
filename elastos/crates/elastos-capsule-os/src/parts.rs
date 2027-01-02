//! The loader of an app: the app itself checks the parts it brought.
//!
//! The maker signed one record with the app. It names every part and the SHA-256
//! of its content. Before the first part runs, the app reads that record in its
//! own program, checks the signature, and compares everything that came along by
//! name and content. One part that is missing, added, there twice or changed
//! stops all of them. After that the app asks Home to run exactly the bytes that
//! it checked. Home makes the same check on its side; neither relies on the other.
//!
//! [`Bus::run_part`](crate::Bus::run_part) and
//! [`Home::run_part`](crate::v3::Home::run_part) do this by themselves. An app
//! that calls the interface `elastos:modules` with its own hands uses [`Parts`].
//! An app without parts has none of this in its program.

use std::cell::OnceCell;

use crate::signed::{sha256, Key};
use crate::HostError;

/// The section of a program that holds its record, and what the signature is for.
const RECORD: &str = "elastos.module.v1";
const RECORD_MAX: usize = 8 * 1024;
const PARTS_MAX: usize = 32;
const NAME_MAX: usize = 128;

/// What Home hands an app of itself: `modules.inputs`.
pub struct Brought {
    /// The app's own signed program.
    pub program: Vec<u8>,
    /// Each part's name and content.
    pub files: Vec<(String, Vec<u8>)>,
    /// The makers that this Home takes the app from.
    pub makers: Vec<String>,
}

/// The parts of an app after its loader has checked them. There is no other way
/// to get one.
#[derive(Debug)]
pub struct Parts(Vec<(String, Vec<u8>)>);

impl Parts {
    /// Exactly the parts that the signed record names, or why there are none.
    pub fn checked(brought: Brought) -> Result<Self, String> {
        let Brought {
            program,
            files,
            makers,
        } = brought;
        let (section, record) = record_in(&program)?;
        if makers.is_empty() {
            return Err("empty trusted creator set".into());
        }
        let makers = makers.iter().map(|maker| Some((maker, Key::named(maker)?)));
        let makers = makers
            .collect::<Option<Vec<_>>>()
            .ok_or("noncanonical trusted creator")?;
        let record = Record::read(record)?;
        let maker = makers.iter().find(|(name, _)| *name == record.maker);
        let (_, key) = maker.ok_or("untrusted creator")?;

        // The maker signed the record without its last field.
        let said = sha256(&[RECORD.as_bytes(), &[0], record.signed, b"}"]);
        if !key.signed(&record.signature, &said) {
            return Err("bad signature".into());
        }
        // The record is about this program: all of it but the record's own section.
        if sha256(&[&program[..section.start], &program[section.end..]]) != record.program {
            return Err("module hash mismatch".into());
        }

        let mut found = vec![false; record.parts.len()];
        for (name, content) in &files {
            let at = record.parts.iter().position(|(part, _)| part == name);
            let at = at.ok_or_else(|| about("extra dependency", name))?;
            if std::mem::replace(&mut found[at], true) {
                return Err(about("duplicate supplied dependency", name));
            }
            if sha256(&[content]) != record.parts[at].1 {
                return Err(about("dependency hash mismatch", name));
            }
        }
        match found.iter().position(|found| !found) {
            Some(at) => Err(about("missing dependency", record.parts[at].0)),
            None => Ok(Self(files)),
        }
    }

    /// The content of the part with this name.
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        let part = self.iter().find(|(part, _)| *part == name);
        part.map(|(_, content)| content)
    }

    /// Every part: its name and its content.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let parts = self.0.iter();
        parts.map(|(name, content)| (name.as_str(), content.as_slice()))
    }
}

/// The parts of one run. It asks Home for them before the first one runs, checks
/// them once, and keeps what it found, a refusal too.
#[derive(Default)]
pub struct Loader(OnceCell<Result<Parts, String>>);

impl Loader {
    /// The checked content of one part. When Home does not hand the parts over,
    /// nothing is known of them, and the next call asks again.
    pub fn part<E: From<HostError>>(
        &self,
        name: &str,
        inputs: impl FnOnce() -> Result<Brought, E>,
    ) -> Result<Vec<u8>, E> {
        let checked = match self.0.get() {
            Some(checked) => checked,
            None => {
                let brought = inputs()?;
                self.0.get_or_init(|| Parts::checked(brought))
            }
        };
        match checked {
            Ok(parts) => parts.get(name).map(<[u8]>::to_vec).ok_or_else(|| {
                HostError::NotFound(format!("the app has no part named {name}")).into()
            }),
            Err(why) => Err(HostError::Denied(why.clone()).into()),
        }
    }
}

/// A refusal and the part it is about. A name that Home made up is only shown.
fn about(what: &str, name: &str) -> String {
    let shown = |sign: char| match sign {
        ' '..='~' => sign,
        _ => '?',
    };
    let name: String = name.chars().take(NAME_MAX).map(shown).collect();
    format!("{what}: {name}")
}

/// A number as WebAssembly writes it, at most five bytes, and what follows it.
fn number(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let mut sum = 0u64;
    for (at, byte) in bytes.iter().take(5).enumerate() {
        sum |= u64::from(byte & 0x7f) << (7 * at);
        if byte & 0x80 == 0 {
            let sum = u32::try_from(sum).ok()?;
            return Some((sum as usize, &bytes[at + 1..]));
        }
    }
    None
}

/// The one section of `program` that holds the record: where it lies, and the
/// record in it.
fn record_in(program: &[u8]) -> Result<(std::ops::Range<usize>, &[u8]), &'static str> {
    let broken = "module is not wasm";
    if program.len() < 8 || !program.starts_with(b"\0asm") {
        return Err(broken);
    }
    let (mut left, mut found) = (&program[8..], None);
    while let Some((kind, rest)) = left.split_first() {
        let start = program.len() - left.len();
        let (size, rest) = number(rest).ok_or(broken)?;
        let (body, rest) = rest.split_at_checked(size).ok_or(broken)?;
        left = rest;
        if *kind != 0 {
            continue;
        }
        let (size, body) = number(body).ok_or(broken)?;
        let (name, content) = body.split_at_checked(size).ok_or(broken)?;
        if name == RECORD.as_bytes() {
            let section = start..program.len() - left.len();
            if found.replace((section, content)).is_some() {
                return Err("duplicate elastos.module.v1 custom section");
            }
        }
    }
    found.ok_or("missing module record section")
}

/// The signed record. It has one spelling, so whatever is not spelled that way is
/// refused.
struct Record<'a> {
    maker: &'a str,
    program: [u8; 32],
    parts: Vec<(&'a str, [u8; 32])>,
    signature: [u8; 64],
    /// The bytes before `,"signature":`.
    signed: &'a [u8],
}

impl<'a> Record<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, &'static str> {
        const REFUSED: &str = "record refused";
        if bytes.len() > RECORD_MAX {
            return Err("oversize record");
        }
        let all = std::str::from_utf8(bytes).map_err(|_| REFUSED)?;
        let mut left = Left(all);
        let mut head = || {
            left.says("{\"creator_did\":\"")?;
            let maker = left.until_quote()?;
            left.says("\",\"dependencies\":[")?;
            Some(maker)
        };
        let maker = head().ok_or(REFUSED)?;
        let mut parts: Vec<(&str, _)> = Vec::new();
        while left.says("]").is_none() {
            if parts.len() == PARTS_MAX {
                return Err("too many dependencies");
            }
            let mut part = || {
                if !parts.is_empty() {
                    left.says(",")?;
                }
                left.says("{\"name\":\"")?;
                let name = left.name()?;
                left.says("\",\"sha256\":\"")?;
                let content = left.hex()?;
                left.says("\"}")?;
                Some((name, content))
            };
            let part = part().ok_or(REFUSED)?;
            if parts.iter().any(|(name, _)| *name == part.0) {
                return Err("duplicate dependency");
            }
            parts.push(part);
        }
        let mut tail = || {
            left.says(",\"module_sha256\":\"")?;
            let program = left.hex()?;
            left.says("\",\"name\":\"")?;
            left.name()?;
            left.says("\",\"schema\":\"elastos.module.v1\"")?;
            let signed = &bytes[..bytes.len() - left.0.len()];
            left.says(",\"signature\":\"")?;
            let signature = left.hex()?;
            left.says("\"}")?;
            left.0.is_empty().then_some(Self {
                maker,
                program,
                parts: std::mem::take(&mut parts),
                signature,
                signed,
            })
        };
        tail().ok_or(REFUSED)
    }
}

/// What is still to read of the record.
struct Left<'a>(&'a str);

impl<'a> Left<'a> {
    /// Go on when it says exactly `text` here.
    fn says(&mut self, text: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(text)?;
        Some(())
    }

    fn until_quote(&mut self) -> Option<&'a str> {
        let (text, _) = self.0.split_once('"')?;
        self.0 = &self.0[text.len()..];
        Some(text)
    }

    /// A name of letters, digits, dots, dashes and underlines.
    fn name(&mut self) -> Option<&'a str> {
        let name = self.until_quote()?;
        let known = |sign: u8| sign.is_ascii_alphanumeric() || matches!(sign, b'.' | b'-' | b'_');
        let fits = (1..=NAME_MAX).contains(&name.len()) && name.bytes().all(known);
        (fits && !name.starts_with('.') && !name.ends_with('.')).then_some(name)
    }

    fn hex<const N: usize>(&mut self) -> Option<[u8; N]> {
        let digit = |sign: u8| match sign {
            b'0'..=b'9' => Some(sign - b'0'),
            b'a'..=b'f' => Some(sign - b'a' + 10),
            _ => None,
        };
        let text = self.0.as_bytes().get(..2 * N)?;
        let mut out = [0; N];
        for (byte, pair) in out.iter_mut().zip(text.chunks_exact(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        // Those bytes were digits, so the text goes on at a letter of its own.
        self.0 = &self.0[2 * N..];
        Some(out)
    }
}

#[cfg(test)]
mod tests;
