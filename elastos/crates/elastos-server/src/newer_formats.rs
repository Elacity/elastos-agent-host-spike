//! Data that ElastOS 2.1 writes and this version cannot read yet.
//!
//! 2.1 and 3.0 are two lines of work that are not joined. A Home that ran 2.1 can
//! hold data that this version would pass over without a word. So the update, the
//! installer and every start look here before anything is changed, and refuse.
//!
//! This is the only list. No row may match what this version writes itself, else
//! a Home that never ran 2.1 is refused at its next start. When the two lines are
//! joined, each row that this version then reads goes away, and with the last row
//! this file.
//!
//! Compared on 25 Dec 2026 with 2.1.0 at bec44a3da. 2.1 also writes files that
//! have no row, because nobody loses anything here when they are passed over:
//! they repeat what a file with a row says (`custody-prelisting-expiries.json`,
//! `creator-kit-coverage-*.json`), end by themselves (`deferred-pool-closes.json`),
//! hold only names (`staged-rollover-members.json`), or stay as they are until
//! this version has the function too (`public-web-viewer.json`,
//! `recovery-kit-transfer`).

use std::io::Read as _;
use std::path::Path;

use anyhow::Context as _;
use serde_json::Value;

const OTHER_LINE: &str = "ElastOS 2.1";

/// How a file shows that it is in the newer format.
enum Mark {
    /// Only 2.1 writes a file here.
    Exists,
    /// The first bytes of the file.
    Starts(&'static [u8]),
    /// Any of these is somewhere in the file.
    Holds(&'static [&'static [u8]]),
}

struct NewerFormat {
    /// Below the data folder. `*` stands for one name, `*.json` for its end.
    place: &'static str,
    mark: Mark,
    /// What it is for the person who has it.
    what: &'static str,
}

const PAYMENTS: &str = "your payments";
const CREATOR: &str = "what you publish in Creator, and its keys";
const CUSTODY: &str = "what Custody keeps for other people, and what it asked them";
const DIRECTORY: &str = "your No to the public list of channels";

/// A key share with the second form of its statement, or one handed over for a
/// node that was away.
const SECOND_SHARE: &[u8] = b"elastos.protected-content.pool-mint-share/v2\0";
const SHARE: Mark = Mark::Holds(&[b"epc-ns04", SECOND_SHARE]);

const HOME: &[NewerFormat] = &[
    NewerFormat {
        place: "Users/*/.AppData/ElastOS/Runtime/transaction-effects-v2.json",
        mark: Mark::Exists,
        what: PAYMENTS,
    },
    NewerFormat {
        place: "protected-content/creator-recovery-wraps/*.bin",
        mark: Mark::Exists,
        what: CREATOR,
    },
    NewerFormat {
        place: "protected-content/runtime-mint-pending-terms/*.json",
        mark: Mark::Exists,
        what: CREATOR,
    },
    NewerFormat {
        place: "protected-content/pending-finality/*.json",
        mark: Mark::Exists,
        what: CREATOR,
    },
    // A mint with two of three nodes.
    NewerFormat {
        place: "protected-content/runtime-mint/*",
        mark: Mark::Starts(b"epc-mj08"),
        what: CREATOR,
    },
    // The attempt, and the signed share in base64.
    NewerFormat {
        place: "protected-content/runtime-pool-mints/*.json",
        mark: Mark::Holds(&[
            b"runtime-pool-mint-attempt/v2",
            b"ZWxhc3Rvcy5wcm90ZWN0ZWQtY29udGVudC5wb29sLW1pbnQtc2hhcmUvdjIA",
        ]),
        what: CREATOR,
    },
    NewerFormat {
        place: "protected-content/custody-mint-handoffs.json",
        mark: Mark::Holds(&[b"\"handoff\":"]),
        what: CUSTODY,
    },
    NewerFormat {
        place: "protected-content/custody-member-copies.json",
        mark: Mark::Holds(&[b"\"prelisting\":"]),
        what: CUSTODY,
    },
    NewerFormat {
        place: "protected-content/custody-node-requests-out.json",
        mark: Mark::Holds(&[b"\"state\":\"dismissed\""]),
        what: CUSTODY,
    },
    NewerFormat {
        place: "protected-content/custody-provider/inactive/data/node-shares/*",
        mark: SHARE,
        what: CUSTODY,
    },
    NewerFormat {
        place: "protected-content/custody-provider/pools/*/data/node-shares/*",
        mark: SHARE,
        what: CUSTODY,
    },
    // An earlier Yes in the older files would count again.
    NewerFormat {
        place: "Local/Shared/System/Catalog/public-directory-policy.json",
        mark: Mark::Holds(&[b"\"external_http_approved\": false"]),
        what: DIRECTORY,
    },
];

