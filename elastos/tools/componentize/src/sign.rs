//! Build-time signer for `elastos.module.v1`.
//!
//! The private key is 32 bytes in a file, raw or as one line of hex. The signature covers the canonical
//! payload from `elastos-module-record`, and the record is appended as a WASM
//! custom section after that hash is taken.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use ed25519_dalek::{Signer, SigningKey};
use elastos_module_record::{
    canonical_payload_for_module, canonical_record_for_module, domain_separated_digest,
    encode_ed25519_did_key, module_record_sections, split_module_record, ModuleDependency,
    ModuleRecordError, SCHEMA,
};
use wasm_encoder::{CustomSection, Section};
use zeroize::Zeroize;

pub(crate) struct SecretSeed {
    bytes: [u8; 32],
}

impl SecretSeed {
    pub(crate) fn new(bytes: [u8; 32]) -> Self {
        Self { bytes }
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    pub(crate) fn wipe(&mut self) {
        self.bytes.zeroize();
    }
}

impl Drop for SecretSeed {
    fn drop(&mut self) {
        self.wipe();
    }
}

#[cfg(all(any(unix, windows), not(elastos_unsupported_os_check)))]
fn open_seed_file(path: &Path) -> anyhow::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    // Check the handle we read, even when the caller already checked the path.
    let refused = || anyhow::anyhow!("choose a regular signing key file");
    let file = options.open(path).map_err(|_| refused())?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        anyhow::ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            refused()
        );
    }
    anyhow::ensure!(meta.is_file(), refused());
    Ok(file)
}

#[cfg(any(elastos_unsupported_os_check, not(any(unix, windows))))]
fn open_seed_file(_: &Path) -> anyhow::Result<File> {
    anyhow::bail!("this platform cannot open signing keys without following links")
}

pub(crate) fn read_seed_file(path: &Path) -> anyhow::Result<SecretSeed> {
    let mut file = open_seed_file(path)?;
    let mut buf = [0u8; 67];
    let result = read_exact_seed(&mut file, &mut buf);
    buf.zeroize();
    result
}

