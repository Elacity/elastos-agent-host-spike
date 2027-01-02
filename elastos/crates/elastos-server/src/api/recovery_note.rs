//! What Home knows about a person's Recovery Kit beside the protection record.
//!
//! An import brings the account back first and its Wallet accounts last. The note
//! stands from before the account is back until every Wallet account of the kit is
//! here, so a stop in between is told truthfully. After that it names the
//! accounts that this kit holds. It also names what the last saved kit had to go
//! without, and the accounts in the last whole one: what a kit has is told by its
//! own list and not by the clock, which can be put back. It keeps no address: an
//! account stands there as a digest that only the same person's same account gives.
//!
//! From a note that cannot be read nobody knows what the kit has. Then Home asks for a
//! new kit.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use elastos_wallet_contract::WipingJson;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const SCHEMA: &str = "elastos.recovery.kit-note/v1";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct KitNote {
    schema: String,
    /// One name for each import that has begun and has not ended, whatever its kit
    /// holds. One that was stopped, or did not bring everything, stays until another
    /// one is whole.
    under_way: BTreeSet<String>,
    /// Wallet accounts of an imported kit that are not here yet.
    waiting: BTreeSet<String>,
    /// Wallet accounts that came from the last imported kit.
    held: BTreeSet<String>,
    /// Wallet accounts in the last whole kit that this Home made. None in a note of an
    /// earlier Home, which knew only when that kit was made. That Home reads past this.
    /// Without it no account counts as saved, until the next whole kit.
    #[serde(skip_serializing_if = "Option::is_none")]
    saved: Option<BTreeSet<String>>,
    /// Parts that the last saved kit does not have.
    left_out: Vec<String>,
    /// The Profile of the last imported kit did not come back.
    profile_missing: bool,
}

impl KitNote {
    pub(super) fn unfinished(&self) -> bool {
        !self.under_way.is_empty() || !self.waiting.is_empty()
    }

    pub(super) fn lacks_a_part(&self) -> bool {
        !self.left_out.is_empty()
    }

    /// Whether this note names the accounts of any kit, imported or saved here. Without that
    /// Home asks for a new kit because it does not know the last one, not because of an address.
    pub(super) fn knows_a_kit(&self) -> bool {
        self.saved.is_some() || !self.held.is_empty()
    }

    pub(super) fn lost_its_profile(&self) -> bool {
        self.profile_missing
    }

    #[cfg(unix)]
    pub(super) fn holds(&self, principal_id: &str, account_id: &str) -> bool {
        self.held.contains(&digest(&[principal_id, account_id]))
    }

    /// Whether the last whole kit has this account, as far as this note says it, or `None`
    /// for a key without the name of its account.
    #[cfg(unix)]
    pub(super) fn saved_kit_has(&self, principal_id: &str, account_id: &str) -> Option<bool> {
        let Some(saved) = &self.saved else {
            return Some(false);
        };
        (!account_id.is_empty()).then(|| saved.contains(&digest(&[principal_id, account_id])))
    }
}

/// The clock, for the times that stand in a kit and in its record. A test can set it.
pub(super) fn now() -> u64 {
    #[cfg(test)]
    if let Some(now) = crate::test_clock::next() {
        return now;
    }
    crate::auth::now_ts()
}

fn digest(parts: &[&str]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    hex::encode(digest.finalize())
}

fn path(data_dir: &Path, principal_id: &str) -> anyhow::Result<PathBuf> {
    let name = format!("recovery-kit-note-{}.json", &digest(&[principal_id])[..32]);
    Ok(crate::auth::auth_state_path(data_dir)?.with_file_name(name))
}

pub(super) fn read(data_dir: &Path, principal_id: &str) -> KitNote {
    let read = || -> anyhow::Result<KitNote> {
        match std::fs::read(path(data_dir, principal_id)?) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(KitNote::default()),
            bytes => Ok(serde_json::from_slice(&bytes?)?),
        }
    };
    read().unwrap_or_else(|error| {
        tracing::warn!("Home cannot read its note about a Recovery Kit: {error:#}");
        KitNote {
            left_out: vec!["what this note said".to_owned()],
            ..KitNote::default()
        }
    })
}

