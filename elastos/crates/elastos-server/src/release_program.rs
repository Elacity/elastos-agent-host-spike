//! The programs one release has for one platform.
//!
//! Every platform has `binary`. On Linux it is one static file that needs
//! nothing from the system, and such a program cannot load a library. A Linux
//! platform can also have `glibc`: the same Runtime built for the C library of
//! the system, which can load the signed connection module its owner chose.
//! `glibc.min_version` is the oldest C library it starts with.
//!
//! install.sh chooses the program for a computer. An update keeps that choice,
//! and takes the static program when the release has no other or the other one
//! does not start here. `docs/VERSIONING.md` has the whole rule.
use std::path::Path;

use anyhow::Result;
use serde_json::Value;

/// The signed descriptors of a platform's programs, `binary` first.
pub(crate) fn descriptors(platform: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(&platform["binary"]).chain(platform["glibc"].get("binary"))
}

/// A program is admitted when one of its platform's descriptors names exactly
/// these bytes. A program that none names is compared with `binary`.
pub(crate) fn admit(platform: &Value, sha256: &str, size: u64) -> Result<()> {
    let descriptor = descriptors(platform)
        .find(|descriptor| descriptor["sha256"].as_str() == Some(sha256))
        .unwrap_or(&platform["binary"]);
    crate::installed_release::admit_descriptor(descriptor, sha256, size)
}

/// The descriptor of the program an update installs over `installed`.
pub(crate) fn for_update<'a>(platform: &'a Value, installed: &Path) -> &'a Value {
    match platform["glibc"].get("binary") {
        Some(program) if uses_system_c_library(installed) => program,
        _ => &platform["binary"],
    }
}

/// Whether this program is the one that `platform` offers beside `binary`.
pub(crate) fn is_glibc(platform: &Value, program: &Value) -> bool {
    platform["glibc"]
        .get("binary")
        .is_some_and(|glibc| std::ptr::eq(glibc, program))
}

/// `major.minor`, as `getconf GNU_LIBC_VERSION` prints it and no other way.
#[cfg(unix)]
pub(crate) fn is_c_library_version(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        text.split_once('.').is_some_and(|(major, minor)| {
            [major, minor].iter().all(|part| {
                part.parse::<u16>()
                    .is_ok_and(|number| number.to_string() == **part)
            })
        })
    })
}

#[cfg(unix)]
fn uses_system_c_library(program: &Path) -> bool {
    use std::os::unix::fs::FileExt as _;
    let Ok(file) = std::fs::File::open(program) else {
        return false;
    };
    elastos_common::elf_needed::dt_needed(
        |bytes, at| file.read_exact_at(bytes, at).is_ok(),
        "the installed program",
    )
    .is_ok_and(|needed| needed.iter().any(|name| name == "libc.so.6"))
}

#[cfg(not(unix))]
fn uses_system_c_library(_program: &Path) -> bool {
    false
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// The smallest file that asks its system for `libraries`.
    pub(crate) fn dynamic_program(libraries: &[&str]) -> Vec<u8> {
        let mut names = vec![0u8];
        let mut table = Vec::new();
        let mut entry = |tag: u64, value: u64| {
            table.extend_from_slice(&tag.to_le_bytes());
            table.extend_from_slice(&value.to_le_bytes());
        };
        for library in libraries {
            entry(1, names.len() as u64);
            names.extend_from_slice(library.as_bytes());
            names.push(0);
        }
        let table_at = 64 + 2 * 56u64;
        let names_at = table_at + 16 * (libraries.len() as u64 + 3);
        entry(5, names_at);
        entry(10, names.len() as u64);
        entry(0, 0);
        let mut file = vec![0u8; 64];
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        file[32] = 64;
        file[54] = 56;
        file[56] = 2;
        let end = names_at + names.len() as u64;
        for (kind, at, size) in [(1u32, 0, end), (2, table_at, names_at - table_at)] {
            let mut header = [0u8; 56];
            header[..4].copy_from_slice(&kind.to_le_bytes());
            header[8..16].copy_from_slice(&at.to_le_bytes());
            header[16..24].copy_from_slice(&at.to_le_bytes());
            header[32..40].copy_from_slice(&size.to_le_bytes());
            file.extend_from_slice(&header);
        }
        file.extend_from_slice(&table);
        file.extend_from_slice(&names);
        file
    }

    #[test]
    fn an_update_keeps_the_program_that_the_installer_chose() {
        let folder = tempfile::tempdir().unwrap();
        let program = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let glibc = program(
            "glibc",
            &dynamic_program(&["libm.so.6", "libc.so.6", "ld-linux-aarch64.so.1"]),
        );
        let both = json!({"binary": {"cid": "static"},
            "glibc": {"min_version": "2.35", "binary": {"cid": "glibc"}}});
        let one = json!({"binary": {"cid": "static"}});
        assert_eq!(for_update(&both, &glibc)["cid"], "glibc");
        assert!(is_glibc(&both, for_update(&both, &glibc)));
        assert_eq!(for_update(&one, &glibc)["cid"], "static");
        assert!(!is_glibc(&one, for_update(&one, &glibc)));
        for (name, bytes) in [
            ("static", dynamic_program(&[])),
            (
                "other C library",
                dynamic_program(&["libc.musl-x86_64.so.1"]),
            ),
            ("cut short", dynamic_program(&["libc.so.6"])[..200].to_vec()),
            ("not a program", b"#!/bin/sh\nlibc.so.6\n".to_vec()),
        ] {
            let installed = program(name, &bytes);
            assert_eq!(for_update(&both, &installed)["cid"], "static", "{name}");
        }
        let missing = folder.path().join("missing");
        assert_eq!(for_update(&both, &missing)["cid"], "static");
    }

    #[test]
    fn a_program_is_admitted_only_by_a_descriptor_that_names_its_bytes() {
        use sha2::{Digest, Sha256};
        let descriptor = |bytes: &[u8]| {
            let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
            json!({"cid": cid::Cid::new_v1(0x55, hash).to_string(),
                "sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()})
        };
        let check = |platform: &Value, bytes: &[u8]| {
            let sha256 = hex::encode(Sha256::digest(bytes));
            admit(platform, &sha256, bytes.len() as u64)
        };
        let mut platform = json!({"binary": descriptor(b"static"),
            "glibc": {"min_version": "2.35", "binary": descriptor(b"system")}});
        check(&platform, b"static").unwrap();
        check(&platform, b"system").unwrap();
        check(&platform, b"foreign").unwrap_err();
        platform["glibc"]["binary"]["size"] = json!(7);
        check(&platform, b"system").unwrap_err();
        check(&platform, b"static").unwrap();
        platform["glibc"]["binary"] = descriptor(b"system");
        platform["glibc"]["binary"]["cid"] = descriptor(b"static")["cid"].clone();
        check(&platform, b"system").unwrap_err();
        check(&json!({}), b"static").unwrap_err();
    }

    #[test]
    fn a_c_library_version_has_one_form() {
        for good in ["2.35", "2.4", "3.0"] {
            assert!(is_c_library_version(&json!(good)), "{good}");
        }
        for bad in [
            "", "2", "2.", ".35", "2.35.1", "2.035", "+2.35", "2.x", " 2.35",
        ] {
            assert!(!is_c_library_version(&json!(bad)), "{bad}");
        }
        assert!(!is_c_library_version(&json!(2.35)));
    }
}
