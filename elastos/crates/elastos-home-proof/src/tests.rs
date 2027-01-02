//! A right Home, and every way in which another one differs from it.

use std::io;

use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::json;

use super::*;

const PUBLISHER: &str = "did:key:zPublisher";
const MODULE: &str = "knows-its-home";
const PROGRAM: &str = "aa11";
/// The public name of the key made of 32 times 7.
const RELEASE_KEY: &str = "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z";

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn did(key: &SigningKey) -> String {
    let mut bytes = vec![0xed, 0x01];
    bytes.extend_from_slice(key.verifying_key().as_bytes());
    format!("did:key:z{}", bs58::encode(bytes).into_string())
}

fn sign(key: &SigningKey, domain: &str, payload: &[u8]) -> [u8; 64] {
    let digest = Sha256::new_with_prefix(domain).chain_update([0]);
    key.sign(&digest.chain_update(payload).finalize())
        .to_bytes()
}

fn enveloped(key: &SigningKey, domain: &str, payload: Value) -> Vec<u8> {
    let signature = sign(key, domain, &serde_json::to_vec(&payload).unwrap());
    serde_json::to_vec(&json!({
        "payload": payload, "signature": hex::encode(signature), "signer_did": did(key),
    }))
    .unwrap()
}

/// Everything that a Home says, and which key it says it with.
#[derive(Clone)]
struct Says {
    own: u8,
    /// Whose key signs the statement.
    by: u8,
    head: Vec<u8>,
    release: Vec<u8>,
    statement: Value,
}

impl Says {
    fn right(asked: [u8; 32], signer: u8) -> Self {
        let release = json!({
            "schema": "elastos.release/v1", "version": "3.1.0", "channel": "stable",
            "platforms": {
                "darwin-arm64": {"binary": {"sha256": "other"}},
                "linux-amd64": {
                    "binary": {"sha256": "static"},
                    "glibc": {"binary": {"sha256": PROGRAM}, "min_version": "2.35"},
                },
            },
        });
        let release = enveloped(&key(signer), "elastos.release.v1", release);
        let head = json!({
            "schema": "elastos.release.head/v1", "version": "3.1.0", "channel": "stable",
            "release_sha256": sha256(&release),
        });
        let head = enveloped(&key(signer), "elastos.release.head.v1", head);
        let statement = json!({
            "schema": SCHEMA, "challenge": hex::encode(asked),
            "home": hex::encode(key(1).verifying_key().as_bytes()),
            "publisher": PUBLISHER, "module": MODULE,
            "release_head": sha256(&head), "release": sha256(&release),
        });
        Self {
            own: 1,
            by: 1,
            head,
            release,
            statement,
        }
    }

    fn with(mut self, field: &str, value: Value) -> Self {
        self.statement[field] = value;
        self
    }

    /// Other files, and a statement that is about these.
    fn with_files(self, head: Vec<u8>, release: Vec<u8>) -> Self {
        let digests = [json!(sha256(&head)), json!(sha256(&release))];
        let [of_head, of_release] = digests;
        let says = Self {
            head,
            release,
            ..self
        };
        says.with("release_head", of_head)
            .with("release", of_release)
    }

    fn to(&self, door: &Door, running: fn() -> io::Result<String>) -> Result<(), Refusal> {
        let own_key = home(self.own);
        let statement = serde_json::to_vec(&self.statement).unwrap();
        let said = Said {
            own_key: &own_key,
            head: &self.head,
            release: &self.release,
            statement: &statement,
            signature: &sign(&key(self.by), DOMAIN, &statement),
        };
        door.check_program(&said, running)
    }
}

fn the_program() -> io::Result<String> {
    Ok(PROGRAM.into())
}

fn door() -> Door {
    Door::new(Expected {
        release_keys: &[RELEASE_KEY],
        publisher: PUBLISHER,
        module: MODULE,
    })
}

fn home(seed: u8) -> [u8; 32] {
    key(seed).verifying_key().to_bytes()
}

/// Falsifiers: let `lets_in` leave the mark behind, or `ask` keep the last one.
#[test]
fn the_right_home_starts_the_module_once_for_each_question() {
    assert_eq!(did(&key(7)), RELEASE_KEY);
    let door = door();
    // A Home that does not know the question never gets one.
    assert!(!door.lets_in(&home(1)));
    let says = Says::right(door.ask().unwrap(), 7);
    says.to(&door, the_program).unwrap();
    assert!(!door.lets_in(&home(2)), "another Home took the place");
    assert!(door.lets_in(&home(1)));
    assert!(!door.lets_in(&home(1)), "one answer is good for one start");
    // The same answer again, and an answer to the last question.
    assert_eq!(says.to(&door, the_program), Err(Refusal::NotFresh));
    door.ask().unwrap();
    assert_eq!(says.to(&door, the_program), Err(Refusal::NotFresh));
    // A new question ends what an answer before it allowed.
    Says::right(door.ask().unwrap(), 7)
        .to(&door, the_program)
        .unwrap();
    door.ask().unwrap();
    assert!(!door.lets_in(&home(1)));
}

