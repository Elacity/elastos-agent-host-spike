use super::*;

const NOT_HERE: &str = "not here";

fn a_linux_library(table: &[(u64, &str)]) -> Vec<u8> {
    let (mut texts, mut entries) = (vec![0u8], Vec::new());
    for (kind, text) in table {
        entries.push((*kind, texts.len() as u64));
        texts.extend_from_slice(text.as_bytes());
        texts.push(0);
    }
    let texts_at = 64 + 2 * 56 + 16 * (entries.len() as u64 + 3);
    entries.extend([(5, texts_at), (10, texts.len() as u64), (0, 0)]);
    let end = texts_at + texts.len() as u64;
    let mut file = vec![0u8; 64];
    file[..6].copy_from_slice(b"\x7fELF\x02\x01");
    file[16] = 3;
    file[18..20].copy_from_slice(&LINUX_PROCESSOR.to_le_bytes());
    file[32] = 64;
    file[54] = 56;
    file[56] = 2;
    for (kind, at, size) in [(1u32, 0, end), (2, 176, texts_at - 176)] {
        let mut header = [0u8; 56];
        header[..4].copy_from_slice(&kind.to_le_bytes());
        header[8..16].copy_from_slice(&u64::to_le_bytes(at));
        header[16..24].copy_from_slice(&u64::to_le_bytes(at));
        header[32..40].copy_from_slice(&size.to_le_bytes());
        file.extend(header);
    }
    for (kind, value) in entries {
        file.extend(kind.to_le_bytes());
        file.extend(value.to_le_bytes());
    }
    file.extend(texts);
    file
}