/// Why this person gets no new Profile now, or `None`. Only an account without a
/// Profile is asked. Its kit may still bring one, and to everybody who knows that
/// one a new Profile is another person.
pub(super) fn refuses_a_new_profile(data_dir: &Path, principal_id: &str) -> Option<&'static str> {
    (read(data_dir, principal_id).unfinished())
        .then_some(say!("server.your_recovery_is_not_finished_so_home_makes"))
}

fn change(
    data_dir: &Path,
    principal_id: &str,
    change: impl FnOnce(&mut KitNote),
) -> anyhow::Result<()> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER
        .lock()
        .map_err(|_| anyhow::anyhow!("the Recovery Kit note is locked"))?;
    let before = read(data_dir, principal_id);
    let mut note = before.clone();
    change(&mut note);
    if note == before {
        return Ok(());
    }
    note.schema = SCHEMA.to_string();
    crate::auth_state_files::write_secret_json_atomic(&path(data_dir, principal_id)?, &note)
}

fn digests<'a>(
    principal_id: &str,
    accounts: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    accounts
        .into_iter()
        .map(|account| digest(&[principal_id, account]))
        .collect()
}

/// The imports that run in this Home now, by the names that the notes have for them.
static RUNNING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn running() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    RUNNING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One import, from its begin to its end. Two can run at once, and each ends for itself.
#[must_use]
pub(super) struct Import {
    name: String,
    /// The Wallet accounts that wait because of this import only.
    waits_for: BTreeSet<String>,
}

impl Drop for Import {
    fn drop(&mut self) {
        running().remove(&self.name);
    }
}

/// Before the account comes back, also for a kit without a Wallet account.
pub(super) fn import_begins(
    data_dir: &Path,
    principal_id: &str,
    accounts: &BTreeSet<String>,
) -> anyhow::Result<Import> {
    let mut import = Import {
        name: hex::encode(rand::random::<[u8; 16]>()),
        waits_for: digests(principal_id, accounts.iter().map(String::as_str)),
    };
    running().insert(import.name.clone());
    change(data_dir, principal_id, |note| {
        import
            .waits_for
            .retain(|account| !note.waiting.contains(account));
        note.waiting.extend(import.waits_for.iter().cloned());
        note.under_way.insert(import.name.clone());
    })?;
    Ok(import)
}

/// The import changed nothing, so nothing waits because of it.
pub(super) fn import_refused(data_dir: &Path, principal_id: &str, import: &Import) {
    tell(change(data_dir, principal_id, |note| {
        note.under_way.remove(&import.name);
        note.waiting
            .retain(|account| !import.waits_for.contains(account));
    }));
}

/// Whether the Profile of the kit came back, also when Wallet did not yet. A kit
/// without a Profile leaves a missing one missing.
pub(super) fn profile_came(data_dir: &Path, principal_id: &str, people: &str) {
    tell(change(data_dir, principal_id, |note| match people {
        "restored" => note.profile_missing = false,
        "incomplete" => note.profile_missing = true,
        _ => {}
    }));
}

/// What the kit itself says that it was saved without.
pub(super) fn parts_left_out<'a>(kit: &Value, known: [&'a str; 2]) -> Vec<&'a str> {
    let named = kit.pointer("/included/left_out").and_then(Value::as_array);
    let mut parts: Vec<&str> = known
        .into_iter()
        .filter(|part| named.is_some_and(|named| named.iter().any(|name| name == part)))
        .collect();
    if parts.is_empty() && named.is_some_and(|named| !named.is_empty()) {
        parts.push("a part of a later version");
    }
    parts
}

/// The import has ended: every Wallet account of the kit is here. `import` is none for a kit
/// that was here already. Another import that still runs keeps its own place in the note.
/// `left_out` names what the kit itself was saved without.
pub(super) fn wallet_came_back(
    data_dir: &Path,
    principal_id: &str,
    accounts: &BTreeSet<String>,
    left_out: &[&str],
    import: Option<&Import>,
) {
    let own = import.map(|import| &import.name);
    tell(change(data_dir, principal_id, |note| {
        let running = running();
        note.under_way
            .retain(|name| Some(name) != own && running.contains(name));
        note.held = digests(principal_id, accounts.iter().map(String::as_str));
        let held = &note.held;
        note.waiting.retain(|account| !held.contains(account));
        note.left_out = left_out.iter().map(|part| part.to_string()).collect();
    }));
}