/// The 32 key bytes, or the same bytes as 64 hex letters on one line, which
/// is how `elastos keys` stores a key. One key then signs the app's parts and
/// its bundle.
fn read_exact_seed(file: &mut File, buf: &mut [u8; 67]) -> anyhow::Result<SecretSeed> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let read = file.read(&mut buf[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    let mut seed = SecretSeed::new([0u8; 32]);
    if filled == 32 {
        seed.bytes.copy_from_slice(&buf[..32]);
        return Ok(seed);
    }
    let line = buf[..filled].trim_ascii_end();
    let wrong = || anyhow::anyhow!("signing key file must be 32 bytes");
    anyhow::ensure!(line.len() == 64 && filled < buf.len(), wrong());
    let digit = |letter: u8| char::from(letter).to_digit(16).ok_or_else(wrong);
    for (byte, pair) in seed.bytes.iter_mut().zip(line.chunks_exact(2)) {
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Ok(seed)
}

#[derive(Debug)]
pub(crate) enum SignFailure {
    Record(ModuleRecordError),
    SectionMismatch,
}

impl core::fmt::Display for SignFailure {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Record(error) => write!(formatter, "{error}"),
            Self::SectionMismatch => {
                formatter.write_str("module record section did not round-trip")
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct SignedWasm {
    pub wasm: Vec<u8>,
    pub record: Vec<u8>,
}

/// Sign `module_bytes`. The hash is those bytes; the section is appended after.
pub(crate) fn sign_record(
    seed: &[u8; 32],
    name: &str,
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
) -> Result<Vec<u8>, ModuleRecordError> {
    let mut local = *seed;
    let signing_key = SigningKey::from_bytes(&local);
    local.zeroize();
    let did = encode_ed25519_did_key(signing_key.verifying_key().as_bytes())?;
    let payload = canonical_payload_for_module(name, &did, module_bytes, dependencies)?;
    let digest = domain_separated_digest(elastos_module_record::DOMAIN, &payload);
    let signature = signing_key.sign(&digest);
    let record = canonical_record_for_module(
        name,
        &did,
        module_bytes,
        dependencies,
        &signature.to_bytes(),
    )?;
    drop(signing_key);
    Ok(record)
}

pub(crate) fn sign_validated_wasm(
    seed: &[u8; 32],
    name: &str,
    module_bytes: &[u8],
    dependencies: &[ModuleDependency<'_>],
) -> Result<SignedWasm, SignFailure> {
    if module_record_sections(module_bytes).map_err(SignFailure::Record)? != 0 {
        return Err(SignFailure::Record(
            ModuleRecordError::DuplicateRecordSection,
        ));
    }
    let record =
        sign_record(seed, name, module_bytes, dependencies).map_err(SignFailure::Record)?;
    let mut wasm = module_bytes.to_vec();
    let section = CustomSection {
        name: SCHEMA.into(),
        data: record.clone().into(),
    };
    section.append_to(&mut wasm);
    let (stripped, embedded) = split_module_record(&wasm).map_err(SignFailure::Record)?;
    if stripped != module_bytes || embedded != record.as_slice() {
        return Err(SignFailure::SectionMismatch);
    }
    Ok(SignedWasm { wasm, record })
}

#[cfg(all(test, any(unix, windows), not(elastos_unsupported_os_check)))]
pub(super) fn seed_dir() -> impl AsRef<Path> {
    use std::hash::BuildHasher;
    struct SeedDir(std::path::PathBuf);
    impl AsRef<Path> for SeedDir {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for SeedDir {
        fn drop(&mut self) {
            let result = std::fs::remove_dir_all(&self.0);
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }
    let id = std::hash::RandomState::new().hash_one(std::process::id());
    let path = std::env::temp_dir().join(format!("elastos-seed-{id:x}"));
    std::fs::create_dir(&path).unwrap();
    SeedDir(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    use elastos_module_record::{
        canonical_payload_bytes, canonical_record_bytes, content_sha256, encode_lower_hex,
        verify_module_record, verify_signed_wasm, DependencyPin, ModuleRecordError,
        VerifiedModuleRecord, MAX_DEPENDENCIES,
    };

    fn creator(seed: u8) -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let did = encode_ed25519_did_key(key.verifying_key().as_bytes()).unwrap();
        (key, did)
    }

    fn sign_with(
        key: &SigningKey,
        name: &str,
        module: &[u8],
        dependencies: &[ModuleDependency<'_>],
    ) -> Vec<u8> {
        let seed = key.to_bytes();
        sign_record(&seed, name, module, dependencies).unwrap()
    }

    fn listed<'a>(left: &'a [u8], right: &'a [u8]) -> [ModuleDependency<'a>; 2] {
        [
            ModuleDependency {
                name: "left",
                bytes: left,
            },
            ModuleDependency {
                name: "right",
                bytes: right,
            },
        ]
    }

    fn refusal(result: Result<VerifiedModuleRecord, ModuleRecordError>, words: &str) {
        match result {
            Ok(_) => panic!("expected {words}"),
            Err(error) => assert_eq!(error.to_string(), words, "expected {words}"),
        }
    }

    fn sample() -> (SigningKey, String, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let (key, did) = creator(7);
        let module = b"\0asm\x01\0\0\0module-body".to_vec();
        let left = b"left-bytes".to_vec();
        let right = b"right-bytes".to_vec();
        let record = sign_with(&key, "demo", &module, &listed(&left, &right));
        (key, did, record, module, left, right)
    }

    fn rewrite(record: &[u8], field: &str, value: &str) -> Vec<u8> {
        let mut parsed: serde_json::Value = serde_json::from_slice(record).unwrap();
        parsed[field] = serde_json::Value::String(value.to_owned());
        serde_json::to_vec(&parsed).unwrap()
    }

    fn parsed_string(record: &[u8], field: &str) -> String {
        let parsed: serde_json::Value = serde_json::from_slice(record).unwrap();
        parsed[field].as_str().unwrap().to_owned()
    }

    fn digest(bytes: &[u8]) -> [u8; 32] {
        content_sha256(bytes)
    }

    #[test]
    fn module_record_refuses_changed_byte_and_changed_dependency_list() {
        accepts_a_signed_record();
        accepts_a_module_with_no_dependencies();
        accepts_the_dependency_cap();
        refuses_a_changed_module_byte();
        refuses_changed_dependency_lists();
        refuses_tampered_metadata_and_digest();
        refuses_a_forged_signature_and_wrong_domain();
        refuses_untrusted_and_empty_creators();
        signer_refuses_bad_inputs();
    }

    fn accepts_a_signed_record() {
        let (key, did, record, module, left, right) = sample();
        let parsed: serde_json::Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(serde_json::to_vec(&parsed).unwrap(), record);
        assert_eq!(parsed["schema"], SCHEMA);
        assert_eq!(parsed["name"], "demo");
        assert_eq!(parsed["creator_did"], did);
        assert_eq!(parsed["module_sha256"], encode_lower_hex(&digest(&module)));
        assert_eq!(parsed["dependencies"][0]["name"], "left");
        assert_eq!(
            parsed["dependencies"][0]["sha256"],
            encode_lower_hex(&digest(&left))
        );
        assert_eq!(parsed["dependencies"][1]["name"], "right");
        let payload = payload_without_signature(&record);
        let again = canonical_payload_bytes(
            "demo",
            &did,
            parsed["module_sha256"].as_str().unwrap(),
            &[
                DependencyPin {
                    name: "left",
                    sha256: parsed["dependencies"][0]["sha256"].as_str().unwrap(),
                },
                DependencyPin {
                    name: "right",
                    sha256: parsed["dependencies"][1]["sha256"].as_str().unwrap(),
                },
            ],
        )
        .unwrap();
        assert_eq!(again, payload);
        let signature = key.sign(&domain_separated_digest(
            elastos_module_record::DOMAIN,
            &payload,
        ));
        assert_eq!(parsed["signature"], encode_lower_hex(&signature.to_bytes()));
        let verified = verify_module_record(&record, &module, &listed(&left, &right), &[&did])
            .expect("signed record verifies");
        assert_eq!(verified.name, "demo");
        assert_eq!(verified.creator_did, did);
        assert_eq!(verified.module_sha256, digest(&module));
        assert_eq!(verified.dependencies[0].name, "left");
        assert_eq!(verified.dependencies[0].sha256, digest(&left));
        assert_eq!(verified.dependencies[1].sha256, digest(&right));
    }

    fn payload_without_signature(record: &[u8]) -> Vec<u8> {
        let mut parsed: serde_json::Value = serde_json::from_slice(record).unwrap();
        parsed.as_object_mut().unwrap().remove("signature");
        serde_json::to_vec(&parsed).unwrap()
    }

    fn accepts_a_module_with_no_dependencies() {
        let (key, did) = creator(7);
        let module = b"";
        let record = sign_with(&key, "demo", module, &[]);
        let verified = verify_module_record(&record, module, &[], &[&did]).unwrap();
        assert_eq!(verified.module_sha256, digest(module));
        assert!(verified.dependencies.is_empty());
    }

    fn accepts_the_dependency_cap() {
        let (key, did) = creator(7);
        let module = b"m";
        let body = b"d";
        let names: Vec<String> = (0..MAX_DEPENDENCIES)
            .map(|index| format!("d{index}"))
            .collect();
        let dependencies: Vec<ModuleDependency<'_>> = names
            .iter()
            .map(|name| ModuleDependency { name, bytes: body })
            .collect();
        let record = sign_with(&key, "demo", module, &dependencies);
        verify_module_record(&record, module, &dependencies, &[&did]).unwrap();
    }

    fn refuses_a_changed_module_byte() {
        let (_key, did, record, module, left, right) = sample();
        let mut first = module.clone();
        first[0] ^= 0x01;
        refusal(
            verify_module_record(&record, &first, &listed(&left, &right), &[&did]),
            "module hash mismatch",
        );
        let mut middle = module;
        let index = middle.len() / 2;
        middle[index] ^= 0x01;
        refusal(
            verify_module_record(&record, &middle, &listed(&left, &right), &[&did]),
            "module hash mismatch",
        );
    }

    fn refuses_changed_dependency_lists() {
        let (_key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let extra = b"extra";
        let added = [
            ModuleDependency {
                name: "left",
                bytes: left.as_slice(),
            },
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
            ModuleDependency {
                name: "extra",
                bytes: extra,
            },
        ];
        refusal(
            verify_module_record(&record, &module, &added, &trust),
            "dependency list mismatch",
        );
        let removed = [ModuleDependency {
            name: "left",
            bytes: left.as_slice(),
        }];
        refusal(
            verify_module_record(&record, &module, &removed, &trust),
            "dependency list mismatch",
        );
        let reordered = [
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
            ModuleDependency {
                name: "left",
                bytes: left.as_slice(),
            },
        ];
        refusal(
            verify_module_record(&record, &module, &reordered, &trust),
            "dependency list mismatch",
        );
        let mut altered = left.clone();
        altered[0] ^= 0x01;
        let altered_list = [
            ModuleDependency {
                name: "left",
                bytes: altered.as_slice(),
            },
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
        ];
        refusal(
            verify_module_record(&record, &module, &altered_list, &trust),
            "dependency list mismatch",
        );
        let renamed = [
            ModuleDependency {
                name: "left2",
                bytes: left.as_slice(),
            },
            ModuleDependency {
                name: "right",
                bytes: right.as_slice(),
            },
        ];
        refusal(
            verify_module_record(&record, &module, &renamed, &trust),
            "dependency list mismatch",
        );
        let mut parsed: serde_json::Value = serde_json::from_slice(&record).unwrap();
        let list = parsed["dependencies"].as_array_mut().unwrap();
        list.swap(0, 1);
        let swapped = serde_json::to_vec(&parsed).unwrap();
        refusal(
            verify_module_record(&swapped, &module, &reordered, &trust),
            "bad signature",
        );
    }

    fn refuses_tampered_metadata_and_digest() {
        let (_key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let deps = listed(&left, &right);
        refusal(
            verify_module_record(&rewrite(&record, "name", "demo2"), &module, &deps, &trust),
            "bad signature",
        );
        let (_, other_did) = creator(8);
        refusal(
            verify_module_record(
                &rewrite(&record, "creator_did", &other_did),
                &module,
                &deps,
                &[&did, &other_did],
            ),
            "bad signature",
        );
        let mut renamed: serde_json::Value = serde_json::from_slice(&record).unwrap();
        renamed["dependencies"][0]["name"] = "left2".into();
        refusal(
            verify_module_record(
                &serde_json::to_vec(&renamed).unwrap(),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let hash = parsed_string(&record, "module_sha256");
        let mut flipped = hash.into_bytes();
        flipped[0] = if flipped[0] == b'a' { b'b' } else { b'a' };
        let flipped = String::from_utf8(flipped).unwrap();
        refusal(
            verify_module_record(
                &rewrite(&record, "module_sha256", &flipped),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let mut parsed: serde_json::Value = serde_json::from_slice(&record).unwrap();
        let dep_hash = parsed["dependencies"][0]["sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut dep_flipped = dep_hash.into_bytes();
        dep_flipped[1] = if dep_flipped[1] == b'a' { b'c' } else { b'a' };
        parsed["dependencies"][0]["sha256"] =
            serde_json::Value::String(String::from_utf8(dep_flipped).unwrap());
        refusal(
            verify_module_record(
                &serde_json::to_vec(&parsed).unwrap(),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
    }

    fn refuses_a_forged_signature_and_wrong_domain() {
        let (key, did, record, module, left, right) = sample();
        let trust = [did.as_str()];
        let deps = listed(&left, &right);
        let signature = parsed_string(&record, "signature");
        let mut raw = hex_decode(&signature);
        raw[0] ^= 0x01;
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &encode_lower_hex(&raw)),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let payload = payload_without_signature(&record);
        let wrong = key.sign(&domain_separated_digest("elastos.module.v2", &payload));
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &encode_lower_hex(&wrong.to_bytes())),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let (other, _) = creator(9);
        let forged = other.sign(&domain_separated_digest(
            elastos_module_record::DOMAIN,
            &payload,
        ));
        refusal(
            verify_module_record(
                &rewrite(&record, "signature", &encode_lower_hex(&forged.to_bytes())),
                &module,
                &deps,
                &trust,
            ),
            "bad signature",
        );
        let bad_did = did.replacen('M', "L", 1);
        refusal(
            verify_module_record(
                &rewrite(&record, "creator_did", &bad_did),
                &module,
                &deps,
                &trust,
            ),
            "noncanonical creator did",
        );
    }

    fn refuses_untrusted_and_empty_creators() {
        let (_key, did, module_record, module, left, right) = sample();
        let deps = listed(&left, &right);
        let (other_key, other_did) = creator(9);
        let foreign = sign_with(&other_key, "demo", &module, &deps);
        refusal(
            verify_module_record(&foreign, &module, &deps, &[&did]),
            "untrusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[]),
            "empty trusted creator set",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[&did, " "]),
            "blank trusted creator",
        );
        let spaced = format!(" {did}");
        refusal(
            verify_module_record(&module_record, &module, &deps, &[spaced.as_str()]),
            "blank trusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[""]),
            "blank trusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[&did, "did:key:not-a-key"]),
            "noncanonical trusted creator",
        );
        refusal(
            verify_module_record(&module_record, &module, &deps, &[other_did.as_str()]),
            "untrusted creator",
        );
    }

    fn signer_refuses_bad_inputs() {
        let (key, _) = creator(7);
        let module = b"m";
        let err = sign_record(&key.to_bytes(), "", module, &[]).unwrap_err();
        assert_eq!(err.to_string(), "bad name");
        let err = sign_record(
            &key.to_bytes(),
            "demo",
            module,
            &[
                ModuleDependency {
                    name: "left",
                    bytes: b"a",
                },
                ModuleDependency {
                    name: "left",
                    bytes: b"b",
                },
            ],
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "duplicate dependency");
        let names: Vec<String> = (0..=MAX_DEPENDENCIES)
            .map(|index| format!("n{index}"))
            .collect();
        let dependencies: Vec<ModuleDependency<'_>> = names
            .iter()
            .map(|name| ModuleDependency { name, bytes: b"d" })
            .collect();
        let err = sign_record(&key.to_bytes(), "demo", module, &dependencies).unwrap_err();
        assert_eq!(err.to_string(), "too many dependencies");
    }

    fn hex_decode(text: &str) -> Vec<u8> {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len() / 2);
        let mut index = 0;
        while index < bytes.len() {
            let high = hex_value(bytes[index]);
            let low = hex_value(bytes[index + 1]);
            out.push((high << 4) | low);
            index += 2;
        }
        out
    }

    fn hex_value(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("lowercase hex"),
        }
    }

    #[test]
    fn signed_component_verifies_and_a_changed_byte_is_refused_by_name() {
        let (key, did) = creator(7);
        let core = b"\0asm\x01\0\0\0";
        let component = super::super::encode::componentize_core(core, None).unwrap();
        let dep = b"left-bytes".to_vec();
        let deps = [ModuleDependency {
            name: "left",
            bytes: dep.as_slice(),
        }];
        let signed = sign_validated_wasm(&key.to_bytes(), "demo", &component, &deps).unwrap();
        let (module, record) = split_module_record(&signed.wasm).unwrap();
        assert_eq!(module, component);
        assert_eq!(record, signed.record.as_slice());
        let record = record.to_vec();
        verify_module_record(&record, &module, &deps, &[&did]).unwrap();
        verify_signed_wasm(&signed.wasm, &deps, &[&did]).unwrap();

        let mut flipped_module = module.clone();
        flipped_module[8] ^= 0x01;
        refusal(
            verify_module_record(&record, &flipped_module, &deps, &[&did]),
            "module hash mismatch",
        );

        let mut altered = dep.clone();
        altered[0] ^= 0x01;
        let altered_deps = [ModuleDependency {
            name: "left",
            bytes: altered.as_slice(),
        }];
        refusal(
            verify_module_record(&record, &module, &altered_deps, &[&did]),
            "dependency list mismatch",
        );

        let mut metadata = record.clone();
        let name_at = metadata
            .windows(6)
            .position(|window| window == b"\"demo\"")
            .unwrap();
        metadata[name_at + 4] = b'p';
        refusal(
            verify_module_record(&metadata, &module, &deps, &[&did]),
            "bad signature",
        );

        let marker = b"\"signature\":\"";
        let signature_at = record
            .windows(marker.len())
            .position(|window| window == marker)
            .unwrap()
            + marker.len();
        let mut signature = record.clone();
        signature[signature_at] = if signature[signature_at] == b'a' {
            b'b'
        } else {
            b'a'
        };
        refusal(
            verify_module_record(&signature, &module, &deps, &[&did]),
            "bad signature",
        );

        let duplicate = sign_validated_wasm(&key.to_bytes(), "demo", &signed.wasm, &deps);
        assert_eq!(
            duplicate.unwrap_err().to_string(),
            "duplicate elastos.module.v1 custom section"
        );
    }

    #[test]
    fn signed_bus_v2_component_round_trips_through_the_record() {
        let (key, did) = creator(3);
        let component = include_bytes!(
            "../../../tests/fixtures/components/bus-v2/bus-v2-conformance.component.wasm"
        )
        .as_slice();
        let signed = sign_validated_wasm(&key.to_bytes(), "bus-v2", component, &[]).unwrap();
        let (module, record) = split_module_record(&signed.wasm).unwrap();
        assert_eq!(module, component);
        verify_module_record(record, &module, &[], &[&did]).unwrap();
        let mut flipped = module.clone();
        let index = flipped.len() / 2;
        flipped[index] ^= 0x01;
        refusal(
            verify_module_record(record, &flipped, &[], &[&did]),
            "module hash mismatch",
        );
    }

    /// The wasm32 guest fixture verifies this exact signed module.
    #[test]
    fn signed_guest_fixture_is_what_componentize_signs() {
        let (_key, did) = creator(7);
        let signed = sign_validated_wasm(&[7u8; 32], "demo", b"\0asm\x01\0\0\0", &[]).unwrap();
        let expected = encode_lower_hex(&signed.wasm);
        let committed =
            include_str!("../../../tests/fixtures/module-record-guest/signed-demo.wasm.txt");
        assert_eq!(
            committed.trim(),
            expected,
            "signed-demo.wasm.txt must hold the signed module for creator {did}"
        );
        verify_signed_wasm(&signed.wasm, &[], &[&did]).unwrap();
    }

    #[test]
    fn signing_seed_bytes_are_zero_after_wipe() {
        let mut seed = SecretSeed::new([0x5a; 32]);
        assert_eq!(seed.bytes(), &[0x5a; 32]);
        seed.wipe();
        assert_eq!(seed.bytes(), &[0u8; 32]);
    }

    #[cfg(all(any(unix, windows), not(elastos_unsupported_os_check)))]
    #[test]
    fn seed_directory_is_removed_on_panic() {
        let dir = seed_dir();
        let path = dir.as_ref().to_owned();
        std::fs::write(path.join("key"), [7; 32]).unwrap();
        assert!(std::panic::catch_unwind(move || {
            let _dir = dir;
            panic!("interrupted key test");
        })
        .is_err());
        assert!(!path.try_exists().unwrap());
    }

    #[cfg(all(any(unix, windows), not(elastos_unsupported_os_check)))]
    #[test]
    fn seed_file_refuses_a_link_to_a_valid_key() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as symlink;

        let scratch = seed_dir();
        let dir = scratch.as_ref();
        let key = dir.join("key");
        let link = dir.join("link");
        std::fs::write(&key, [7; 32]).unwrap();
        symlink(&key, &link).unwrap();
        let result = read_seed_file(&link);
        let error = result.err().expect("the signer followed a key link");
        assert_eq!(error.to_string(), "choose a regular signing key file");
    }

    #[cfg(any(elastos_unsupported_os_check, not(any(unix, windows))))]
    #[test]
    fn seed_file_requires_a_platform_with_no_follow_open() {
        let error = read_seed_file(Path::new("key")).err().unwrap();
        assert_eq!(
            error.to_string(),
            "this platform cannot open signing keys without following links"
        );
    }

    #[cfg(all(any(unix, windows), not(elastos_unsupported_os_check)))]
    #[test]
    fn seed_file_must_be_exactly_32_bytes() {
        let dir = seed_dir();
        let path = dir.as_ref().join("key.bin");
        std::fs::write(&path, [7u8; 32]).unwrap();
        let seed = read_seed_file(&path).unwrap();
        assert_eq!(seed.bytes(), &[7u8; 32]);
        drop(seed);
        std::fs::write(&path, [7u8; 31]).unwrap();
        assert!(read_seed_file(&path).is_err());
        std::fs::write(&path, [7u8; 33]).unwrap();
        assert!(read_seed_file(&path).is_err());
        // `elastos keys` stores the same key as one line of hex.
        for (text, accepted) in [
            ("07".repeat(32), true),
            ("07".repeat(32) + "\n", true),
            ("07".repeat(31), false),
            ("07".repeat(33), false),
            ("0g".repeat(32), false),
            ("07".repeat(32) + "\n\n07", false),
        ] {
            std::fs::write(&path, &text).unwrap();
            let seed = read_seed_file(&path);
            assert_eq!(seed.is_ok(), accepted, "{text:?}");
            assert!(seed.is_err() || seed.unwrap().bytes() == &[7u8; 32]);
        }
    }

    #[test]
    fn canonical_record_bytes_match_the_signer() {
        let (key, did) = creator(7);
        let module = b"module";
        let record = sign_with(&key, "demo", module, &[]);
        let hash = encode_lower_hex(&digest(module));
        let signature = parsed_string(&record, "signature");
        let again = canonical_record_bytes("demo", &did, &hash, &[], &signature).unwrap();
        assert_eq!(again, record);
    }
}