fn a_mac_library(processor: u32, commands: &[(u32, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (kind, text) in commands {
        let length = (24 + text.len() + 1).next_multiple_of(8);
        let mut command = vec![0u8; length];
        command[..4].copy_from_slice(&kind.to_le_bytes());
        command[4..8].copy_from_slice(&(length as u32).to_le_bytes());
        command[8] = 24;
        command[24..24 + text.len()].copy_from_slice(text.as_bytes());
        body.extend(command);
    }
    let words = [0xfeed_facf, processor, 0, 6, commands.len() as u32];
    let words = words.into_iter().chain([body.len() as u32, 0, 0]);
    let mut file: Vec<u8> = words.flat_map(u32::to_le_bytes).collect();
    file.extend(body);
    file
}

fn for_two_macs(parts: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut words = vec![0xcafe_babe, parts.len() as u32];
    let mut at = 8 + 20 * parts.len() as u32;
    for (processor, part) in parts {
        words.extend([*processor, 0, at, part.len() as u32, 0]);
        at += part.len() as u32;
    }
    let mut file: Vec<u8> = words.into_iter().flat_map(u32::to_be_bytes).collect();
    file.extend(parts.iter().flat_map(|(_, part)| part.clone()));
    file
}

fn wishes(libraries: &[&str], folders: &[&str]) -> Wishes {
    let own = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    Wishes {
        libraries: own(libraries),
        folders: own(folders),
    }
}

/// Falsifiers, each alone: leave one number out of a list of commands; take the
/// first of two tables; go by the place in the file and not by the address.
#[test]
fn a_linux_library_says_all_that_it_brings_in() {
    let read = |file: &[u8]| of_a_linux_library(file, LINUX_PROCESSOR);
    let table = [
        (1, "libc.so.6"),
        (15, "/old"),
        (29, "$ORIGIN"),
        (0x7fff_fffd, "adds.so"),
        (0x7fff_ffff, "stands-for.so"),
        (0x6fff_fefb, "watches.so"),
        (0x6fff_fefc, "watches-too.so"),
        (14, "its-own-name.so"),
    ];
    let libraries = [
        "libc.so.6",
        "adds.so",
        "stands-for.so",
        "watches.so",
        "watches-too.so",
    ];
    let whole = a_linux_library(&table);
    let all = wishes(&libraries, &["/old", "$ORIGIN"]);
    assert_eq!(read(&whole), Some(all));
    assert_eq!(read(&a_linux_library(&[])), Some(wishes(&[], &[])));

    let changed = |at: usize, to: &[u8]| {
        let mut file = whole.clone();
        file[at..at + to.len()].copy_from_slice(to);
        read(&file)
    };
    assert_eq!(changed(16, &[2]), None, "a program and no library");
    assert_eq!(changed(18, &[40, 0]), None, "for another processor");
    assert_eq!(changed(120 + 8, &[192]), None, "a table at another address");
    let texts = 176 + 16 * table.len();
    assert_eq!(changed(texts + 32, &[14]), None, "a table without an end");
    assert_eq!(changed(176 + 7 * 16, &[5]), None, "texts in two places");
    assert_eq!(changed(176 + 7 * 16, &[10]), None, "two lengths");
    assert_eq!(changed(176 + 8, &[0xff, 0xff]), None, "a name outside");
    // Two parts of the file for one address, and two tables.
    for twice in [64..120, 120..176] {
        let mut file = whole.clone();
        file[56] = 3;
        file[32..40].copy_from_slice(&(whole.len() as u64).to_le_bytes());
        file.extend_from_slice(&whole[64..176]);
        let mut one_more = whole[twice.clone()].to_vec();
        file.extend_from_slice(&one_more);
        assert_eq!(read(&file), None, "{twice:?} is there twice");
        // The same file is a good one when this header says nothing.
        one_more[..4].fill(0);
        file.truncate(file.len() - one_more.len());
        file.extend(one_more);
        assert!(read(&file).is_some());
    }
    for end in 0..whole.len() {
        assert_eq!(read(&whole[..end]), None, "cut at {end}");
    }
}

#[test]
fn a_mac_library_says_all_that_it_brings_in() {
    let read = |file: &[u8]| of_a_mac_library(file, MAC_PROCESSOR);
    let other = MAC_PROCESSOR ^ 0xb;
    let commands = [
        (0x0d, "/its/own/name.dylib"),
        (0x0c, "/usr/lib/libSystem.B.dylib"),
        (0x8000_0018, "@rpath/may-be-missing.dylib"),
        (0x8000_001f, "passed-on.dylib"),
        (0x20, "later.dylib"),
        (0x8000_0023, "circle.dylib"),
        (0x8000_001c, "@loader_path/lib"),
        (0x27, "DYLD_LIBRARY_PATH=/x"),
    ];
    let libraries = [
        "/usr/lib/libSystem.B.dylib",
        "@rpath/may-be-missing.dylib",
        "passed-on.dylib",
        "later.dylib",
        "circle.dylib",
    ];
    let whole = a_mac_library(MAC_PROCESSOR, &commands);
    let all = wishes(&libraries, &["@loader_path/lib", "DYLD_LIBRARY_PATH=/x"]);
    assert_eq!(read(&whole), Some(all));
    assert_eq!(read(&a_mac_library(other, &commands)), None);
    for end in 0..whole.len() {
        assert_eq!(read(&whole[..end]), None, "cut at {end}");
    }

    // The part for another Mac counts too, and one for this Mac has to be there.
    let two = |second: u32| {
        let first = a_mac_library(MAC_PROCESSOR, &[(0x0c, "one.dylib")]);
        let part = a_mac_library(other, &[(0x0c, "two.dylib")]);
        read(&for_two_macs(&[(MAC_PROCESSOR, first), (second, part)]))
    };
    assert_eq!(two(other), Some(wishes(&["one.dylib", "two.dylib"], &[])));
    assert_eq!(two(MAC_PROCESSOR), None, "a part under another name");
    let part = a_mac_library(other, &[]);
    assert_eq!(read(&for_two_macs(&[(other, part)])), None);
}

#[test]
fn only_libraries_of_the_system_are_of_the_system() {
    let mac = cfg!(target_os = "macos");
    let of_both = [
        ("/usr/lib/libSystem.B.dylib", mac),
        (
            "/System/Library/Frameworks/Security.framework/Versions/A/Security",
            mac,
        ),
        ("libc.so.6", !mac),
        ("libgcc_s.so.1", !mac),
        // macOS would look for this one in /usr/local/lib.
        ("/usr/lib/no-such-library.dylib", false),
        ("/usr/lib/../local/lib/x.dylib", false),
        ("/usr/local/lib/x.dylib", false),
        ("@rpath/libSystem.B.dylib", false),
        ("libSystem.B.dylib", false),
        ("libssl.so.3", false),
        ("/lib/libc.so.6", false),
        ("", false),
    ];
    for (name, of_it) in of_both {
        assert_eq!(of_the_system(name), of_it, "{name}");
    }
}

#[test]
fn a_setting_for_loading_is_found_also_when_it_is_empty() {
    let first = |names: &[&str]| setting_for_loading(names.iter().map(OsString::from));
    for name in [
        "LD_PRELOAD",
        "LD_AUDIT",
        "DYLD_INSERT_LIBRARIES",
        FROM_CARGO,
    ] {
        assert_eq!(first(&["PATH", name]).as_deref(), Some(name));
    }
    assert_eq!(first(&["PATH", "OLD_PATH", "LDFLAGS", "MY_LD_X"]), None);
    assert_eq!(shown("a\n\u{202e}b"), "a\\n\\u{202e}b");
    assert_eq!(shown(&"a".repeat(200)).chars().count(), 101);
}

#[test]
fn a_file_that_cannot_be_read_is_not_for_this_computer() {
    let folder = tempfile::tempdir().unwrap();
    let refused = before_loading(&folder.path().join("nothing"), NOT_HERE);
    assert_eq!(refused.unwrap_err().to_string(), NOT_HERE);
}

/// What a signed ElastOS does. The programs of these tests have no maker that
/// Apple knows, and neither has any module here.
#[cfg(target_os = "macos")]
#[test]
fn an_elastos_with_a_maker_takes_no_module_of_somebody_else() {
    assert_eq!(maker::of_this_program().unwrap(), None);
    let this = std::env::current_exe().unwrap();
    maker::is_ours(&this).unwrap();
    for team in ["ABCDE12345", "", "A\" or anchor apple"] {
        let refused = maker::signed_by(team, &this).unwrap_err().to_string();
        assert!(refused.contains("not signed by the maker"), "{refused}");
    }
}