/// The person has a kit that this Home made. A whole one holds `accounts`. One without
/// a part takes nothing away from the last whole one.
pub(super) fn kit_saved(
    data_dir: &Path,
    principal_id: &str,
    accounts: &BTreeSet<String>,
    left_out: &[&str],
) -> anyhow::Result<()> {
    change(data_dir, principal_id, |note| {
        note.held.clear();
        if left_out.is_empty() {
            note.saved = Some(digests(principal_id, accounts.iter().map(String::as_str)));
        }
        note.left_out = left_out.iter().map(|part| part.to_string()).collect();
    })
}

/// What the person asked for is done. Home then asks for a kit once too often,
/// and never once too little.
fn tell(noted: anyhow::Result<()>) {
    if let Err(error) = noted {
        tracing::warn!("Home could not write its note about a Recovery Kit: {error:#}");
    }
}

/// The parts of a Recovery Kit that this version writes and restores.
const KNOWN_KIT_PARTS: &str = "schema bundle_id principal_id localhost_root data_kit wallet_recovery_keys included created_at instructions people_identity creator_recovery_wraps";

/// What it knows inside them. `included` and `instructions` only describe the kit.
const KNOWN_INSIDE: [(&str, &str); 4] = [
    ("data_kit", "schema kit_id protector_id principal_id localhost_root data_key_id recovery_phrase salt nonce wrapped_data_key encrypted_root_descriptor crypto created_at instructions"),
    ("people_identity", "schema profile_authority_bundle contact_store_state profile_contact_store_state identity_key_store_state identity_renewal_notice blocked_people"),
    ("creator_recovery_wraps", "mint_id canonical_creator_recovery_wrap"),
    ("wallet_recovery_keys", "schema account_id label chain_namespace address secret_type private_key_hex note"),
];

const LEFT_IN_KIT: &str = say!("server.not_everything_in_this_recovery_kit_came_back");

/// This version cannot check the keys of the kit, so it takes nothing from it.
#[derive(Debug)]
pub(crate) struct KitOfALaterVersion;

impl std::fmt::Display for KitOfALaterVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.a_later_version_of_home_made_this_recovery"))
    }
}

impl std::error::Error for KitOfALaterVersion {}

/// Every format of a kit and its parts has version 1 here, but for the Profile.
pub(super) fn is_later(part: &Value) -> bool {
    is_later_than(part, 1)
}

/// Version 2 of a Profile is one whose identity key was exchanged.
pub(super) fn is_later_profile(people_identity: &Value) -> bool {
    is_later(people_identity) || is_later_than(&people_identity["profile_authority_bundle"], 2)
}

fn is_later_than(part: &Value, known: u32) -> bool {
    let version = (part["schema"].as_str()).and_then(|schema| schema.rsplit_once("/v"));
    version.is_some_and(|(_, number)| number.parse::<u32>().is_ok_and(|number| number > known))
}

/// The kit, its key or the ciphers of that key are of a kind that is not known here.
pub(super) fn has_later_keys(kit: &Value) -> bool {
    use elastos_runtime::auth::{
        validate_principal_root_crypto_profile, PrincipalRootCryptoProfileV1,
    };
    let key = &kit["data_kit"];
    let later_cipher = match PrincipalRootCryptoProfileV1::deserialize(&key["crypto"]) {
        Ok(crypto) => validate_principal_root_crypto_profile(&crypto).is_err(),
        Err(error) => error.to_string().starts_with("unknown field"),
    };
    later_cipher || is_later(kit) || is_later(key)
}

/// Why a kit is refused that does not say whose it is.
#[cfg(unix)]
pub(crate) fn names_nobody(bundle: Option<&Value>, package: Option<&Value>) -> anyhow::Error {
    let later = bundle.is_some_and(has_later_keys)
        || package.is_some_and(super::recovery_kit_password::is_later_package);
    if later {
        return KitOfALaterVersion.into();
    }
    anyhow::anyhow!("full recovery bundle missing principal_id")
}