/// Falsifiers, each alone: leave out one comparison in `statement`, `release` or
/// `names`.
#[test]
fn a_home_that_says_anything_else_is_refused_and_the_question_stays_open() {
    use Refusal::{NoRelease, NotFresh, OtherProgram, OtherRelease, ProgramUnread};
    let door = door();
    let asked = door.ask().unwrap();
    let right = Says::right(asked, 7);
    let other = Says::right(asked, 8);
    let refused = |says: Says, why: Refusal| {
        assert_eq!(says.to(&door, the_program), Err(why));
        assert!(!door.lets_in(&home(1)) && !door.lets_in(&home(2)));
    };
    let none = Value::Null;
    let without = Says {
        head: vec![],
        release: vec![],
        ..right.clone()
    };
    refused(
        without
            .with("release_head", none.clone())
            .with("release", none),
        NoRelease,
    );
    // Somebody else's release, and a head of one with the envelope of another.
    refused(other.clone(), OtherRelease);
    let mixed = Says {
        release: other.release.clone(),
        ..right.clone()
    };
    refused(
        mixed.with("release", json!(sha256(&other.release))),
        OtherRelease,
    );
    // A changed release under the old signature.
    let text = String::from_utf8(right.release.clone()).unwrap();
    let changed = text.replace("static", PROGRAM).into_bytes();
    let changed = Says {
        release: changed.clone(),
        ..right.clone()
    }
    .with("release", json!(sha256(&changed)));
    refused(changed, OtherRelease);
    // Two files of the right key that are not of one release.
    let mut later: Value = serde_json::from_slice(&right.release).unwrap();
    later["payload"]["notes"] = json!("later");
    let payload = later["payload"].clone();
    let later_release = enveloped(&key(7), "elastos.release.v1", payload);
    let mixed = right.clone();
    refused(
        mixed.with_files(right.head.clone(), later_release),
        OtherRelease,
    );
    // Somebody writes both files anew and names the right key as their signer.
    let named = |file: &[u8]| {
        let mut file: Value = serde_json::from_slice(file).unwrap();
        file["signer_did"] = json!(RELEASE_KEY);
        serde_json::to_vec(&file).unwrap()
    };
    let release = named(&other.release);
    let mut head: Value = serde_json::from_slice(&other.head).unwrap();
    head["payload"]["release_sha256"] = json!(sha256(&release));
    let head = named(&serde_json::to_vec(&head).unwrap());
    refused(right.clone().with_files(head, release), OtherRelease);
    // Files that the statement is not about.
    let swapped = Says {
        head: other.head,
        ..right.clone()
    };
    refused(swapped, NotFresh);
    for (field, value) in [
        ("challenge", json!(hex::encode([0; 32]))),
        ("home", json!(hex::encode(home(2)))),
        ("publisher", json!("did:key:zSomebody")),
        ("module", json!("another")),
        ("schema", json!("elastos.connection-module.home/v2")),
        ("release", Value::Null),
        ("release_head", Value::Null),
        ("more", json!(1)),
    ] {
        refused(right.clone().with(field, value), NotFresh);
    }
    // Another Home signs what this one said.
    refused(
        Says {
            own: 2,
            by: 2,
            ..right.clone()
        },
        NotFresh,
    );
    // Somebody who does not have the key of this Home.
    refused(
        Says {
            by: 2,
            ..right.clone()
        },
        NotFresh,
    );
    let running = |program: fn() -> io::Result<String>| right.to(&door, program);
    assert_eq!(running(|| Ok("bb22".into())), Err(OtherProgram));
    assert_eq!(running(|| Err(io::Error::other("no"))), Err(ProgramUnread));
    assert!(!door.lets_in(&home(1)));
    // None of this has used the question up.
    right.to(&door, the_program).unwrap();
    assert!(door.lets_in(&home(1)));
}

/// Falsifier: hash the file's name, or only its first part.
#[test]
fn the_program_that_runs_is_read_whole() {
    let whole = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert_eq!(program::digest().unwrap(), sha256(&whole));
}

/// Falsifier: read the table before its first two numbers are known.
#[test]
fn a_table_of_another_form_says_nothing() {
    let (own, signature, text) = ([1u8; 32], [2u8; 64], b"text");
    let table = |size: usize, version: u32, length: usize| Home {
        size: size as u32,
        version,
        own_key: own.as_ptr(),
        head: std::ptr::null(),
        head_length: 0,
        release: std::ptr::null(),
        release_length: 0,
        statement: text.as_ptr(),
        statement_length: length,
        signature: signature.as_ptr(),
    };
    let whole = size_of::<Home>();
    // SAFETY: each table lives through its call, and a length that is not true is
    // refused before anything is read.
    let read = |home: &Home| unsafe { Said::read(home) }.map(|said| said.statement.to_vec());
    assert_eq!(read(&table(whole, 1, 4)).as_deref(), Some(&text[..]));
    for other in [
        table(whole + 8, 1, 4),
        table(whole, 2, 4),
        table(whole, 1, LONGEST + 1),
    ] {
        assert_eq!(read(&other), None);
    }
    let nothing = Home {
        head_length: 4,
        ..table(whole, 1, 4)
    };
    assert_eq!(read(&nothing), None);
}
