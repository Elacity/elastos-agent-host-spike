//! The check of a signed release, by the same rules as `scripts/install.sh`.
//! A test there runs both over the same releases. The program that this check
//! admits then checks the release once more before it writes anything.

use std::collections::BTreeMap;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::de::{Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Who made Home, and where its releases stand. Part of the download, so the
/// system's own check of the download covers it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Maker {
    pub maintainer_did: String,
    pub publisher_gateway: String,
}

/// JSON in which every name appears once, with its names in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Plain(serde_json::Value),
    List(Vec<Json>),
    Map(BTreeMap<String, Json>),
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
                Ok(Json::Plain(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
                Ok(Json::Plain(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Json, E> {
                Ok(Json::Plain(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Json, E> {
                // The publisher signs whole numbers only, and two programs can
                // write the same fraction differently.
                Err(E::custom("a fraction in signed data"))
            }
            fn visit_str<E>(self, v: &str) -> Result<Json, E> {
                Ok(Json::Plain(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Plain(serde_json::Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut all: A) -> Result<Json, A::Error> {
                let mut list = Vec::new();
                while let Some(one) = all.next_element()? {
                    list.push(one);
                }
                Ok(Json::List(list))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut all: A) -> Result<Json, A::Error> {
                let mut map = BTreeMap::new();
                while let Some((name, value)) = all.next_entry::<String, Json>()? {
                    if map.insert(name, value).is_some() {
                        return Err(A::Error::custom("a name appears twice"));
                    }
                }
                Ok(Json::Map(map))
            }
        }
        from.deserialize_any(Any)
    }
}

impl Json {
    fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Map(map) => map.get(name),
            _ => None,
        }
    }

    fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Json::Plain(value) => value.as_str(),
            _ => None,
        }
    }

    /// The bytes that the publisher signs: names in order, no spaces.
    fn signed_form(&self, out: &mut String) {
        let quoted = |text: &str| serde_json::Value::from(text).to_string();
        match self {
            Json::Plain(value) => out.push_str(&value.to_string()),
            Json::List(list) => {
                out.push('[');
                for (at, one) in list.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    one.signed_form(out);
                }
                out.push(']');
            }
            Json::Map(map) => {
                out.push('{');
                for (at, (name, one)) in map.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    out.push_str(&quoted(name));
                    out.push(':');
                    one.signed_form(out);
                }
                out.push('}');
            }
        }
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    (digits.len().is_multiple_of(2) && digits.iter().all(u8::is_ascii_hexdigit)).then(|| {
        digits
            .chunks(2)
            .map(|two| u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap())
            .collect()
    })
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `did:key:z6Mk…`: base58 of the two bytes for Ed25519 and the 32 of the key.
fn key_of(did: &str) -> Option<VerifyingKey> {
    const LETTERS: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let text = did.strip_prefix("did:key:z")?;
    if text.is_empty() || text.len() > 64 || text.starts_with('1') {
        return None;
    }
    let mut bytes = [0_u8; 34];
    for letter in text.bytes() {
        let mut carry = LETTERS.iter().position(|known| *known == letter)?;
        for byte in bytes.iter_mut().rev() {
            carry += usize::from(*byte) * 58;
            *byte = (carry & 0xff) as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return None;
        }
    }
    let key: &[u8; 32] = bytes.strip_prefix(&[0xed, 0x01])?.try_into().ok()?;
    VerifyingKey::from_bytes(key).ok()
}

/// The payload of an envelope that this maker signed for this purpose.
fn admit(bytes: &[u8], domain: &str, maker: &str) -> Result<Json, String> {
    let envelope: Json = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if envelope.text("signer_did") != Some(maker) {
        return Err("signed by somebody else".into());
    }
    let payload = envelope
        .get("payload")
        .filter(|payload| matches!(payload, Json::Map(_)))
        .ok_or("no payload")?;
    if payload.get("signer_did").is_some() && payload.text("signer_did") != Some(maker) {
        return Err("the payload names another signer".into());
    }
    let signature = envelope
        .text("signature")
        .filter(|text| text.len() == 128)
        .and_then(unhex)
        .and_then(|bytes| Signature::from_slice(&bytes).ok())
        .ok_or("no signature")?;
    let mut form = String::new();
    payload.signed_form(&mut form);
    let digest = Sha256::new()
        .chain_update(domain)
        .chain_update([0])
        .chain_update(form)
        .finalize();
    key_of(maker)
        .ok_or("the maker's key cannot be read")?
        .verify_strict(&digest, &signature)
        .map_err(|_| "the signature does not match")?;
    Ok(payload.clone())
}

fn is_version(text: &str) -> bool {
    let number = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    let (text, build) = text.split_once('+').unwrap_or((text, "ok"));
    let (core, stage) = match text.split_once('-') {
        Some((core, stage)) => (core, Some(stage)),
        None => (text, None),
    };
    let core: Vec<_> = core.split('.').collect();
    let letters = |part: &str| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    core.len() == 3
        && core.into_iter().all(number)
        && build.split('.').all(letters)
        && stage.is_none_or(|stage| {
            stage.split_once('.').is_some_and(|(name, count)| {
                ["alpha", "beta", "rc"].contains(&name) && number(count)
            })
        })
}

/// What to get for this computer, after both signatures were checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub channel: String,
    pub signer: String,
    /// Of Home's program for this computer.
    pub sha256: String,
    pub size: Option<u64>,
    /// Of `install.sh`, which names how Home finds its updates later.
    pub installer_sha256: String,
}

pub fn admit_release(
    head: &[u8],
    release: &[u8],
    maker: &str,
    platform: &str,
) -> Result<Release, String> {
    admit_for(head, release, maker, platform, None).map(|(release, _)| release)
}

// Like system_has_glibc in install.sh. The system can report extra patch numbers.
fn glibc_version(text: &str, patches: bool) -> Option<(u32, u32)> {
    let mut parts = text.split('.');
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (major, minor) = (parts.next()?, parts.next()?);
    if !digits(major) || !digits(minor) || !parts.all(|part| patches && digits(part)) {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Return the signed descriptor and the corresponding artifact suffix together.
pub fn admit_for(
    head: &[u8],
    release: &[u8],
    maker: &str,
    platform: &str,
    system: Option<&str>,
) -> Result<(Release, &'static str), String> {
    let head = admit(head, "elastos.release.head.v1", maker)?;
    let release_payload = admit(release, "elastos.release.v1", maker)?;
    let sha = |json: &Json, name: &str| {
        json.text(name)
            .filter(|text| text.len() == 64 && unhex(text).is_some())
            .filter(|text| !text.bytes().any(|b| b.is_ascii_uppercase()))
            .map(str::to_owned)
    };
    if head.text("schema") != Some("elastos.release.head/v1")
        || release_payload.text("schema") != Some("elastos.release/v1")
    {
        return Err("an unknown kind of release".into());
    }
    if sha(&head, "release_sha256") != Some(hex(&Sha256::digest(release))) {
        return Err("the release is not the one that its head names".into());
    }
    let both = |name: &str| {
        head.text(name)
            .filter(|text| !text.is_empty() && release_payload.text(name) == Some(text))
            .map(str::to_owned)
            .ok_or(format!("the {name} differs"))
    };
    let (version, channel) = (both("version")?, both("channel")?);
    if !is_version(&version) {
        return Err("the version cannot be read".into());
    }
    if !["stable", "canary", "jetson-test"].contains(&channel.as_str()) {
        return Err("an unknown channel".into());
    }
    let entry = release_payload
        .get("platforms")
        .and_then(|all| all.get(platform))
        .ok_or("NOT_FOR_THIS_COMPUTER")?;
    let own = system.and_then(|own| glibc_version(own.strip_prefix("glibc ")?, true));
    let second = entry.get("glibc").filter(|other| {
        let minimum = other
            .text("min_version")
            .and_then(|text| glibc_version(text, false));
        platform.ends_with("-linux") && own.zip(minimum).is_some_and(|(own, needed)| own >= needed)
    });
    let descriptor = |entry: &Json| -> Result<_, String> {
        let program = entry
            .get("binary")
            .filter(|program| program.text("cid").is_some_and(|cid| !cid.is_empty()))
            .ok_or("NOT_FOR_THIS_COMPUTER")?;
        let digest = sha(program, "sha256").ok_or("no checksum")?;
        let size = match program.get("size") {
            None => None,
            Some(Json::Plain(size)) if size.is_u64() => size.as_u64(),
            Some(_) => return Err("the size cannot be read".into()),
        };
        Ok((digest, size))
    };
    let base = descriptor(entry)?;
    let ((sha256, size), suffix) = match second {
        Some(other) => (descriptor(other)?, "-glibc"),
        None => (base, ""),
    };
    Ok((
        Release {
            sha256,
            size,
            installer_sha256: sha(&release_payload, "installer_sha256").unwrap_or_default(),
            signer: maker.to_owned(),
            version,
            channel,
        },
        suffix,
    ))
}

/// The release's name for this computer.
pub fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-darwin"),
        ("linux", "x86_64") => Some("x86_64-linux"),
        ("linux", "aarch64") => Some("aarch64-linux"),
        _ => None,
    }
}

/// A value that the publisher stamped into its signed `install.sh`:
/// `NAME="${ELASTOS_NAME:-value}"`. Not stamped means empty.
pub fn stamp(installer: &str, name: &str) -> String {
    let start = format!("{name}=\"${{ELASTOS_{name}:-");
    installer
        .lines()
        .find_map(|line| line.strip_prefix(&start)?.strip_suffix("}\""))
        .filter(|value| *value != format!("__{name}__"))
        .filter(|value| !value.contains(['"', '$', '`', '\\', '}']))
        .unwrap_or_default()
        .to_owned()
}

/// The same `sources.json` that the installer writes.
pub fn sources(
    release: &Release,
    gateway: &str,
    installer: &str,
    program: &str,
) -> serde_json::Value {
    let channel: String = release
        .channel
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let maker = &hex(&Sha256::digest(&release.signer))[..32];
    serde_json::json!({
        "schema": "elastos.trusted-sources/v1",
        "default_source": "default",
        "sources": [{
            "name": "default",
            "publisher_dids": [release.signer],
            "channel": channel,
            "discovery_uri": format!("elastos://source/{channel}/{maker}"),
            "connect_ticket": stamp(installer, "SOURCE_CONNECT_TICKET"),
            "publisher_node_id": stamp(installer, "PUBLISHER_NODE_ID"),
            "ipns_name": stamp(installer, "IPNS_NAME"),
            "gateways": [gateway],
            "install_path": program,
            "installed_version": release.version,
            "head_cid": stamp(installer, "HEAD_CID"),
        }],
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{json, Value};
    use std::path::Path;
    use std::process::{Command, Stdio};

    pub fn maker_key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    pub fn did(key: &SigningKey) -> String {
        const LETTERS: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        let mut digits = vec![0_u8];
        for byte in [&[0xed, 0x01], &key.verifying_key().to_bytes()[..]].concat() {
            let mut carry = usize::from(byte);
            for digit in &mut digits {
                carry += usize::from(*digit) << 8;
                *digit = (carry % 58) as u8;
                carry /= 58;
            }
            while carry > 0 {
                digits.push((carry % 58) as u8);
                carry /= 58;
            }
        }
        let text: Vec<u8> = digits
            .iter()
            .rev()
            .map(|digit| LETTERS[usize::from(*digit)])
            .collect();
        format!("did:key:z{}", String::from_utf8(text).unwrap())
    }

    pub fn sealed(payload: &Value, domain: &str, key: &SigningKey) -> Vec<u8> {
        let ordered: Json = serde_json::from_value(payload.clone()).unwrap();
        let mut form = String::new();
        ordered.signed_form(&mut form);
        let digest = Sha256::digest([domain.as_bytes(), &[0], form.as_bytes()].concat());
        let signature = hex(&key.sign(&digest).to_bytes());
        serde_json::to_vec_pretty(
            &json!({"payload": payload, "signature": signature, "signer_did": did(key)}),
        )
        .unwrap()
    }

    pub fn payload(program: &[u8], installer: &[u8]) -> Value {
        json!({"schema": "elastos.release/v1", "version": "3.1.0", "channel": "stable",
            "changes": ["Tür \u{1F511} \"quoted\" \\ and \u{7f}\n", "plain"], "released_at": 1_800_000_000,
            "installer_sha256": hex(&Sha256::digest(installer)),
            "platforms": {platform().unwrap(): {"binary": {
                "cid": "bafy", "sha256": hex(&Sha256::digest(program)), "size": program.len()}}}})
    }

    pub fn head_for(release: &[u8]) -> Value {
        json!({"schema": "elastos.release.head/v1", "version": "3.1.0", "channel": "stable",
            "latest_release_cid": "bafy", "release_sha256": hex(&Sha256::digest(release))})
    }

    /// The rules of the installer itself: its own two checks, cut out of the script.
    fn installer_accepts(head: &[u8], release: &[u8], maker: &str) -> bool {
        let script = include_str!("../../../../scripts/install.sh");
        let part = |name: &str| {
            let start = format!("<<'{name}'\n");
            let from = script.find(&start).unwrap() + start.len();
            let rest = &script[from..];
            rest[..rest.find(&format!("\n{name}\n")).unwrap()].to_owned()
        };
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let (head, release) = (file("head", head), file("release", release));
        let run = |code: &str, args: &[&Path]| {
            Command::new("python3")
                .args(["-I", "-c", code])
                .args(args)
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let signed = part("PY_ED25519");
        run(
            &signed,
            &[
                &head,
                Path::new("elastos.release.head.v1"),
                Path::new(maker),
            ],
        ) && run(
            &signed,
            &[&release, Path::new("elastos.release.v1"), Path::new(maker)],
        ) && run(&part("PY_RELEASE_IDENTITY"), &[&head, &release])
    }

    #[test]
    fn the_icon_and_the_installer_accept_and_refuse_the_same_releases() {
        let (key, other) = (maker_key(), SigningKey::from_bytes(&[8; 32]));
        let maker = did(&key);
        let good = payload(b"program", b"installer");
        let whole = |payload: &Value, change: &dyn Fn(&mut Value)| {
            let release = sealed(payload, "elastos.release.v1", &key);
            let mut head = head_for(&release);
            change(&mut head);
            (sealed(&head, "elastos.release.head.v1", &key), release)
        };
        let both = |head: &[u8], release: &[u8]| {
            let mine = admit_release(head, release, &maker, platform().unwrap());
            assert_eq!(
                mine.is_ok(),
                installer_accepts(head, release, &maker),
                "{mine:?}"
            );
            mine
        };
        let (head, release) = whole(&good, &|_| {});
        let admitted = both(&head, &release).unwrap();
        assert_eq!(
            (admitted.version.as_str(), admitted.size),
            ("3.1.0", Some(7))
        );

        // Somebody else's key, the other envelope's purpose, a changed byte.
        let foreign = sealed(&good, "elastos.release.v1", &other);
        both(&head, &foreign).unwrap_err();
        let head_of = |release: &[u8]| sealed(&head_for(release), "elastos.release.head.v1", &key);
        both(&head_of(&foreign), &foreign).unwrap_err();
        let wrong = sealed(&good, "elastos.release.head.v1", &key);
        both(&head_of(&wrong), &wrong).unwrap_err();
        let text = String::from_utf8(release.clone()).unwrap();
        for (from, to) in [
            ("\"bafy\"", "\"bafz\""),
            ("\"3.1.0\"", "\"3.1.1\""),
            ("\"signature\": \"", "\"signature\": \"0"),
            (
                "\"channel\": \"stable\"",
                "\"channel\": \"stable\", \"channel\": \"stable\"",
            ),
        ] {
            let changed = text.replacen(from, to, 1);
            assert_ne!(changed, text);
            both(&head_of(changed.as_bytes()), changed.as_bytes()).unwrap_err();
        }
        // The head names other bytes, another version, another channel.
        for (name, value) in [
            ("release_sha256", "0".repeat(64)),
            ("version", "3.1.1".into()),
            ("channel", "canary".into()),
            ("schema", "elastos.release/v1".into()),
        ] {
            let (head, release) = whole(&good, &|head| head[name] = value.clone().into());
            both(&head, &release).unwrap_err();
        }
        for (version, ok) in [
            ("3.1.0-rc.1", true),
            ("3.1.0-beta.0+build.7", true),
            ("3.1", false),
            ("03.1.0", false),
            ("3.1.0-dev.1", false),
            ("3.1.0-rc.01", false),
            ("3.1.0+", false),
        ] {
            let mut changed = good.clone();
            changed["version"] = version.into();
            let (head, release) = whole(&changed, &|head| head["version"] = version.into());
            assert_eq!(both(&head, &release).is_ok(), ok, "{version}");
        }
    }

    #[test]
    fn the_icon_selects_the_matching_linux_program() {
        let key = maker_key();
        for platform in ["aarch64-linux", "x86_64-linux"] {
            let mut data = payload(b"static", b"installer");
            let mut entry = data["platforms"][super::platform().unwrap()].clone();
            let other = hex(&Sha256::digest(b"dynamic"));
            entry["glibc"] = json!({"min_version": "2.35", "binary": {
                "cid": "second", "sha256": other, "size": 7
            }});
            data["platforms"] = json!({(platform): entry});
            let signed = sealed(&data, "elastos.release.v1", &key);
            let head = sealed(&head_for(&signed), "elastos.release.head.v1", &key);
            for (own, available) in [
                ("glibc 2.35", true),
                ("glibc 2.36.1", true),
                ("glibc 3.0", true),
                ("glibc 2.9", false),
                ("glibc 2.34", false),
                ("glibc 2.35.x", false),
                ("musl 2.40", false),
                ("", false),
            ] {
                let (chosen, suffix) =
                    admit_for(&head, &signed, &did(&key), platform, Some(own)).unwrap();
                if available {
                    assert_eq!(suffix, "-glibc");
                    assert_eq!(chosen.sha256, other);
                    assert_eq!(chosen.size, Some(7));
                } else {
                    assert_eq!(suffix, "");
                    assert_eq!(chosen.sha256, hex(&Sha256::digest(b"static")));
                    assert_eq!(chosen.size, Some(6));
                }
            }
        }
    }

    #[test]
    fn a_release_names_this_computer_or_it_is_not_for_it() {
        let key = maker_key();
        let release = sealed(&payload(b"p", b"i"), "elastos.release.v1", &key);
        let head = sealed(&head_for(&release), "elastos.release.head.v1", &key);
        let refused = admit_release(&head, &release, &did(&key), "x86_64-windows");
        assert_eq!(refused.unwrap_err(), "NOT_FOR_THIS_COMPUTER");
    }

    #[test]
    fn sources_are_what_the_installer_writes() {
        let script = include_str!("../../../../scripts/install.sh");
        for name in [
            "HEAD_CID",
            "SOURCE_CONNECT_TICKET",
            "PUBLISHER_NODE_ID",
            "IPNS_NAME",
        ] {
            assert_eq!(stamp(script, name), "", "an unstamped {name} is empty");
            let stamped = script.replace(&format!(":-__{name}__}}\""), ":-abc-1.2_3}\"");
            assert_eq!(stamp(&stamped, name), "abc-1.2_3");
        }
        assert_eq!(
            stamp("IPNS_NAME=\"${ELASTOS_IPNS_NAME:-$(id)}\"", "IPNS_NAME"),
            ""
        );
        let release = Release {
            version: "3.1.0".into(),
            channel: "stable".into(),
            signer: did(&maker_key()),
            sha256: String::new(),
            size: None,
            installer_sha256: String::new(),
        };
        let stamped = script
            .replace(":-__SOURCE_CONNECT_TICKET__}", ":-ticket}")
            .replace(":-__PUBLISHER_NODE_ID__}", ":-node}");
        let mine = sources(
            &release,
            "https://maker.example",
            &stamped,
            "/home/me/elastos",
        );
        let start = script
            .find("import json\nimport os\nimport hashlib")
            .unwrap();
        let writer = &script[start..start + script[start..].find("\nPY\n").unwrap()];
        let file = tempfile::NamedTempFile::new().unwrap();
        let done = Command::new("python3")
            .args(["-c", writer])
            .env("PUBLISHER_DID", &release.signer)
            .env("PUBLISHER_GATEWAY", "https://maker.example")
            .env("INSTALLED_VERSION", "3.1.0")
            .env("INSTALLED_HEAD_CID", "")
            .env("INSTALLED_CHANNEL", "stable")
            .env("INSTALLED_BINARY_PATH", "/home/me/elastos")
            .env("SOURCE_CONNECT_TICKET", "ticket")
            .env("PUBLISHER_NODE_ID", "node")
            .env("IPNS_NAME", "")
            .env("SOURCES_PATH", file.path())
            .status()
            .unwrap();
        assert!(done.success());
        let theirs: Value = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(mine, theirs);
    }
}