/// Wallet here opens only this kind of key, for these chains. A key without one of
/// these fields is damaged, and Wallet says so.
fn wallet_knows(key: &Value) -> bool {
    let chain = key["chain_namespace"].as_str().unwrap_or("eip155");
    ["elastos.wallet.recovery-key/v1", ""].contains(&key["schema"].as_str().unwrap_or_default())
        && ["secp256k1_private_key_hex", ""]
            .contains(&key["secret_type"].as_str().unwrap_or_default())
        && (chain.split(':').next() == Some("eip155")
            || chain == "bip122:000000000019d6689c085ae165831e93")
}

/// Whether the person of the kit has a Profile on this Home that it can read.
fn has_own_profile(home: &Path, kit: &Value) -> bool {
    let name = |field: &str| kit[field].as_str().unwrap_or_default();
    let (person, root) = (name("principal_id"), name("localhost_root"));
    let profile =
        crate::collaboration_profile_authority::load_profile_authority(home, person, root);
    matches!(profile, Ok(Some(_)))
}

/// Takes out of a Recovery Kit what this version does not know, so that every check
/// after it sees only what it can check, and says for the owner what stays in the kit.
/// `own_home` is given where the person's own Profile on that Home is enough: a later
/// one then stays in the kit as well.
pub(super) fn leave_unknown_in_kit(kit: &mut Value, own_home: Option<&Path>) -> Option<String> {
    let mut left = BTreeSet::new();
    let people = &kit["people_identity"];
    if is_later_profile(people) && own_home.is_some_and(|home| has_own_profile(home, kit)) {
        if let Some(kit) = kit.as_object_mut() {
            drop(kit.remove("people_identity").map(WipingJson::from));
        }
        left.insert("people_identity".to_owned());
    }
    let mut keep = |part: &mut Value, known: &str| {
        let Some(fields) = part.as_object_mut() else {
            return;
        };
        let unknown = |name: &&String| !known.split(' ').any(|known| known == *name);
        let unknown: Vec<_> = fields.keys().filter(unknown).cloned().collect();
        for name in unknown {
            let value = WipingJson::from(fields.remove(&name).unwrap_or_default());
            if ![Value::Null, json!([]), json!({})].contains(&*value) {
                left.insert(name);
            }
        }
    };
    keep(kit, KNOWN_KIT_PARTS);
    for (part, known) in KNOWN_INSIDE {
        match kit.get_mut(part) {
            Some(Value::Array(entries)) => entries.iter_mut().for_each(|entry| keep(entry, known)),
            Some(part) => keep(part, known),
            None => {}
        }
    }
    if let Some(Value::Array(keys)) = kit.get_mut("wallet_recovery_keys") {
        let (known, other): (Vec<_>, _) = std::mem::take(keys).into_iter().partition(wallet_knows);
        *keys = known;
        if *WipingJson::from(Value::Array(other)) != json!([]) {
            left.insert("wallet_recovery_keys".to_owned());
        }
    }
    if let Some(Value::Object(people)) = kit.get_mut("people_identity") {
        for name in [
            "contact_store_state",
            "profile_contact_store_state",
            "blocked_people",
            "identity_key_store_state",
            "identity_renewal_notice",
        ] {
            if people.get(name).is_some_and(is_later) {
                drop(people.remove(name).map(WipingJson::from));
                left.insert(name.to_owned());
            }
        }
    }
    // The names come out of a file, so only plain words are shown.
    let plain = |name: &&String| {
        let ours = |word| !["did", "carrier", "network", "internet"].contains(&word);
        let letters = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_');
        (1..=40).contains(&name.len()) && name.bytes().all(letters) && name.split('_').all(ours)
    };
    let names: Vec<_> = (left.iter().filter(plain).take(3))
        .map(|name| format!("\"{}\"", name.replace('_', " ")))
        .collect();
    let named = match names.is_empty() {
        true => String::new(),
        false => format!(
            say!("server.in_the_file_it_is_called_names"),
            names = names.join(" and ")
        ),
    };
    (!left.is_empty()).then(|| format!("{LEFT_IN_KIT}{named}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One import after another, and one that was refused before it changed anything.
    #[test]
    fn an_import_is_unfinished_from_its_begin_to_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let (dir, person) = (dir.path(), "person:a");
        crate::auth::store_test_human_principal(dir, person);
        let waits = || refuses_a_new_profile(dir, person).is_some();
        let (none, one) = (BTreeSet::new(), BTreeSet::from(["wallet:a".to_string()]));
        let begins = |accounts| import_begins(dir, person, accounts).unwrap();
        let ends = |accounts, import: &Import| {
            wallet_came_back(dir, person, accounts, &[], Some(import));
        };
        assert!(!waits());
        for accounts in [&none, &one] {
            let import = begins(accounts);
            assert!(waits(), "{accounts:?}");
            import_refused(dir, person, &import);
            assert!(!waits(), "{accounts:?}");
            // One was stopped, and the next one brings everything.
            drop(begins(accounts));
            assert!(waits(), "{accounts:?}");
            ends(accounts, &begins(accounts));
            assert!(!waits(), "{accounts:?}");
        }
        // The end of another kit is not the end of one that has keys to come.
        drop(begins(&one));
        ends(&none, &begins(&none));
        assert!(waits());
    }

    /// An update can be taken back. The earlier Home reads all that it knows, and what it
    /// writes back has no list, so this Home asks for a kit once more.
    #[test]
    fn an_earlier_home_writes_the_note_back_without_the_list() {
        #[derive(Default, Serialize, Deserialize)]
        #[serde(default)]
        struct Earlier {
            schema: String,
            under_way: BTreeSet<String>,
            waiting: BTreeSet<String>,
            held: BTreeSet<String>,
            left_out: Vec<String>,
            profile_missing: bool,
        }
        let dir = tempfile::tempdir().unwrap();
        let (dir, person) = (dir.path(), "person:a");
        crate::auth::store_test_human_principal(dir, person);
        let accounts = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        kit_saved(dir, person, &accounts(&["a"]), &[]).unwrap();
        // A poorer kit after it changes nothing about the whole one.
        kit_saved(dir, person, &accounts(&[]), &["wallet_keys"]).unwrap();
        drop(import_begins(dir, person, &accounts(&["b"])).unwrap());
        let ours = read(dir, person);
        assert!(ours.lacks_a_part() && ours.unfinished());
        let has = |account| {
            ours.saved
                .as_ref()
                .unwrap()
                .contains(&digest(&[person, account]))
        };
        assert!(has("a") && !has("b"));

        let path = path(dir, person).unwrap();
        let earlier: Earlier = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(earlier.left_out, ["wallet_keys"]);
        std::fs::write(&path, serde_json::to_vec(&earlier).unwrap()).unwrap();
        let back = read(dir, person);
        assert_eq!(back.saved, None);
        assert_eq!(
            KitNote {
                saved: None,
                ..ours
            },
            back
        );
    }

    /// It can have named a part that the kit lacks. So Home asks for a kit until the next
    /// whole one is saved.
    #[test]
    fn a_note_that_cannot_be_read_is_not_a_whole_kit() {
        let dir = tempfile::tempdir().unwrap();
        let (dir, person) = (dir.path(), "person:a");
        crate::auth::store_test_human_principal(dir, person);
        assert!(!read(dir, person).lacks_a_part(), "there is no note yet");
        kit_saved(dir, person, &BTreeSet::new(), &["wallet_keys"]).unwrap();
        std::fs::write(path(dir, person).unwrap(), "damaged").unwrap();
        assert!(read(dir, person).lacks_a_part());
        kit_saved(dir, person, &BTreeSet::new(), &[]).unwrap();
        assert!(!read(dir, person).lacks_a_part());
    }

    /// Two imports at once. Neither end, whole or refused, ends the other one.
    #[test]
    fn of_two_imports_each_ends_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (dir, person) = (dir.path(), "person:a");
        crate::auth::store_test_human_principal(dir, person);
        let waits = || refuses_a_new_profile(dir, person).is_some();
        let (none, one) = (BTreeSet::new(), BTreeSet::from(["wallet:a".to_string()]));
        let begins = |accounts| import_begins(dir, person, accounts).unwrap();
        for how in ["here already", "whole", "refused"] {
            let first = begins(&none);
            let second = (how != "here already").then(|| begins(&none));
            match &second {
                Some(second) if how == "refused" => import_refused(dir, person, second),
                second => wallet_came_back(dir, person, &none, &[], second.as_ref()),
            }
            assert!(waits(), "{how}: the first one still runs");
            wallet_came_back(dir, person, &none, &[], Some(&first));
            assert!(!waits(), "{how}");
        }
        // Both hold the same key. Without the second one it still waits for the first.
        let first = begins(&one);
        import_refused(dir, person, &begins(&one));
        assert!(read(dir, person).waiting.len() == 1 && waits());
        import_refused(dir, person, &first);
        assert!(!waits());
    }

    #[test]
    fn a_kit_says_when_something_stays_in_it() {
        let ours = json!({ "schema": "s", "people_identity": {}, "wallet_recovery_keys": [1] });
        assert_eq!(left_in_kit(&ours), None);
        // 2.1 writes Creator's keys into every kit, empty for who published nothing.
        let mut kit = ours.clone();
        for wraps in [json!([]), json!([{ "mint_id": "aa" }])] {
            kit["creator_recovery_wraps"] = wraps;
            assert_eq!(left_in_kit(&kit), None);
        }
        for nothing in [json!({}), json!([]), Value::Null] {
            kit["of_tomorrow"] = nothing;
            assert_eq!(left_in_kit(&kit), None);
        }
        let named = format!("{LEFT_IN_KIT} In the file it is called \"of tomorrow\".");
        for part in [
            json!({ "a": 1 }),
            json!([1]),
            json!("a"),
            json!(0),
            json!(false),
        ] {
            kit["of_tomorrow"] = part;
            assert_eq!(left_in_kit(&kit).as_ref(), Some(&named));
        }
        // A name out of the file is shown only when it is plain words, and never many.
        for (names, end) in [
            (
                vec!["<b>", "did_of_tomorrow", "Press Buy now"],
                "that part.",
            ),
            (
                vec!["a", "b", "c", "d"],
                "called \"a\" and \"b\" and \"c\".",
            ),
        ] {
            let mut kit = ours.clone();
            for name in names {
                kit[name] = json!(1);
            }
            let left = left_in_kit(&kit).unwrap();
            assert!(
                left.starts_with(LEFT_IN_KIT) && left.ends_with(end),
                "{left}"
            );
        }
    }

    /// The people somebody blocked are a part of every kit, and this version takes
    /// them all back.
    #[test]
    fn blocked_people_do_not_stay_in_the_kit() {
        let mut kit = json!({ "people_identity": {
            "schema": "s", "profile_authority_bundle": { "a": 1 },
            "contact_store_state": { "a": 1 }, "profile_contact_store_state": { "a": 1 },
            "blocked_people": { "schema": "elastos.people.blocked/v1", "people": [] },
        } });
        let before = kit.clone();
        assert_eq!(leave_unknown_in_kit(&mut kit, None), None);
        assert_eq!(kit, before);
        kit["people_identity"]["blocked_people"]["schema"] = "elastos.people.blocked/v2".into();
        assert!(leave_unknown_in_kit(&mut kit, None).is_some());
        assert_eq!(kit["people_identity"].get("blocked_people"), None);
    }

    /// A refused kit takes nothing away from the import that waits for Wallet.
    #[test]
    fn a_refused_kit_leaves_only_what_waited_before() {
        let home = tempfile::tempdir().unwrap();
        let (dir, person) = (home.path(), "person:local:one");
        let folder = crate::auth::auth_state_path(dir).unwrap();
        std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
        let accounts = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let first = import_begins(dir, person, &accounts(&["a", "b"])).unwrap();
        assert_eq!(first.waits_for.len(), 2);
        let second = import_begins(dir, person, &accounts(&["b", "c"])).unwrap();
        assert_eq!(second.waits_for.len(), 1);
        import_refused(dir, person, &second);
        assert_eq!(read(dir, person).waiting, first.waits_for);
        wallet_came_back(dir, person, &accounts(&["a", "b"]), &[], Some(&first));
        assert!(!read(dir, person).unfinished());
    }

    fn left_in_kit(kit: &Value) -> Option<String> {
        leave_unknown_in_kit(&mut kit.clone(), None)
    }
}