/// Parts of a Recovery Kit that only 2.1 writes.
const KIT: &[(&str, &str)] = &[(
    "creator_recovery_wraps",
    "the keys of what you published in Creator",
)];

/// The parts of a Recovery Kit that this version writes and restores.
const KNOWN_KIT_PARTS: &[&str] = &[
    "schema",
    "bundle_id",
    "principal_id",
    "localhost_root",
    "data_kit",
    "wallet_recovery_keys",
    "included",
    "created_at",
    "instructions",
    "people_identity",
];

/// The most that 2.1 writes into a file with a `Holds` row. 2.0.2 and this version
/// stop at 2 MiB there, so a longer file counts as the newer format.
const READ_LIMIT: u64 = 16 * 1024 * 1024;

/// Refuses a Home with data of 2.1 that this version cannot read. It only reads.
/// A look that fails is no answer, so it refuses too.
pub fn refuse(data_dir: &Path) -> anyhow::Result<()> {
    let mut found: Vec<&str> = Vec::new();
    for row in HOME {
        if !found.contains(&row.what) && any_file(data_dir, row.place, &row.mark)? {
            found.push(row.what);
        }
    }
    anyhow::ensure!(
        found.is_empty(),
        concat!(
            "This Home was used with {}, and version {} cannot read all of its data yet: {}. ",
            "Nothing was changed. Keep using {} for this Home, and update when a later version ",
            "can read this data. If you no longer have {}, ask for help at ",
            help_address!(),
            "."
        ),
        OTHER_LINE,
        env!("ELASTOS_VERSION"),
        found.join("; "),
        OTHER_LINE,
        OTHER_LINE,
    );
    Ok(())
}

/// Set for a program that an update tries before it changes anything.
#[cfg(unix)]
pub(crate) const CANDIDATE_ENV: &str = "ELASTOS_UPDATE_CANDIDATE";

/// What the updater of this version sets it to. It tries the program in a box
/// that shows no Home, so it asks for the version only and looks by itself.
#[cfg(unix)]
pub(crate) const IN_A_BOX: &str = "in-a-box";

/// An updater, also the one of 2.1, first starts a copy of the new program with
/// `--version`, beside a Home that still runs, and goes no further when that
/// fails. 2.1 does not say what the start is for, but gives the copy a name. The
/// name counts too when the program itself runs from a copy with another name.
#[cfg(unix)]
pub fn refuse_as_candidate() -> anyhow::Result<()> {
    let mut arguments = std::env::args_os();
    let started_as = arguments.next().unwrap_or_default();
    if arguments.next().is_none_or(|word| word != "--version") || arguments.next().is_some() {
        return Ok(());
    }
    let named = |program: &Path| {
        let name = program.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with(crate::update::CANDIDATE_CHECK)
    };
    let tried = std::env::var_os(CANDIDATE_ENV);
    if tried.as_deref() == Some(std::ffi::OsStr::new(IN_A_BOX)) {
        return Ok(());
    }
    if tried.is_some()
        || named(Path::new(&started_as))
        || std::env::current_exe().is_ok_and(|program| named(&program))
    {
        refuse(&crate::sources::default_data_dir())?;
    }
    Ok(())
}

/// What an import of this Recovery Kit leaves out, in a sentence for its owner.
pub(crate) fn left_in_kit(bundle: &Value) -> Option<String> {
    let mut left: Vec<&str> = Vec::new();
    for (part, value) in bundle.as_object()? {
        let empty = match value {
            Value::Null => true,
            Value::Array(values) => values.is_empty(),
            Value::Object(values) => values.is_empty(),
            _ => false,
        };
        if empty || KNOWN_KIT_PARTS.contains(&part.as_str()) {
            continue;
        }
        let row = KIT.iter().find(|(name, _)| name == part);
        let what = row.map_or("a part that this version does not know", |(_, what)| what);
        if !left.contains(&what) {
            left.push(what);
        }
    }
    (!left.is_empty()).then(|| {
        format!(
            "Not everything in this Recovery Kit came back. This version of Home cannot use {}. Keep this kit, and import it again when a later version can.",
            left.join(" and ")
        )
    })
}

