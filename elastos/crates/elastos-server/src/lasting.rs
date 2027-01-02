//! Goods that last, for the owner of a Home: a copy of an installed app that
//! needs nobody to be opened again, and clear words about a maker who does not
//! answer. Off until the owner sets [`ENABLED_CONFIG_KEY`]. With the switch off
//! nothing here is written and nothing is shown.
//!
//! A copy grants nothing. Opening one takes the checks and the approvals that
//! every other way to an app takes. See docs/LASTING_GOODS.md.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::{CheckedBundle, LabCid};
use elastos_common::CapsuleManifest;
use serde::{Deserialize, Serialize};

use crate::app_install::InstalledAppRecord;
use crate::bundle_admission::{
    admit_bundle_manifest, bundle_signature_path, bundle_slot, short_key, verified_bundle_signer,
    BundleRefusal, CLOSURE_MAX_MEMBERS, MAX_SIGNATURE_FILE_BYTES,
};
use crate::runtime::shared_home_bundle_and_trust_dir;
use crate::stage_cmd::staged_bundle;

pub const ENABLED_CONFIG_KEY: &str = "lasting_goods";
const HOW_TO_TURN_ON: &str =
    "This is a first version, and it is off. To try it, run: elastos config set lasting_goods true";

/// `lasting_goods` in this Home's config; off when absent or unreadable.
pub fn enabled(data_dir: &Path) -> bool {
    crate::config_file::read(&shared_home_bundle_and_trust_dir(data_dir))
        .ok()
        .and_then(|config| config.get(ENABLED_CONFIG_KEY)?.as_bool())
        .unwrap_or(false)
}

pub fn require_enabled(data_dir: &Path) -> Result<()> {
    ensure!(enabled(data_dir), HOW_TO_TURN_ON);
    Ok(())
}

// ---------------------------------------------------------------------------
// The maker of an app: since when nobody answers.

pub(crate) const MAKERS_FILE: &str = "ElastOS/System/lasting-makers.json";
const MAKERS_SCHEMA: &str = "elastos.lasting.makers/v1";
const MAX_MAKERS_BYTES: u64 = 256 * 1024;
const DAY: u64 = 24 * 60 * 60;
/// A maker counts as silent after so many days on which Home asked and nobody
/// answered. Days on which this Home was switched off blame nobody.
const SILENT_DAYS: u32 = 30;
const PERHAPS_GONE_AFTER: u64 = 365 * DAY;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Maker {
    /// When the maker last answered this Home.
    heard_at: Option<u64>,
    /// The first question since then that got no answer.
    silent_since: Option<u64>,
    /// On how many days Home asked in vain since then, and the last of them.
    silent_days: u32,
    last_silent_day: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Makers {
    schema: String,
    makers: BTreeMap<String, Maker>,
}

fn read_makers(dir: &Path) -> Result<BTreeMap<String, Maker>> {
    use std::io::Read as _;
    let file = match std::fs::File::open(dir.join(MAKERS_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_MAKERS_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_MAKERS_BYTES, "too large");
    let makers: Makers = serde_json::from_slice(&bytes)?;
    ensure!(makers.schema == MAKERS_SCHEMA, "unknown format");
    Ok(makers.makers)
}

/// Home asked the makers of its apps. A failure here costs dates and nothing else.
pub(crate) fn after_a_round(data_dir: &Path, answers: &[(String, Option<bool>)]) {
    if let Err(error) = note_answers(data_dir, answers, now()) {
        tracing::warn!("Home did not keep when the makers of its apps answered: {error:#}");
    }
}

/// What came of one round of questions: the maker of each installed app, and
/// whether an answer came. `None` is a maker whom Home did not ask. A maker who
/// is not in the round has no app here any more and is forgotten.
fn note_answers(data_dir: &Path, answers: &[(String, Option<bool>)], now: u64) -> Result<()> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let path = dir.join(MAKERS_FILE);
    if !enabled(&dir) || (answers.is_empty() && !path.exists()) {
        return Ok(());
    }
    // Nothing but these dates is lost when the file is damaged.
    let mut makers = read_makers(&dir).unwrap_or_default();
    makers.retain(|did, _| answers.iter().any(|(asked, _)| asked == did));
    for (did, answered) in answers {
        let Some(answered) = answered else { continue };
        let maker = makers.entry(did.clone()).or_default();
        if *answered {
            *maker = Maker {
                heard_at: Some(now),
                ..Maker::default()
            };
        } else {
            maker.silent_since.get_or_insert(now);
            if maker.silent_days == 0 || maker.last_silent_day != now / DAY {
                maker.silent_days = maker.silent_days.saturating_add(1);
                maker.last_silent_day = now / DAY;
            }
        }
    }
    let makers = Makers {
        schema: MAKERS_SCHEMA.into(),
        makers,
    };
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    elastos_common::durable_file::replace(
        &path,
        &serde_json::to_vec_pretty(&makers)?,
        Some(0o600),
    )?;
    Ok(())
}

/// `3 March 2029`, from seconds since 1970.
fn day_in_words(seconds: u64) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    // The civil calendar in eras of 400 years, each beginning on 1 March.
    let days = seconds / DAY + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 2, 0)
    } else {
        (month - 10, 1)
    };
    let year = year + era * 400 + next;
    format!("{day} {} {year}", MONTHS[month as usize])
}

