//! What the maker of a system signed about it, and when a computer takes it.
//!
//! A system is one file: a read-only disk (squashfs), filled up to a whole
//! block, then [`MARK`], the length of the statement as four bytes, and the
//! statement. The same bytes stand in the part of the disk that holds a system,
//! so a system carries its own statement with it.

use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{self, Read};

pub const DOMAIN: &str = "elastos.fixed-host.image.v1";
pub const SCHEMA: &str = "elastos.fixed-host.image/v1";
pub const MARK: &[u8; 8] = b"ELASTOS1";
const BLOCK: u64 = 4096;
const LONGEST: usize = 64 * 1024;

/// Three numbers. A test version has more than that and is not for the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    pub fn read(text: &str) -> Result<Self, String> {
        let wrong = || format!("{text:?} is not a version such as 3.0.0");
        let mut numbers = [0; 3];
        let mut parts = text.split('.');
        for number in &mut numbers {
            let part = parts.next().ok_or_else(wrong)?;
            *number = part.parse().map_err(|_| wrong())?;
            if number.to_string() != part {
                return Err(wrong());
            }
        }
        match parts.next() {
            None => Ok(Self(numbers)),
            Some(_) => Err(wrong()),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// The makers that this computer trusts: the name and the key of each.
#[derive(Clone, Debug)]
pub struct Trust(Vec<(String, VerifyingKey)>);

impl Trust {
    /// From `{"<name>": "<key as 64 hex digits>"}`.
    pub fn read(value: &Value) -> Result<Self, String> {
        let rows = value.as_object().ok_or("the list of makers is missing")?;
        let mut keys = Vec::new();
        for (name, key) in rows {
            let key = key
                .as_str()
                .and_then(|text| hex::decode(text).ok())
                .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
                .and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok())
                .filter(|key| !key.is_weak())
                .ok_or_else(|| format!("the key of {name} cannot be read"))?;
            keys.push((name.clone(), key));
        }
        if keys.is_empty() {
            return Err("the list of makers is empty".into());
        }
        Ok(Self(keys))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub version: Version,
    /// `aarch64` or `x86_64`.
    pub machine: String,
    /// The bytes before [`MARK`], and their SHA-256.
    pub size: u64,
    pub sha256: [u8; 32],
    /// The oldest version that can still read people's files after this one has
    /// used them.
    pub back_to: Version,
}

impl Statement {
    /// Check the signature first and read the words after it.
    pub fn check(envelope: &[u8], trust: &Trust) -> Result<Self, String> {
        let envelope: Value =
            serde_json::from_slice(envelope).map_err(|_| "its statement cannot be read")?;
        let signer = envelope["signer_did"].as_str().unwrap_or_default();
        let (_, key) = trust
            .0
            .iter()
            .find(|(name, _)| name == signer)
            .ok_or("it does not come from a maker that this computer trusts")?;
        let payload = &envelope["payload"];
        let signature = envelope["signature"]
            .as_str()
            .and_then(|text| hex::decode(text).ok())
            .and_then(|bytes| Signature::from_slice(&bytes).ok())
            .ok_or("it is not signed")?;
        let mut digest = Sha256::new();
        digest.update(DOMAIN);
        digest.update(b"\0");
        digest.update(payload.to_string());
        key.verify_strict(&digest.finalize(), &signature)
            .map_err(|_| "its signature is wrong")?;
        Self::words(payload).ok_or_else(|| "its statement is not complete".into())
    }

    fn words(payload: &Value) -> Option<Self> {
        let text = |name: &str| payload[name].as_str();
        if text("schema") != Some(SCHEMA) {
            return None;
        }
        Some(Self {
            version: Version::read(text("version")?).ok()?,
            machine: text("machine")?.to_owned(),
            size: payload["size"].as_u64().filter(|size| size % BLOCK == 0)?,
            sha256: hex::decode(text("sha256")?).ok()?.try_into().ok()?,
            back_to: Version::read(text("back_to")?).ok()?,
        })
    }
}

/// The length of the read-only disk, from its own first bytes.
pub fn disk_size(first: &[u8; 96]) -> Result<u64, String> {
    if &first[..4] != b"hsqs" {
        return Err("it holds no system".into());
    }
    let used = u64::from_le_bytes(first[40..48].try_into().unwrap_or_default());
    used.checked_next_multiple_of(BLOCK)
        .filter(|size| *size > 0)
        .ok_or_else(|| "it holds no system".into())
}

/// Read a whole system once, front to back: hand every piece to `each`, then
/// check the statement behind it. `each` runs before anybody knows whether the
/// bytes are good, so it may only copy them to a place that nothing starts.
pub fn read_system(
    from: &mut impl Read,
    trust: &Trust,
    room: u64,
    mut each: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<Statement, String> {
    let copy = |error: io::Error| format!("it could not be copied: {error}");
    let mut first = [0; 96];
    from.read_exact(&mut first).map_err(cut)?;
    let size = disk_size(&first)?;
    if size.saturating_add(BLOCK + LONGEST as u64) > room {
        return Err("it is too large for this computer".into());
    }
    let mut digest = Sha256::new();
    digest.update(first);
    each(&first).map_err(copy)?;
    let mut left = size - first.len() as u64;
    let mut piece = vec![0; 1 << 20];
    while left > 0 {
        let part = &mut piece[..left.min(1 << 20) as usize];
        from.read_exact(part).map_err(cut)?;
        digest.update(&*part);
        each(part).map_err(copy)?;
        left -= part.len() as u64;
    }
    let (head, words) = words(from)?;
    let statement = Statement::check(&words, trust)?;
    if statement.size != size || statement.sha256[..] != digest.finalize()[..] {
        return Err("it is not what its maker signed".into());
    }
    each(&head).map_err(copy)?;
    each(&words).map_err(copy)?;
    Ok(statement)
}

/// The statement of a system that this computer checked when it was copied.
/// Reads only the statement, not the whole system.
#[cfg(any(target_os = "linux", test))]
pub fn stated(from: &mut (impl Read + io::Seek), trust: &Trust) -> Result<Statement, String> {
    let odd = |error: io::Error| format!("it cannot be read: {error}");
    let mut first = [0; 96];
    from.read_exact(&mut first).map_err(odd)?;
    let size = disk_size(&first)?;
    from.seek(io::SeekFrom::Start(size)).map_err(odd)?;
    let statement = Statement::check(&words(from)?.1, trust)?;
    if statement.size != size {
        return Err("it is not what its maker signed".into());
    }
    Ok(statement)
}

/// The mark, the length and the statement behind a system.
fn words(from: &mut impl Read) -> Result<([u8; 12], Vec<u8>), String> {
    let mut head = [0; 12];
    from.read_exact(&mut head).map_err(cut)?;
    let length = u32::from_le_bytes([head[8], head[9], head[10], head[11]]) as usize;
    if &head[..8] != MARK || length > LONGEST {
        return Err("it has no statement of its maker".into());
    }
    let mut words = vec![0; length];
    from.read_exact(&mut words).map_err(cut)?;
    Ok((head, words))
}

fn cut(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => "it is not complete".to_owned(),
        _ => format!("it cannot be read: {error}"),
    }
}

/// Whether the computer that runs `now` may take `new`.
#[cfg(any(target_os = "linux", test))]
pub fn may_update(now: &Statement, new: &Statement) -> Result<(), String> {
    if new.machine != now.machine {
        return Err("it is for another kind of computer".into());
    }
    if new.version <= now.version {
        return Err(format!(
            "it is version {}, and this computer already runs version {}",
            new.version, now.version
        ));
    }
    if new.back_to > now.version {
        return Err(format!(
            "version {} keeps your files in a way that version {} cannot read, so there would be no way back",
            new.version, now.version
        ));
    }
    Ok(())
}

/// Whether the computer that runs `now` may start `earlier` again.
#[cfg(any(target_os = "linux", test))]
pub fn may_go_back(now: &Statement, earlier: &Statement) -> Result<(), String> {
    if earlier.version < now.back_to {
        return Err(format!(
            "version {} cannot read what version {} has written",
            earlier.version, now.version
        ));
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    const MAKER: &str = "did:key:maker";

    fn trust(key: &SigningKey) -> Trust {
        Trust::read(&json!({ MAKER: hex::encode(key.verifying_key().to_bytes()) })).unwrap()
    }

    /// A system of `blocks` blocks as a maker makes it.
    fn system(key: &SigningKey, blocks: u64, edit: impl Fn(&mut Value)) -> Vec<u8> {
        let mut disk = vec![7; (blocks * BLOCK) as usize];
        disk[..4].copy_from_slice(b"hsqs");
        disk[40..48].copy_from_slice(&(blocks * BLOCK - 5).to_le_bytes());
        let mut payload = json!({
            "schema": SCHEMA, "version": "3.0.1", "machine": "aarch64", "back_to": "3.0.0",
            "size": disk.len(), "sha256": hex::encode(Sha256::digest(&disk)),
        });
        edit(&mut payload);
        let mut digest = Sha256::new();
        digest.update(DOMAIN);
        digest.update(b"\0");
        digest.update(payload.to_string());
        let words = json!({
            "payload": payload, "signer_did": MAKER,
            "signature": hex::encode(key.sign(&digest.finalize()).to_bytes()),
        })
        .to_string();
        disk.extend_from_slice(MARK);
        disk.extend_from_slice(&(words.len() as u32).to_le_bytes());
        disk.extend_from_slice(words.as_bytes());
        disk
    }

    fn read(bytes: &[u8], trust: &Trust) -> Result<(Statement, Vec<u8>), String> {
        let mut copy = Vec::new();
        read_system(&mut &bytes[..], trust, 1 << 30, |part| {
            copy.extend_from_slice(part);
            Ok(())
        })
        .map(|statement| (statement, copy))
    }

    #[test]
    fn a_signed_system_is_read_and_copied_whole() {
        let key = SigningKey::from_bytes(&[3; 32]);
        for blocks in [1, 2, 300] {
            let bytes = system(&key, blocks, |_| ());
            let (statement, copy) = read(&bytes, &trust(&key)).unwrap();
            assert_eq!(copy, bytes, "the copy carries the statement too");
            assert_eq!(statement.version.to_string(), "3.0.1");
            assert_eq!(statement.size, blocks * BLOCK);
            let again = stated(&mut io::Cursor::new(&bytes), &trust(&key));
            assert_eq!(again, Ok(statement), "its own words are found again");
        }
        // In the disk's own part other bytes follow. They do not matter.
        let mut longer = system(&key, 2, |_| ());
        longer.resize(1 << 16, 9);
        assert!(read(&longer, &trust(&key)).is_ok());
    }

    #[test]
    fn a_system_that_its_maker_did_not_sign_is_refused() {
        let (key, other) = (
            SigningKey::from_bytes(&[3; 32]),
            SigningKey::from_bytes(&[4; 32]),
        );
        let good = system(&key, 2, |_| ());
        let refused = |bytes: &[u8]| read(bytes, &trust(&key)).unwrap_err();
        // One byte anywhere: in the disk, in the mark, in the statement.
        for at in [100, 5000, 8191, 8192, 8193, 8210, 8300, good.len() - 3] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            refused(&bad);
        }
        for length in [0, 95, 4096, 8192, 8200, good.len() - 1] {
            assert_eq!(refused(&good[..length]), "it is not complete");
        }
        assert_eq!(
            refused(&system(&other, 2, |_| ())),
            "its signature is wrong"
        );
        let nobody = Trust::read(&json!({
            "did:key:else": hex::encode(key.verifying_key().to_bytes())
        }));
        assert!(read(&good, &nobody.unwrap())
            .unwrap_err()
            .contains("trusts"));
        assert!(refused(&[0; 9000]).contains("no system"));
    }

    #[test]
    fn a_statement_with_a_missing_or_odd_word_is_refused() {
        let key = SigningKey::from_bytes(&[3; 32]);
        for (name, value) in [
            ("schema", json!("other/v1")),
            ("version", json!("3.0")),
            ("version", json!("3.0.1-rc.1")),
            ("version", json!("03.0.1")),
            ("back_to", Value::Null),
            ("machine", Value::Null),
            ("size", json!(8191)),
            ("sha256", json!("00")),
        ] {
            let bytes = system(&key, 2, |payload| payload[name] = value.clone());
            assert_eq!(
                read(&bytes, &trust(&key)).unwrap_err(),
                "its statement is not complete",
                "{name}"
            );
        }
        for (name, value) in [("size", json!(4096)), ("sha256", json!("00".repeat(32)))] {
            let bytes = system(&key, 2, |payload| payload[name] = value.clone());
            assert_eq!(
                read(&bytes, &trust(&key)).unwrap_err(),
                "it is not what its maker signed"
            );
        }
    }

    #[test]
    fn a_system_that_does_not_fit_is_refused_before_anything_is_copied() {
        let key = SigningKey::from_bytes(&[3; 32]);
        let bytes = system(&key, 2, |_| ());
        let refusal = read_system(&mut &bytes[..], &trust(&key), 8192, |_| {
            panic!("copied before the size was known")
        });
        assert!(refusal.unwrap_err().contains("too large"));
    }

    fn statement(version: &str, back_to: &str) -> Statement {
        Statement {
            version: Version::read(version).unwrap(),
            machine: "aarch64".into(),
            size: 4096,
            sha256: [0; 32],
            back_to: Version::read(back_to).unwrap(),
        }
    }

    #[test]
    fn an_update_is_newer_for_this_computer_and_leaves_a_way_back() {
        let now = statement("3.0.9", "3.0.0");
        assert_eq!(may_update(&now, &statement("3.0.10", "3.0.0")), Ok(()));
        assert_eq!(may_update(&now, &statement("3.1.0", "3.0.9")), Ok(()));
        for older in ["3.0.9", "3.0.8", "2.9.9"] {
            let refusal = may_update(&now, &statement(older, "2.0.0")).unwrap_err();
            assert!(refusal.contains("already runs version 3.0.9"), "{refusal}");
        }
        let refusal = may_update(&now, &statement("4.0.0", "4.0.0")).unwrap_err();
        assert!(refusal.contains("no way back"), "{refusal}");
        let mut other = statement("3.1.0", "3.0.0");
        other.machine = "x86_64".into();
        assert!(may_update(&now, &other)
            .unwrap_err()
            .contains("another kind"));
    }

    #[test]
    fn the_way_back_ends_where_files_could_not_be_read() {
        let earlier = statement("3.0.0", "3.0.0");
        assert_eq!(may_go_back(&statement("3.1.0", "3.0.0"), &earlier), Ok(()));
        let refusal = may_go_back(&statement("3.2.0", "3.1.0"), &earlier).unwrap_err();
        assert!(refusal.contains("cannot read"), "{refusal}");
        // Forward again after a way back.
        assert_eq!(may_go_back(&earlier, &statement("3.1.0", "3.0.0")), Ok(()));
    }

    #[test]
    fn a_weak_or_broken_key_is_never_trusted() {
        for value in [
            json!({}),
            json!([]),
            json!({ "a": "00" }),
            json!({ "a": 1 }),
            json!({ "a": format!("01{}", "00".repeat(31)) }),
        ] {
            assert!(Trust::read(&value).is_err(), "{value}");
        }
    }
}
