//! Starts of an app as Home, or something that says it is Home, can hand them to
//! the app: right ones, and every way of being wrong that a record can show. The
//! loader of an app in Rust and the one of an app in C have to decide each as
//! Home does.

use ed25519_dalek::{Signer, SigningKey};
use elastos_module_record as record;
use record::ModuleDependency;

pub type Files = Vec<(String, Vec<u8>)>;

/// One start of an app: its program, the parts beside it, and whom Home trusts.
pub struct Start {
    pub what: String,
    pub program: Vec<u8>,
    pub files: Files,
    pub makers: Vec<String>,
}

pub struct App {
    /// The program before it was signed, and after it.
    pub module: Vec<u8>,
    pub program: Vec<u8>,
    pub files: Files,
    pub maker: String,
}

pub fn maker(seed: u8) -> (SigningKey, String) {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let did = record::encode_ed25519_did_key(key.verifying_key().as_bytes()).unwrap();
    (key, did)
}

fn section(name: &str, data: &[u8]) -> Vec<u8> {
    let number = |mut n: usize| {
        let mut out = Vec::new();
        while n > 127 {
            out.push(n as u8 | 128);
            n >>= 7;
        }
        out.push(n as u8);
        out
    };
    let body = [&number(name.len())[..], name.as_bytes(), data].concat();
    [&[0][..], &number(body.len()), &body].concat()
}

/// An app signed as `capsule build` signs one.
pub fn app(seed: u8, parts: &[(&str, Vec<u8>)]) -> App {
    let (key, maker) = maker(seed);
    let module = [b"\0asm\x0d\0\x01\0", &section("code", &[seed; 300])[..]].concat();
    let pins: Vec<_> = parts
        .iter()
        .map(|(name, bytes)| ModuleDependency { name, bytes })
        .collect();
    let payload = record::canonical_payload_for_module("app", &maker, &module, &pins).unwrap();
    let digest = record::domain_separated_digest(record::DOMAIN, &payload);
    let signature = key.sign(&digest).to_bytes();
    let signed =
        record::canonical_record_for_module("app", &maker, &module, &pins, &signature).unwrap();
    App {
        program: [&module[..], &section(record::SCHEMA, &signed)].concat(),
        module,
        files: parts
            .iter()
            .map(|(name, bytes)| (name.to_string(), bytes.clone()))
            .collect(),
        maker,
    }
}

/// Starts that are right, and every way of being wrong that a record can show.
pub fn starts() -> Vec<Start> {
    let mut all = Vec::new();
    for seed in 1..=8u8 {
        let words = vec![seed; 70 * usize::from(seed)];
        let app = app(seed, &[("words", words), ("sums-2", b"sums".to_vec())]);
        let (_, other) = maker(99);
        let mut start = |what: &str, program: &[u8], files: Files, makers: &[&String]| {
            all.push(Start {
                what: format!("{what}, app {seed}"),
                program: program.to_vec(),
                files,
                makers: makers.iter().map(|maker| maker.to_string()).collect(),
            });
        };
        let (program, files) = (&app.program[..], || app.files.clone());
        let turned = || app.files.iter().rev().cloned().collect::<Files>();
        start("as it was signed", program, files(), &[&app.maker]);
        start(
            "parts in another order",
            program,
            turned(),
            &[&other, &app.maker],
        );
        start(
            "a maker that Home does not trust",
            program,
            files(),
            &[&other],
        );
        start("no maker", program, files(), &[]);
        start(
            "an unreadable maker",
            program,
            files(),
            &[&"did:key:z6Mk".to_string()],
        );
        start(
            "a part is missing",
            program,
            vec![files().remove(0)],
            &[&app.maker],
        );
        start("no part came", program, vec![], &[&app.maker]);
        let more = |name: &str, bytes: &[u8]| {
            let mut files = files();
            files.push((name.into(), bytes.to_vec()));
            files
        };
        start("one more part", program, more("else", b"x"), &[&app.maker]);
        start("a part twice", program, more("words", b"x"), &[&app.maker]);
        let mut swapped = files();
        swapped[0].1 = files()[1].1.clone();
        swapped[1].1 = files()[0].1.clone();
        start("two parts changed places", program, swapped, &[&app.maker]);
        for at in [0, 33, 69] {
            let mut changed = files();
            changed[0].1[at] ^= 1;
            start("one bit of a part", program, changed, &[&app.maker]);
        }
        let mut long = files();
        long[1].1.push(0);
        start("a part with one more byte", program, long, &[&app.maker]);
        // One changed byte anywhere: in the program, the names, the digests, the signature.
        for at in 0..program.len() {
            if at % 3 == usize::from(seed) % 3 {
                let mut changed = program.to_vec();
                changed[at] ^= 1 << (seed % 8);
                start(&format!("byte {at}"), &changed, files(), &[&app.maker]);
            }
        }
        for size in [0, 4, 7, 8, 20, program.len() / 2, program.len() - 1] {
            start("a cut program", &program[..size], files(), &[&app.maker]);
        }
        let twice = [program, &section(record::SCHEMA, b"{}")[..]].concat();
        start("two records", &twice, files(), &[&app.maker]);
        let later = [program, &section("more", b"after")[..]].concat();
        start("a section after the record", &later, files(), &[&app.maker]);
        let huge = [&program[..8], &section(record::SCHEMA, &[b' '; 9000])[..]].concat();
        start("a record that is too large", &huge, files(), &[&app.maker]);
    }
    all.extend(weak_signatures());
    all
}