/// What a person should know about the maker of this app, if there is anything.
fn words(maker: Option<&Maker>, has_address: bool, now: u64) -> Option<String> {
    const KEEPS: &str = say!("server.the_app_goes_on_working_as_it_is");
    if !has_address {
        return Some(format!(
            "This app came to your Home from a folder, and Home does not know where to ask its maker for news. {KEEPS}"
        ));
    }
    let maker = maker?;
    let since = maker.silent_since?;
    if maker.silent_days < SILENT_DAYS {
        return None;
    }
    let day = day_in_words(since);
    Some(if now.saturating_sub(since) < PERHAPS_GONE_AFTER {
        format!(
            say!("server.the_maker_of_this_app_has_not_answered_your"),
            day = day,
            KEEPS = KEEPS
        )
    } else {
        format!(
            say!("server.the_maker_of_this_app_has_not_answered_your_2"),
            day = day,
            KEEPS = KEEPS
        )
    })
}

/// The words for each installed app, or nothing while the switch is off.
pub(crate) struct MakerNotes {
    makers: BTreeMap<String, Maker>,
    now: u64,
}

impl MakerNotes {
    pub(crate) fn read(data_dir: &Path, now: u64) -> Option<Self> {
        let dir = shared_home_bundle_and_trust_dir(data_dir);
        enabled(&dir).then(|| Self {
            makers: read_makers(&dir).unwrap_or_default(),
            now,
        })
    }