fn any_file(folder: &Path, place: &str, mark: &Mark) -> anyhow::Result<bool> {
    let (name, rest) = match place.split_once('/') {
        Some((name, rest)) => (name, Some(rest)),
        None => (place, None),
    };
    let look = |path: &Path| match rest {
        Some(rest) => any_file(path, rest, mark),
        None => marked(path, mark).with_context(|| unchecked(path)),
    };
    let Some(end) = name.strip_prefix('*') else {
        return look(&folder.join(name));
    };
    let entries = match std::fs::read_dir(folder) {
        Err(error) if absent(&error) => return Ok(false),
        entries => entries.with_context(|| unchecked(folder))?,
    };
    for entry in entries {
        let entry = entry.with_context(|| unchecked(folder))?;
        if entry.file_name().to_string_lossy().ends_with(end) && look(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unchecked(path: &Path) -> String {
    format!(
        "Home could not check whether {OTHER_LINE} wrote {}, so nothing was changed. Your account must be able to read it. Correct that, then try again",
        path.display()
    )
}

/// Not there, or gone since the folder was listed: a running Home replaces files.
fn absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn marked(path: &Path, mark: &Mark) -> std::io::Result<bool> {
    let read = |limit: u64| -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(limit)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let looked = std::fs::metadata(path).and_then(|metadata| {
        if !metadata.is_file() {
            return Ok(false);
        }
        Ok(match mark {
            Mark::Exists => true,
            Mark::Starts(start) => read(start.len() as u64)? == *start,
            Mark::Holds(words) => {
                let bytes = read(READ_LIMIT + 1)?;
                let holds = |word: &&[u8]| bytes.windows(word.len()).any(|part| part == *word);
                bytes.len() as u64 > READ_LIMIT || words.iter().any(holds)
            }
        })
    });
    match looked {
        Err(error) if absent(&error) => Ok(false),
        looked => looked,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const USER: &str = "Users/0123456789abcdef01234567";
    const HANDOFFS: &str = "custody-mint-handoffs.json";
    const POOL: &str = "protected-content/custody-provider/pools/aa/data/node-shares/bb";

    /// Whether this Home has a file at `place`, whatever is in it.
    #[cfg(all(unix, feature = "product-bundle"))]
    pub(crate) fn there(home: &Path, place: &str) -> bool {
        any_file(home, place, &Mark::Exists).unwrap()
    }

    /// The places of the list where this Home has a file.
    #[cfg(all(unix, feature = "product-bundle"))]
    pub(crate) fn places_with_a_file(home: &Path) -> Vec<&'static str> {
        let places = HOME.iter().map(|row| row.place);
        places.filter(|place| there(home, place)).collect()
    }

    fn write(home: &Path, place: &str, bytes: &[u8]) {
        let path = home.join(place);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn tree(home: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut folders = vec![home.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(path).unwrap());
                }
            }
        }
        files
    }

    fn share(magic: &[u8], statement: &[u8]) -> Vec<u8> {
        [magic, &[7; 112], statement, &[9; 40]].concat()
    }

    fn second_share_file() -> Vec<u8> {
        use base64::Engine as _;
        let share = [SECOND_SHARE, &[5; 90]].concat();
        let share = base64::engine::general_purpose::STANDARD.encode(share);
        json!({ "schema": "elastos.protected-content.runtime-pool-mint-share/v1", "mint_share_base64": share })
            .to_string()
            .into_bytes()
    }

    /// What 2.1 writes, small, and what it is called.
    fn files_of_2_1() -> Vec<(String, Vec<u8>, &'static str)> {
        let row = |place: &str, bytes: &[u8], what| (place.to_string(), bytes.to_vec(), what);
        vec![
            row(
                &format!("{USER}/.AppData/ElastOS/Runtime/transaction-effects-v2.json"),
                br#"{"schema":"elastos.principal-root.object/v1","ciphertext":"AAAA"}"#,
                PAYMENTS,
            ),
            row("protected-content/creator-recovery-wraps/aa.bin", b"wrap", CREATOR),
            row("protected-content/runtime-mint-pending-terms/aa.json", b"{}", CREATOR),
            row("protected-content/pending-finality/aa.json", b"{}", CREATOR),
            row("protected-content/runtime-mint/aa", b"epc-mj08 and the rest", CREATOR),
            row(
                "protected-content/runtime-pool-mints/attempt-aa.json",
                br#"{"schema":"elastos.protected-content.runtime-pool-mint-attempt/v2","descriptor_base64":null}"#,
                CREATOR,
            ),
            row("protected-content/runtime-pool-mints/aa.json", &second_share_file(), CREATOR),
            row(
                "protected-content/custody-mint-handoffs.json",
                br#"{"aa":{"cid":"bafy","handoff":"AAAA","expires_at":1,"delivered":false}}"#,
                CUSTODY,
            ),
            row(
                "protected-content/custody-member-copies.json",
                br#"{"schema":"elastos.protected-content.custody-member-copies/v1","copies":[{"cid":"bafy","pool_fingerprint":"aa","bytes":1,"prelisting":true}]}"#,
                CUSTODY,
            ),
            row(
                "protected-content/custody-node-requests-out.json",
                br#"{"requests":[{"request_id":"aa","state":"dismissed"}]}"#,
                CUSTODY,
            ),
            row(
                "protected-content/custody-provider/inactive/data/node-shares/aa",
                &share(b"epc-ns04", b"handed over"),
                CUSTODY,
            ),
            row(POOL, &share(b"epc-ns04", b"handed over"), CUSTODY),
            row(
                "protected-content/custody-provider/inactive/data/node-shares/aa",
                &share(b"epc-ns02", SECOND_SHARE),
                CUSTODY,
            ),
            row(POOL, &share(b"epc-ns02", SECOND_SHARE), CUSTODY),
            row(
                "Local/Shared/System/Catalog/public-directory-policy.json",
                b"{\n  \"external_http_approved\": false,\n  \"approved_at\": 0\n}",
                DIRECTORY,
            ),
        ]
    }

    /// Files of a 2.0.2 Home in the same places, and what 2.1 leaves empty there or
    /// writes as this version does: how often rights were used.
    fn home_of_2_0_2(home: &Path) {
        for (place, bytes) in [
            (
                "Users/0123456789abcdef01234567/.AppData/ElastOS/Runtime/transaction-effects.json",
                &b"{}"[..],
            ),
            ("Users/.DS_Store", b"x"),
            ("protected-content/runtime-mint/aa", b"epc-mj07 and the rest"),
            ("protected-content/runtime-mint/bb", b"epc"),
            ("protected-content/runtime-mint/runtime-mint-journal.lock", b""),
            (
                "protected-content/runtime-pool-mints/attempt-aa.json",
                br#"{"schema":"elastos.protected-content.runtime-pool-mint-attempt/v1","descriptor_base64":null}"#,
            ),
            ("protected-content/creator-recovery-wraps/.lock", b""),
            ("protected-content/custody-mint-handoffs.json", b"{}"),
            (
                "protected-content/custody-member-copies.json",
                br#"{"schema":"elastos.protected-content.custody-member-copies/v1","copies":[{"cid":"bafy","pool_fingerprint":"aa","bytes":1,"borrowed":true}]}"#,
            ),
            (
                "protected-content/custody-node-requests-out.json",
                br#"{"requests":[{"request_id":"aa","state":"expired"}]}"#,
            ),
            (
                "capability_store/use_counts",
                b"000102030405060708090a0b0c0d0e0f:5:1\n101112131415161718191a1b1c1d1e1f:2:0\n",
            ),
            ("capability_store/revoked_tokens", b"000102030405060708090a0b0c0d0e0f\n"),
            (
                "Local/Shared/System/Catalog/public-directory-policy.json",
                b"{\n  \"external_http_approved\": true\n}",
            ),
        ] {
            write(home, place, bytes);
        }
        write(
            home,
            POOL,
            &share(
                b"epc-ns02",
                b"elastos.protected-content.pool-mint-share/v1\0",
            ),
        );
        write(home, &format!("{POOL}c"), &share(b"epc-ns03", b"remote"));
    }

    #[test]
    fn an_empty_home_and_one_of_2_0_2_go_on() {
        let home = tempfile::tempdir().unwrap();
        refuse(&home.path().join("not there")).unwrap();
        refuse(home.path()).unwrap();
        home_of_2_0_2(home.path());
        let before = tree(home.path());
        refuse(home.path()).unwrap();
        assert_eq!(tree(home.path()), before);
    }

    #[test]
    fn every_row_finds_its_file_and_changes_nothing() {
        let mut seen = vec![false; HOME.len()];
        for (place, bytes, what) in files_of_2_1() {
            let home = tempfile::tempdir().unwrap();
            home_of_2_0_2(home.path());
            write(home.path(), &place, &bytes);
            let before = tree(home.path());
            let refused = refuse(home.path()).expect_err(&place).to_string();
            assert!(
                refused.contains(&format!("yet: {what}. ")),
                "{place}: {refused}"
            );
            assert!(refused.contains("Nothing was changed. Keep using ElastOS 2.1"));
            assert_eq!(tree(home.path()), before, "{place}");
            for (row, seen) in HOME.iter().zip(&mut seen) {
                *seen |= any_file(home.path(), row.place, &row.mark).unwrap();
            }
        }
        assert!(
            seen.iter().all(|seen| *seen),
            "a row without a file here: {seen:?}"
        );
    }

    #[test]
    fn a_home_with_everything_hears_each_part_once() {
        let home = tempfile::tempdir().unwrap();
        for (place, bytes, _) in files_of_2_1() {
            write(home.path(), &place, &bytes);
        }
        let refused = refuse(home.path()).unwrap_err().to_string();
        let parts = [PAYMENTS, CREATOR, CUSTODY, DIRECTORY].join("; ");
        assert!(refused.contains(&format!("yet: {parts}. ")), "{refused}");
        for word in ["Internet", "network", "Carrier", "DID"] {
            assert!(!refused.contains(word), "{refused}");
        }
    }

    #[test]
    fn a_file_too_long_to_read_to_its_end_counts_as_newer() {
        let limit = READ_LIMIT as usize;
        let mark = b"\"handoff\":";
        for (name, before_mark, mark, newer) in [
            ("at the limit", limit, &b""[..], false),
            ("the mark ends at the limit", limit - mark.len(), mark, true),
            ("one byte over the limit", limit + 1, b"", true),
            ("the mark goes across the limit", limit - 1, mark, true),
            ("the mark follows the limit", limit, mark, true),
        ] {
            let home = tempfile::tempdir().unwrap();
            home_of_2_0_2(home.path());
            let bytes = [&vec![b'1'; before_mark], mark].concat();
            write(
                home.path(),
                "protected-content/custody-mint-handoffs.json",
                &bytes,
            );
            let before = tree(home.path());
            let refused = refuse(home.path()).err().map(|error| error.to_string());
            assert_eq!(refused.is_some(), newer, "{name}: {refused:?}");
            if let Some(refused) = refused {
                let words = format!("yet: {CUSTODY}. Nothing was changed. Keep using ElastOS 2.1");
                assert!(refused.contains(&words), "{name}: {refused}");
            }
            assert!(tree(home.path()) == before, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_look_that_fails_is_no_answer() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join("protected-content");
        std::fs::create_dir(&store).unwrap();
        // A link to itself fails for every account, also for one that may read all.
        std::os::unix::fs::symlink(HANDOFFS, store.join(HANDOFFS)).unwrap();
        let refused = format!("{:#}", refuse(home.path()).unwrap_err());
        assert!(refused.contains("could not check"), "{refused}");
        assert!(
            refused.contains(&format!("{HANDOFFS}, so nothing was changed.")),
            "{refused}"
        );
    }

    #[test]
    fn a_kit_says_what_stays_in_it() {
        let ours = json!({ "schema": "s", "people_identity": {}, "wallet_recovery_keys": [1] });
        assert_eq!(left_in_kit(&ours), None);
        // 2.1 writes the part into every kit, empty for who published nothing.
        let mut kit = ours.clone();
        kit["creator_recovery_wraps"] = json!([]);
        assert_eq!(left_in_kit(&kit), None);
        kit["creator_recovery_wraps"] = json!([{ "mint_id": "aa" }]);
        assert_eq!(
            left_in_kit(&kit).unwrap(),
            "Not everything in this Recovery Kit came back. This version of Home cannot use the keys of what you published in Creator. Keep this kit, and import it again when a later version can."
        );
        kit["of_tomorrow"] = json!({ "a": 1 });
        let said = left_in_kit(&kit).unwrap();
        assert!(
            said.contains("Creator and a part that this version does not know. Keep"),
            "{said}"
        );
    }
}