/// Signatures that a loose check takes and a strict one does not.
fn weak_signatures() -> Vec<Start> {
    let good = app(5, &[("words", b"part".to_vec())]);
    let start = |what: &str, program: Vec<u8>, maker: &str| Start {
        what: what.into(),
        program,
        files: good.files.clone(),
        makers: vec![maker.to_owned()],
    };
    let tail = good.program.len() - 130; // 128 signs of the signature, a quote and a bracket
    let with_signature = |signature: &[u8]| {
        let mut program = good.program.clone();
        program[tail..tail + 128].copy_from_slice(hex::encode(signature).as_bytes());
        program
    };
    let mut signature = hex::decode(&good.program[tail..tail + 128]).unwrap();
    assert_eq!(with_signature(&signature), good.program);
    // The same signature with the order of the curve added to its second half.
    let order = "edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010";
    let mut carry = 0;
    for (digit, add) in signature[32..].iter_mut().zip(hex::decode(order).unwrap()) {
        let sum = u16::from(*digit) + u16::from(add) + carry;
        *digit = sum as u8;
        carry = sum >> 8;
    }
    let mut out = vec![start(
        "a second spelling",
        with_signature(&signature),
        &good.maker,
    )];

    // A signature whose first half is no point of its own. Only the owner of the key can make it.
    let (key, _) = maker(5);
    let said = |maker: &str| {
        let pins = [ModuleDependency {
            name: "words",
            bytes: b"part",
        }];
        let payload =
            record::canonical_payload_for_module("app", &good.maker, &good.module, &pins).unwrap();
        let payload = String::from_utf8(payload).unwrap();
        let payload = payload.replace(&good.maker, maker);
        record::domain_separated_digest(record::DOMAIN, payload.as_bytes())
    };
    let own = key.verifying_key().to_bytes();
    let signature = loose_signature(&key, None, &own, &said(&good.maker));
    out.push(start(
        "a first half that is nobody's",
        with_signature(&signature),
        &good.maker,
    ));

    // Keys that Home takes for no maker. The first stands for no one: with it any first half that
    // has a secret signs any text. The second is the key of app 5 with a point of order 8 added; a
    // loose check takes about one in eight of its signatures.
    let of = |did: &str, signature: &[u8]| {
        let mut program = with_signature(signature);
        let here = |at: &[u8]| at == good.maker.as_bytes();
        let at = program.windows(did.len()).position(here).unwrap();
        program[at..at + did.len()].copy_from_slice(did.as_bytes());
        program
    };
    let nobody = "did:key:z6MkeXATEjyXENzBXBxgC5EHk2JE5aqd7qMGGtDpLUH1e2Sj";
    let mixed = "did:key:z6Mkknn9yrBjFNorwaSrCtdYZvMn9mVanPuRN3dZjf7oUiX4";
    for did in [nobody, mixed] {
        assert!(record::decode_canonical_ed25519_did_key(did).is_err());
        assert_eq!(did.len(), good.maker.len());
    }
    let mut one = [0; 64];
    one[..32].fill(0x66);
    one[0] = 0x58;
    one[32] = 1;
    out.push(start("nobody's key", of(nobody, &one), nobody));
    let owner = "5e2633dded6c08346e0bc215ad4e4279fa8d3d0bde911580dc0501ff2f725ceb";
    let owner = hex::decode(owner).unwrap().try_into().unwrap();
    for nonce in 101..=140 {
        let (nonce, _) = maker(nonce);
        let signature = loose_signature(&key, Some(&nonce), &owner, &said(mixed));
        out.push(start("a mixed key", of(mixed, &signature), mixed));
    }
    // Such a key among those that Home trusts is refused too.
    let mut among = start(
        "nobody's key beside a good one",
        good.program.clone(),
        nobody,
    );
    among.makers.push(good.maker.clone());
    out.push(among);
    out
}

/// A signature that adds up, with or without a secret behind its first half.
fn loose_signature(
    key: &SigningKey,
    nonce: Option<&SigningKey>,
    owner: &[u8; 32],
    said: &[u8; 32],
) -> Vec<u8> {
    use sha2::Digest;
    let mut nobody = [0; 32];
    nobody[0] = 1;
    let first = nonce.map_or(nobody, |nonce| nonce.verifying_key().to_bytes());
    let question = sha2::Sha512::digest([&first[..], owner, said].concat());
    let secret = key.to_scalar();
    let mut second = secret;
    second -= secret;
    for bit in (0..512).rev() {
        second += second;
        if question[bit / 8] >> (bit % 8) & 1 == 1 {
            second += secret;
        }
    }
    if let Some(nonce) = nonce {
        second += nonce.to_scalar();
    }
    [first, second.to_bytes()].concat()
}