    pub(crate) fn about(&self, data_dir: &Path, app: &InstalledAppRecord) -> Option<String> {
        let did = &app.publisher_did;
        let asked = crate::app_catalog_sync::publisher_catalog_source(data_dir, did).is_ok();
        words(self.makers.get(did), asked, self.now)
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// One line for each installed app.
pub fn list(data_dir: &Path) -> Result<Vec<String>> {
    require_enabled(data_dir)?;
    let notes = MakerNotes::read(data_dir, now());
    let apps = crate::app_install::list_installed_apps(data_dir)?;
    Ok(apps
        .iter()
        .map(|app| {
            let note = notes.as_ref().and_then(|notes| notes.about(data_dir, app));
            let heard = || {
                let maker = notes.as_ref()?.makers.get(&app.publisher_did)?;
                let day = day_in_words(maker.heard_at?);
                Some(format!(
                    say!("server.its_maker_last_answered_on_day"),
                    day = day
                ))
            };
            let note = note.or_else(heard);
            let note =
                note.unwrap_or_else(|| say!("server.home_has_not_heard_from_its_maker_yet").into());
            format!("{} {}: {note}", app.app_name, app.active_version)
        })
        .collect())
}

// ---------------------------------------------------------------------------
// A copy to keep.

const BUNDLE: &str = "bundle";
const SIGNATURE: &str = "bundle.sig.json";
/// The apps and viewers that the app needs, each in a folder named by its CID.
const NEEDS: &str = "needs";
const READ_ME: &str = "READ-ME.txt";

/// One bundle of a copy that holds what its maker signed.
struct Member {
    bundle: CheckedBundle,
    signature: Vec<u8>,
    signer_did: String,
    /// Name and CID of what it needs.
    pins: Vec<(String, String)>,
    manifest: CapsuleManifest,
}

fn read_member(files: &Path, signature: &Path) -> Result<Member> {
    use std::io::Read as _;
    let bundle = staged_bundle(files)?;
    let signer_did = verified_bundle_signer(signature, &bundle.cid())?;
    let mut bytes = Vec::new();
    std::fs::File::open(signature)?
        .take(MAX_SIGNATURE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let admitted = admit_bundle_manifest(&bundle)?;
    Ok(Member {
        signature: bytes,
        signer_did,
        pins: admitted.pins,
        manifest: admitted.manifest,
        bundle,
    })
}

/// The app and everything it needs, the app first. `find` names the files and
/// the signature of a CID.
fn members(
    root: Member,
    find: impl Fn(&LabCid) -> (PathBuf, PathBuf),
) -> Result<Vec<(String, Member)>> {
    let mut found = vec![(root.bundle.cid().to_string(), root)];
    let mut at = 0;
    while at < found.len() {
        for (name, cid) in found[at].1.pins.clone() {
            if found.iter().any(|(known, _)| *known == cid) {
                continue;
            }
            ensure!(
                found.len() < CLOSURE_MAX_MEMBERS,
                say!("server.this_app_needs_too_many_others")
            );
            let (files, signature) = find(&cid.parse()?);
            let member = read_member(&files, &signature).with_context(|| {
                format!("This app needs \"{name}\", which is missing or damaged")
            })?;
            ensure!(
                member.bundle.cid().to_string() == cid,
                say!("server.this_app_needs_name_and_another_one_lies_in"),
                name = name
            );
            found.push((cid, member));
        }
        at += 1;
    }
    Ok(found)
}

fn write_member(folder: &Path, member: &Member) -> Result<()> {
    for entry in member.bundle.entries() {
        // The walk refused every path with an empty, `.` or `..` part.
        let path = folder.join(BUNDLE).join(&entry.path);
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        std::fs::write(path, &entry.content)?;
    }
    std::fs::write(folder.join(SIGNATURE), &member.signature)?;
    Ok(())
}

fn read_me(root: &Member, needs: usize) -> String {
    let (name, version) = (&root.manifest.name, &root.manifest.version);
    let cid = root.bundle.cid();
    let key = short_key(&root.signer_did);
    let others = match needs {
        0 => String::new(),
        _ => format!("{NEEDS}/          what the app needs, each with its own signature\n"),
    };
    format!(
        "{name} {version}, a copy to keep\n\
         \n\
         This folder holds an app for ElastOS as its maker signed it. It needs nobody\n\
         to be opened: not its maker, no shop and no server.\n\
         \n\
         To open it you need the ElastOS that made this copy, or a later one that still\n\
         has the command \"elastos lasting\":\n\
         \n\
         \x20 elastos lasting check <this folder>\n\
         \x20 elastos lasting open <this folder>\n\
         \n\
         The owner of that Home approves the maker's key and the app, as always. The\n\
         files that you saved with the app are not in this folder.\n\
         \n\
         What is here\n\
         \n\
         {BUNDLE}/         the app: capsule.json describes it, the .wasm file is its program\n\
         {SIGNATURE} the maker's signature\n\
         {others}\
         \n\
         To check it without ElastOS\n\
         \n\
         1. The app's name is made from its bytes: {cid}\n\
         \x20  It is the CID (version 1, base32) that IPFS gives the folder {BUNDLE}/ with\n\
         \x20  sha2-256, raw leaves, pieces of 262144 bytes and at most 174 links.\n\
         2. The maker signed that name with Ed25519. The signed bytes are the SHA-256 of\n\
         \x20  the text elastos.capsule.bundle.v1, one zero byte, and the name.\n\
         3. The maker's public key is in {SIGNATURE}: the part that begins with\n\
         \x20  z6Mk. After the z it is base58 of the bytes ed 01 and the 32 bytes of the key.\n\
         \x20  Home shows it as {key}, the first 8 bytes of its SHA-256.\n\
         4. The program is a WebAssembly component. capsule.json names each interface it\n\
         \x20  was built for by the SHA-256 of its text.\n"
    )
}

/// What [`keep`] wrote.
#[derive(Debug)]
pub struct Kept {
    pub folder: PathBuf,
    pub cid: String,
    pub needs: usize,
}

/// Puts an installed app into a new folder, with every signature and all that it
/// needs. It reads this Home's store and asks nobody.
pub fn keep(data_dir: &Path, name: &str, maker: Option<&str>, into: &Path) -> Result<Kept> {
    require_enabled(data_dir)?;
    let mut apps: Vec<_> = crate::app_install::list_installed_apps(data_dir)?
        .into_iter()
        .filter(|app| app.app_name == name)
        .filter(|app| maker.is_none_or(|did| did == app.publisher_did))
        .collect();
    let app = apps
        .pop()
        .context(say!("server.this_app_is_not_installed"))?;
    ensure!(
        apps.is_empty(),
        say!("server.two_publishers_have_an_app_of_this_name")
    );
    let store = shared_home_bundle_and_trust_dir(data_dir);
    let place = |cid: &LabCid| (bundle_slot(&store, cid), bundle_signature_path(&store, cid));
    let (files, signature) = place(&app.active_cid.parse()?);
    let root = read_member(&files, &signature).context("Home's own copy of this app is damaged")?;
    ensure!(
        root.bundle.cid().to_string() == app.active_cid && root.signer_did == app.publisher_did,
        say!("server.homes_own_copy_of_this_app_is_not_the_one")
    );
    let members = members(root, place)?;

    let folder = into.join(format!("{name}-{}", app.active_version));
    ensure!(
        std::fs::symlink_metadata(&folder).is_err(),
        say!("server.folder_exists_already_a_copy_is_never_written"),
        folder = folder.display()
    );
    let half = tempfile::Builder::new()
        .prefix(".keeping-")
        .tempdir_in(into)
        .with_context(|| format!("{} cannot be written to", into.display()))?;
    write_member(half.path(), &members[0].1)?;
    for (cid, member) in &members[1..] {
        write_member(&half.path().join(NEEDS).join(cid), member)?;
    }
    let needs = members.len() - 1;
    std::fs::write(half.path().join(READ_ME), read_me(&members[0].1, needs))?;
    #[cfg(unix)]
    crate::setup::sync_tree(half.path())?;
    // Only a copy that can be opened again gets its name.
    let written = check(half.path())?;
    ensure!(
        written.cid == app.active_cid,
        say!("server.the_copy_is_not_whole")
    );
    // A temporary folder is closed to others. A copy is for passing on.
    let half = half.keep();
    let named = (|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&half, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&half, &folder)
    })();
    if let Err(error) = named {
        let _ = std::fs::remove_dir_all(&half);
        return Err(error.into());
    }
    Ok(Kept {
        folder,
        cid: app.active_cid,
        needs,
    })
}

/// A copy whose files and signatures hold.
#[derive(Debug)]
pub struct Checked {
    pub name: String,
    pub version: String,
    pub cid: String,
    pub maker_did: String,
    /// The short form of the maker's key, as Home shows it.
    pub maker_key: String,
    /// What it needs, what is needed first at the front: files and signature.
    pub needs: Vec<(PathBuf, PathBuf)>,
    pub files: PathBuf,
    pub signature: PathBuf,
    /// What somebody else has to be there for.
    pub leans_on: Vec<String>,
}

/// Checks a copy with nothing but the copy and this program.
pub fn check(folder: &Path) -> Result<Checked> {
    let (files, signature) = (folder.join(BUNDLE), folder.join(SIGNATURE));
    ensure!(
        files.is_dir() && signature.is_file(),
        say!("server.there_is_no_kept_app_in_folder"),
        folder = folder.display()
    );
    let needed = |cid: &LabCid| {
        let place = folder.join(NEEDS).join(cid.to_string());
        (place.join(BUNDLE), place.join(SIGNATURE))
    };
    let root = read_member(&files, &signature).map_err(in_words)?;
    let mut members = members(root, needed)?;
    let (cid, root) = members.remove(0);
    let key = crate::crypto::decode_did_key(&root.signer_did)?;
    let mut needs = Vec::new();
    for (cid, _) in members.iter().rev() {
        needs.push(needed(&cid.parse()?));
    }
    Ok(Checked {
        name: root.manifest.name.clone(),
        version: root.manifest.version.clone(),
        cid,
        maker_key: crate::publisher_key::fingerprint(&key),
        maker_did: root.signer_did,
        needs,
        files,
        signature,
        leans_on: leans_on(&root.manifest),
    })
}

fn in_words(error: anyhow::Error) -> anyhow::Error {
    let said = match error.downcast_ref::<BundleRefusal>() {
        Some(BundleRefusal::SignatureNamesAnotherCid { .. }) => {
            say!("server.the_files_of_this_app_are_not_the_ones_its")
        }
        Some(BundleRefusal::SignatureNotAccepted | BundleRefusal::SignatureUnparsed(_)) => {
            say!("server.the_makers_signature_on_this_app_does_not")
        }
        Some(BundleRefusal::ManifestInvalid(_)) => {
            say!("server.this_elastos_cannot_run_this_app_the_app_may")
        }
        Some(BundleRefusal::ManifestFieldRefused(_)) => {
            say!("server.this_elastos_takes_no_such_app_from_a_folder")
        }
        _ => return error,
    };
    error.context(said)
}

/// What an app asks for that is not on the owner's own computer. An empty list
/// is an app that needs nobody.
fn leans_on(manifest: &CapsuleManifest) -> Vec<String> {
    let mut words = Vec::new();
    if manifest.access.is_some() {
        words.push(say!("server.it_is_a_paid_app_at_each_start_it_asks_for").into());
    }
    let mut services: Vec<&str> = Vec::new();
    for ask in &manifest.asks {
        let own = ["localhost://Users/", "localhost://people/self/"];
        if own.iter().any(|own| ask.resource.starts_with(own)) {
            continue;
        }
        if ask.resource.starts_with("elastos://messaging/") {
            services.push("messages to other people, who need a Home that answers");
        } else {
            services.push(&ask.resource);
        }
    }
    services.sort_unstable();
    services.dedup();
    words.extend(
        services
            .iter()
            .map(|service| format!(say!("server.it_uses_service"), service = service)),
    );
    words
}

#[cfg(test)]
#[path = "lasting_tests.rs"]
mod tests;
