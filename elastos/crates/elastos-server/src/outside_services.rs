//! Services that other makers offer.
//!
//! A service answers questions of apps. It is a program of its own, in a signed
//! bundle of its own, and Home runs it in the closed box of [`ProviderBridge`]:
//! it has one folder for itself and nothing else. It gets no key, reaches no
//! file of a person and no other computer, and it starts only after an
//! administrator of this Home said yes to exactly this bundle.
//!
//! Its name carries its maker's key (see [`names`]). So it cannot take a name of
//! Home's own or of another maker, and an app that asks for the name always
//! means this maker's service. A service with any other name comes with Home's
//! release or not at all.
//!
//! [`ProviderBridge`]: elastos_runtime::provider::ProviderBridge

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use elastos_bundle_identity::CheckedBundle;
use elastos_common::localhost::canonicalize_resource_uri;
use elastos_common::outside_service as names;
use elastos_common::{ManifestAsk, ProviderAuthority, ProviderRight};
use elastos_runtime::capability::Action;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bundle_admission::{AdmittedBundle, BundleKind, BundleRefusal};
use crate::signed_form::{self as form, Methods};

pub(crate) mod calls;
pub(crate) mod kept;
pub(crate) mod limits;

/// What one Home runs of other makers, and of one of them.
pub(crate) const MAX_SERVICES: usize = 32;
pub(crate) const MAX_OF_ONE_MAKER: usize = 8;
const MAX_OPERATIONS: usize = 64;
const MAX_REASON_CHARS: usize = 400;
/// Its programs, one for each kind of computer: `programs/<computer>/<file>`.
pub(crate) const PROGRAMS: &str = "programs/";
/// The computers a program can be made for, by the name of its folder, with the
/// words for a person.
const COMPUTERS: [(&str, &str); 4] = [
    ("darwin-arm64", "Mac with Apple silicon"),
    ("darwin-amd64", "Mac with an Intel processor"),
    ("linux-arm64", "Linux on ARM"),
    ("linux-amd64", "Linux on Intel or AMD"),
];

const ONLY_ITS_BOX: &str = say!("server.this_service_asks_for_more_than_a_folder_of");
const OTHER_COMPUTER: &str = say!("server.this_service_is_not_made_for_this_kind_of");
const NOT_ITS_NAME: &str = say!("server.this_name_belongs_to_another_publisher");
const UNKNOWN_MAKER: &str = say!("server.home_does_not_know_where_the_publisher_of");

/// A service of another maker, from the bytes its maker signed. A notice in
/// Marketplace carries it as well, and Home compares the two.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Service {
    /// The whole name, as an app asks for it.
    pub name: String,
    /// The part of the name that the maker chose. It is the bundle's name too.
    pub word: String,
    pub version: String,
    pub publisher_did: String,
    pub description: Option<String>,
    /// The maker's own words about what it is for.
    pub reason: String,
    /// Each operation with the one action that a person allows for it.
    pub operations: BTreeMap<String, Action>,
    /// What each of them takes and gives, as its maker signed it. A service from
    /// before says nothing of it, and then this is empty.
    #[serde(default, skip_serializing_if = "Methods::is_empty")]
    pub methods: Methods,
    pub keeps_files: bool,
    /// The computers it has a program for.
    pub computers: Vec<String>,
    /// The path of a program without the computer's folder.
    file: String,
}

fn refused(why: impl Into<String>) -> BundleRefusal {
    BundleRefusal::ServiceRefused(why.into())
}

/// The digits of a maker's key in the names of their services.
pub(crate) fn maker(publisher_did: &str) -> anyhow::Result<String> {
    let key = crate::crypto::decode_did_key(publisher_did)?;
    let digits = hex::encode(Sha256::digest(key.as_bytes()));
    Ok(digits[..names::MAKER_DIGITS].to_owned())
}

/// The whole name of this maker's service.
pub fn full_name(publisher_did: &str, word: &str) -> anyhow::Result<String> {
    names::name(&maker(publisher_did)?, word).ok_or_else(|| {
        anyhow::anyhow!(
            say!("server.a_services_name_starts_with_a_small_letter"),
            word_max = names::WORD_MAX
        )
    })
}

/// The maker's fingerprint, as far as the name shows it, in the form that a
/// person compares, and the word.
pub(crate) fn told_name(name: &str) -> Option<(String, &str)> {
    let name = names::parse(name)?;
    let digits = &name.maker.as_bytes()[..16];
    let groups = digits.chunks(4).map(|four| String::from_utf8_lossy(four));
    Some((groups.collect::<Vec<_>>().join("-"), name.word))
}

/// The words for a computer that has a program in the bundle.
pub(crate) fn computer_words(computer: &str) -> &str {
    COMPUTERS
        .iter()
        .find_map(|(name, words)| (*name == computer).then_some(*words))
        .unwrap_or(computer)
}

/// The whole name of the service in this bundle, when it is one of its signer's own.
pub(crate) fn own_name(bundle: &CheckedBundle, signer_did: &str) -> Option<String> {
    let manifest = bundle.entry(elastos_bundle_identity::MANIFEST_FILE)?;
    let manifest = crate::bundle_admission::ordinary_manifest(manifest).ok()?;
    let name = names::of_resource(manifest.provides.as_deref()?)?;
    let own = maker(signer_did).ok()? == names::parse(name)?.maker;
    own.then(|| name.to_owned())
}

/// The rules of Home for the box of a service, from the manifest of one of
/// Home's own that runs in the same box. A service's manifest has them word by
/// word: what the owner approves is what Home then holds it to.
fn box_rules() -> &'static [ProviderRight] {
    static RULES: LazyLock<Vec<ProviderRight>> = LazyLock::new(|| {
        let manifest = include_str!("../../../../capsules/did-provider/capsule.json");
        serde_json::from_str::<serde_json::Value>(manifest)
            .ok()
            .and_then(|mut it| {
                serde_json::from_value(it["permissions"]["confinement"]["rights"].take()).ok()
            })
            .unwrap_or_default()
    });
    &RULES
}

/// The right to its folder and to run its own program, for a new manifest.
pub fn rights(keeps_files: bool) -> Vec<ProviderRight> {
    let wanted = |right: &&ProviderRight| keeps_files || right.id != "storage";
    box_rules().iter().filter(wanted).cloned().collect()
}

impl Service {
    /// The service in a bundle that `signer_did` signed, or `None` when it has
    /// a name that is not for other makers. Such a one is judged elsewhere.
    pub(crate) fn of(
        bundle: &CheckedBundle,
        admitted: &AdmittedBundle,
        signer_did: &str,
    ) -> Result<Option<Self>, BundleRefusal> {
        let surface = &admitted.surface;
        let provides = surface.provides.as_deref().unwrap_or_default();
        let named = elastos_common::localhost::service_name(provides).unwrap_or_default();
        if !names::claims_to_be(named) {
            return Ok(None);
        }
        let name = names::parse(named)
            .ok_or_else(|| refused(say!("server.a_name_that_starts_with_x_is_for_a_service_of")))?;
        let own = maker(signer_did).is_ok_and(|maker| maker == name.maker);
        if !own {
            return Err(refused(NOT_ITS_NAME));
        }
        let manifest = &admitted.manifest;
        if manifest.name != name.word {
            return Err(refused(format!(
                say!("server.the_bundle_is_called_name_and_its_service"),
                name = manifest.name,
                word = name.word
            )));
        }
        if admitted.kind != BundleKind::Provider
            || canonicalize_resource_uri(provides) != format!("localhost://{named}/*")
        {
            return Err(refused(say!(
                "server.this_is_not_a_service_that_home_can_run"
            )));
        }
        let authority = surface.authority.as_ref();
        let authority = authority.ok_or_else(|| refused(ONLY_ITS_BOX))?;
        // A service answers. There is no way for it to ask Home for something,
        // so a manifest that says it does would tell the owner an untruth.
        let more = !surface.needs.is_empty() || !manifest.requires.is_empty();
        if more || !keeps_to_its_box(authority) {
            return Err(refused(ONLY_ITS_BOX));
        }
        semver::Version::parse(&manifest.version)
            .map_err(|_| refused(say!("server.the_version_of_this_service_is_not_of_the")))?;
        if authority.reason.chars().count() > MAX_REASON_CHARS {
            return Err(refused(format!(
                say!("server.the_reason_of_a_service_has_at_most_max"),
                MAX_REASON_CHARS = MAX_REASON_CHARS
            )));
        }
        let (computers, file) = programs(bundle, &manifest.entrypoint)?;
        let operations = operations(named, authority)?;
        let methods = form::of_service(
            (named, name.word, &manifest.version),
            manifest.description.as_deref(),
            &operations,
            &manifest.interfaces,
        );
        let methods = methods.map_err(|why| {
            refused(format!(
                say!("server.what_this_service_says_of_itself_is_not_right"),
                why = why
            ))
        })?;
        Ok(Some(Self {
            name: named.to_owned(),
            word: name.word.to_owned(),
            version: manifest.version.clone(),
            publisher_did: signer_did.to_owned(),
            description: manifest.description.clone(),
            reason: authority.reason.clone(),
            operations,
            methods,
            keeps_files: authority.rights.iter().any(|right| right.id == "storage"),
            computers,
            file,
        }))
    }

    /// Whether a notice can stand for a service of this maker. It is shown
    /// before anything is fetched, so its words are held to the same limits.
    pub(crate) fn is_plausible(&self, publisher_did: &str) -> bool {
        self.publisher_did == publisher_did
            && full_name(publisher_did, &self.word).is_ok_and(|name| name == self.name)
            && semver::Version::parse(&self.version).is_ok()
            && self.reason.chars().count() <= MAX_REASON_CHARS
            && self.operations.len() <= MAX_OPERATIONS
            && self.operations.keys().all(|name| is_operation(name))
            && self.says_what_it_offers()
            && !self.computers.is_empty()
            && self
                .computers
                .iter()
                .all(|name| COMPUTERS.iter().any(|(known, _)| known == name))
    }

    fn says_what_it_offers(&self) -> bool {
        let said = match self.methods.is_empty() {
            true => Vec::new(),
            false => vec![self.interface()],
        };
        let named = (&*self.name, &*self.word, &*self.version);
        let about = self.description.as_deref();
        let read = form::of_service(named, about, &self.operations, &said);
        read.is_ok_and(|read| read == self.methods)
    }

    /// What it can do, in the form that programs and agents read.
    pub(crate) fn interface(&self) -> elastos_common::CapsuleInterfaceDescriptor {
        form::descriptor(
            (&self.name, &self.word, &self.version),
            self.description.as_deref(),
            &self.operations,
            &self.methods,
        )
    }

    /// The path in the bundle of the program for this computer.
    pub(crate) fn program_here(&self) -> Result<String, BundleRefusal> {
        let here = crate::setup::detect_platform();
        match self.computers.contains(&here) {
            true => Ok(format!("{PROGRAMS}{here}/{}", self.file)),
            false => {
                let made_for: Vec<_> = self.computers.iter().map(|it| computer_words(it)).collect();
                Err(refused(format!(
                    say!("server.other_computer_it_is_made_for_made_for"),
                    OTHER_COMPUTER = OTHER_COMPUTER,
                    made_for = made_for.join(", ")
                )))
            }
        }
    }

    /// What it does and what it can reach, in plain words.
    pub(crate) fn words(&self) -> Vec<String> {
        let mut told = Vec::new();
        for (action, what) in [
            (Action::Read, "read from it"),
            (Action::Execute, "have it do this"),
            (Action::Write, "change what it keeps"),
            (Action::Delete, "delete what it keeps"),
        ] {
            let of_action = self.operations.iter().filter(|(_, it)| **it == action);
            let list: Vec<_> = of_action.map(|(name, _)| name.replace('_', " ")).collect();
            if !list.is_empty() {
                told.push(format!(
                    say!("server.apps_that_you_allow_can_what_list"),
                    what = what,
                    list = list.join(", ")
                ));
            }
        }
        for (name, method) in &self.methods {
            told.push(format!("{}: {}", name.replace('_', " "), method.about));
        }
        told.push(match self.keeps_files {
            true => format!(
                say!("server.it_saves_files_in_one_folder_of_its_own_at"),
                max_saved = limits::MAX_SAVED >> 20
            ),
            false => say!("server.it_saves_nothing").into(),
        });
        told.push(say!("server.it_runs_in_a_closed_box_it_cannot_open_your").into());
        told.push(format!(
            "Its publisher says: \"{}\"",
            self.reason.escape_debug()
        ));
        told
    }
}

/// Only the folder and the program, in the words of Home's own rules.
fn keeps_to_its_box(authority: &ProviderAuthority) -> bool {
    let rule_of_home = |right: &ProviderRight| box_rules().contains(right);
    authority.engine_rights.is_empty()
        && authority
            .rights
            .iter()
            .any(|it| it.id == "bound-executable")
        && authority.rights.iter().all(rule_of_home)
}

/// Each operation has one name and one action, so a person who allows it always
/// reads what it is.
fn operations(
    name: &str,
    authority: &ProviderAuthority,
) -> Result<BTreeMap<String, Action>, BundleRefusal> {
    let mut found = BTreeMap::new();
    for capability in &authority.capabilities {
        if canonicalize_resource_uri(&capability.resource) != format!("localhost://{name}/*") {
            return Err(refused(say!(
                "server.a_service_offers_only_what_is_under_its_own"
            )));
        }
        let [action] = capability.actions.as_slice() else {
            return Err(refused(say!(
                "server.each_operation_of_a_service_has_exactly_one"
            )));
        };
        let action = match action.as_str() {
            "read" => Action::Read,
            "write" => Action::Write,
            "execute" => Action::Execute,
            "delete" => Action::Delete,
            _ => {
                return Err(refused(say!(
                    "server.the_operations_of_a_service_read_write"
                )))
            }
        };
        for operation in &capability.operations {
            if !is_operation(operation) {
                return Err(refused(format!(
                    "\"{}\" cannot be the name of an operation. It has only small letters, digits \
                     and _, and it is not a word that Home uses itself.",
                    operation.escape_debug()
                )));
            }
            if found.insert(operation.clone(), action).is_some() {
                return Err(refused(format!(
                    say!("server.the_operation_operation_is_there_twice"),
                    operation = operation
                )));
            }
        }
    }
    if found.len() > MAX_OPERATIONS {
        return Err(refused(format!(
            say!("server.a_service_has_at_most_max_operations"),
            MAX_OPERATIONS = MAX_OPERATIONS
        )));
    }
    Ok(found)
}

/// Home starts and ends a service with the first two, an app's `read` is the
/// reading of a file, and what a service can do Home answers itself.
fn is_operation(name: &str) -> bool {
    !matches!(name, "init" | "shutdown" | "read" | form::DESCRIBE)
        && name.len() <= 40
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The computers this bundle has a program for, and the path of the program
/// inside each of their folders. A file that is something else than its folder
/// says would fail only at its start, on somebody else's computer.
fn programs(
    bundle: &CheckedBundle,
    entrypoint: &str,
) -> Result<(Vec<String>, String), BundleRefusal> {
    let shape = || {
        let computers: Vec<_> = COMPUTERS.iter().map(|(name, _)| *name).collect();
        refused(format!(
            say!("server.the_programs_of_a_service_are_in_programs_and"),
            PROGRAMS = PROGRAMS,
            computers = computers.join(", ")
        ))
    };
    let split = |path: &str| -> Option<(String, String)> {
        let (computer, file) = path.strip_prefix(PROGRAMS)?.split_once('/')?;
        let known = COMPUTERS.iter().any(|(name, _)| *name == computer);
        (known && !file.is_empty()).then(|| (computer.to_owned(), file.to_owned()))
    };
    let (_, file) = split(entrypoint).ok_or_else(shape)?;
    let mut computers = BTreeSet::new();
    for entry in bundle.entries() {
        if !entry.path.starts_with(PROGRAMS) {
            continue;
        }
        let (computer, path) = split(&entry.path).ok_or_else(shape)?;
        if path != file {
            continue;
        }
        if made_for(&entry.content) != Some(computer.as_str()) {
            return Err(refused(format!(
                say!("server.path_is_not_a_program_for_computer"),
                path = entry.path,
                computer = computer_words(&computer)
            )));
        }
        computers.insert(computer);
    }
    Ok((computers.into_iter().collect(), file))
}

/// The computer an executable is made for, by its own first bytes.
pub(crate) fn made_for(program: &[u8]) -> Option<&'static str> {
    let number = |at: usize, bytes: usize| -> Option<u32> {
        let field = program.get(at..at + bytes)?;
        Some(
            field
                .iter()
                .rev()
                .fold(0, |all, b| (all << 8) | u32::from(*b)),
        )
    };
    if program.starts_with(b"\x7fELF\x02\x01") {
        // Type 2 is a program, 3 one that can be loaded anywhere.
        return match (number(16, 2)?, number(18, 2)?) {
            (2 | 3, 0x3e) => Some("linux-amd64"),
            (2 | 3, 0xb7) => Some("linux-arm64"),
            _ => None,
        };
    }
    match (number(0, 4)?, number(4, 4)?, number(12, 4)?) {
        (0xfeed_facf, 0x0100_000c, 2) => Some("darwin-arm64"),
        (0xfeed_facf, 0x0100_0007, 2) => Some("darwin-amd64"),
        _ => None,
    }
}

/// The service in a stored bundle. The bundle's ID names its bytes, so what was
/// read once under an ID stays true.
pub(crate) fn stored(
    home: &Path,
    cid: &str,
    publisher_did: &str,
) -> anyhow::Result<Option<Arc<Service>>> {
    static READ: Mutex<BTreeMap<String, Arc<Service>>> = Mutex::new(BTreeMap::new());
    let read = || READ.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(known) = read()
        .get(cid)
        .filter(|it| it.publisher_did == publisher_did)
    {
        return Ok(Some(known.clone()));
    }
    let id = cid.parse()?;
    let slot = crate::bundle_admission::bundle_slot(home, &id);
    if !slot.try_exists()? {
        return Ok(None);
    }
    let bundle = crate::stage_cmd::staged_bundle(&slot)?;
    anyhow::ensure!(
        bundle.cid() == id,
        say!("server.the_files_of_this_service_were_changed")
    );
    let admitted = crate::bundle_admission::admit_bundle_manifest(&bundle)?;
    let Some(service) = Service::of(&bundle, &admitted, publisher_did)? else {
        return Ok(None);
    };
    let service = Arc::new(service);
    let mut read = read();
    if read.len() >= 4 * MAX_SERVICES {
        read.clear();
    }
    read.insert(cid.to_owned(), service.clone());
    Ok(Some(service))
}

/// The services of other makers that these asks name.
pub(crate) fn needed(asks: &[ManifestAsk]) -> BTreeSet<String> {
    let named = asks
        .iter()
        .filter_map(|ask| names::of_resource(&ask.resource));
    named.map(str::to_owned).collect()
}

/// An app asks for a service of another maker that is not here.
#[derive(Debug)]
pub(crate) struct Missing {
    /// The whole name of the service.
    pub name: String,
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (key, word) = told_name(&self.name).unwrap_or_default();
        write!(
            f,
            say!("server.this_app_uses_the_service_word_of_the"),
            word = word,
            key = key
        )
    }
}

impl std::error::Error for Missing {}

/// An app that uses a service of another maker comes after that service. The
/// owner may still have to say yes to it.
pub(crate) fn all_here(home: &Path, asks: &[ManifestAsk]) -> anyhow::Result<()> {
    let needed = needed(asks);
    if needed.is_empty() {
        return Ok(());
    }
    let here = kept::here(home)?;
    let withdrawn = crate::bundle_revocation::load_revocations(home)?;
    let missing = needed.into_iter().find(|name| {
        !here
            .get(name)
            .is_some_and(|bundles| bundles.meets_need(&withdrawn))
    });
    match missing {
        Some(name) => Err(Missing { name }.into()),
        None => Ok(()),
    }
}

/// The installed apps that ask for this service.
pub(crate) fn used_by(
    home: &Path,
    name: &str,
) -> anyhow::Result<Vec<crate::app_install::InstalledAppRecord>> {
    let mut apps = crate::app_install::list_installed_apps(home)?;
    apps.retain(|app| {
        let waiting = app.pending_update.iter().flat_map(|update| &update.asks);
        let asks: Vec<_> = app.approved_asks.iter().chain(waiting).cloned().collect();
        needed(&asks).contains(name)
    });
    Ok(apps)
}

/// The services of these asks that are here and that no installed app uses.
pub(crate) fn left_over(home: &Path, asks: &[ManifestAsk]) -> anyhow::Result<Vec<String>> {
    let here = kept::names_here(home)?;
    let mut left = Vec::new();
    for name in needed(asks).intersection(&here) {
        if used_by(home, name)?.is_empty() {
            left.push(name.clone());
        }
    }
    Ok(left)
}

/// The owner said no to a stored bundle. Its files go, unless the version that
/// is here is the same one.
pub(crate) fn said_no(home: &Path, name: &str, cid: &str) -> anyhow::Result<()> {
    kept::declined(home, name, cid)?;
    crate::provider_install::remove_unused_slot(home, cid)
}

/// A service that is here, for its owner.
#[derive(Debug, Serialize)]
pub(crate) struct Shown {
    pub service: String,
    pub word: String,
    pub publisher_did: String,
    pub publisher_key: String,
    pub version: String,
    pub bundle_cid: String,
    /// `waiting` for a yes, `running`, `stopped` or `withdrawn`.
    pub state: &'static str,
    /// Why it does not run, when Home knows.
    pub note: Option<String>,
    /// The version that waits for a yes while an older one is here.
    pub update: Option<String>,
    pub about: Option<String>,
    pub words: Vec<String>,
    pub saved_bytes: Option<u64>,
    /// Who is removed with it.
    pub used_by: Vec<User>,
}

/// What the owner saw and wants removed: the service and every app that uses it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removal {
    pub service: String,
    pub bundle_cid: String,
    pub apps: Vec<User>,
    #[serde(default)]
    pub delete_files: bool,
}

impl Removal {
    /// What the owner reads before a removal that a terminal asks for.
    pub(crate) fn sentence(&self) -> anyhow::Result<String> {
        let (_, word) = told_name(&self.service)
            .ok_or_else(|| anyhow::anyhow!(say!("server.this_service_is_not_on_this_home")))?;
        let mut told = format!("Remove the service \"{word}\"");
        if !self.apps.is_empty() {
            let names = self
                .apps
                .iter()
                .map(|app| app.app_name.escape_debug().to_string());
            let names = names.collect::<Vec<_>>().join(", ");
            told.push_str(&format!(" and the apps that use it: {names}"));
        }
        told.push_str(match self.delete_files {
            true => ". The files of the service are deleted.",
            false => ". Its files stay on this computer.",
        });
        Ok(told)
    }
}

/// The removal of a service by the word that `elastos service list` shows.
pub fn removal_of(home: &Path, word: &str, delete_files: bool) -> anyhow::Result<Removal> {
    let named = |name: &String| told_name(name).is_some_and(|(_, it)| it == word) || name == word;
    let mut found = kept::here(home)?;
    found.retain(|name, _| named(name));
    let (service, bundles) = found.pop_first().ok_or_else(|| {
        anyhow::anyhow!(say!("server.there_is_no_such_service_elastos_service_list"))
    })?;
    anyhow::ensure!(
        found.is_empty(),
        say!("server.two_publishers_have_a_service_of_this_name")
    );
    let cid = bundles.active.or(bundles.waiting).unwrap_or_default();
    Ok(Removal {
        apps: users(home, &service)?,
        service,
        bundle_cid: cid,
        delete_files,
    })
}

/// The services of other makers on this Home, for a terminal.
pub fn list_text(home: &Path) -> anyhow::Result<String> {
    let rows = shown(home, |_| true)?;
    if rows.is_empty() {
        return Ok(say!("server.this_home_has_no_service_of_another_publisher").into());
    }
    let mut text = String::new();
    for row in rows {
        text.push_str(&format!(
            "{} {}\n  {}\n",
            row.word, row.version, row.service
        ));
        text.push_str(&format!(
            "  from the publisher with the key {}\n",
            row.publisher_key
        ));
        match row.state {
            "waiting" => text.push_str(say!("server.it_waits_for_your_yes_in_inbox")),
            "withdrawn" => {
                text.push_str(say!("server.its_publisher_withdrew_it_so_it_does_not_run"))
            }
            _ => {}
        }
        for user in row.used_by {
            text.push_str(&format!("  used by {}\n", user.app_name));
        }
    }
    Ok(text)
}

/// A terminal asks this before it stores a bundle. Home hears of an update and
/// of a withdrawal where the service's maker answers, so it has to know that
/// place. A service of this Home's own publisher is withdrawn right here.
pub fn may_come_from_terminal(home: &Path, folder: &Path, signature: &Path) -> anyhow::Result<()> {
    let bundle = crate::stage_cmd::staged_bundle(folder)?;
    // Storing says what is wrong with a signature.
    let signer = crate::bundle_admission::verified_bundle_signer(signature, &bundle.cid());
    let Some(did) = signer.ok().filter(|did| own_name(&bundle, did).is_some()) else {
        return Ok(());
    };
    let key = hex::encode(crate::crypto::decode_did_key(&did)?.as_bytes());
    let mine = crate::publisher_key::saved_public_key(home).ok().flatten() == Some(key);
    let known = mine || crate::app_install::refresh_source(home, &did)?.is_some();
    anyhow::ensure!(known, UNKNOWN_MAKER);
    Ok(())
}

/// A terminal stored this bundle. If it is a service, Home remembers its maker as
/// after an installation in Marketplace. The answer says what the owner does next.
pub fn stored_from_terminal(home: &Path, cid: &str) -> anyhow::Result<Option<&'static str>> {
    let mut here = kept::here(home)?.into_iter();
    let Some((name, bundles)) = here.find(|(_, it)| it.all.contains(cid)) else {
        return Ok(None);
    };
    let did = &bundles.publisher_did;
    let ticket = crate::app_install::refresh_source(home, did)?.map(|it| it.connect_ticket);
    kept::remember(home, &name, did, ticket.filter(|it| !it.is_empty()))?;
    let waits = bundles.waiting.as_deref() == Some(cid);
    Ok(waits.then_some(say!("server.this_is_a_service_home_asks_you_in_inbox_if")))
}

/// An installed app, named as its removal needs it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    pub publisher_did: String,
    pub app_name: String,
    pub install_number: u64,
}

pub(crate) fn users(home: &Path, name: &str) -> anyhow::Result<Vec<User>> {
    let mut users: Vec<_> = used_by(home, name)?
        .into_iter()
        .map(|app| User {
            publisher_did: app.publisher_did,
            app_name: app.app_name,
            install_number: app.install_number,
        })
        .collect();
    users.sort();
    Ok(users)
}

/// Every service that is here. `running` tells which names answer now.
pub(crate) fn shown(home: &Path, running: impl Fn(&str) -> bool) -> anyhow::Result<Vec<Shown>> {
    let withdrawn = crate::bundle_revocation::load_revocations(home)?;
    let mut rows = Vec::new();
    for (name, bundles) in kept::here(home)? {
        let Some(cid) = bundles.active.as_ref().or(bundles.waiting.as_ref()) else {
            continue;
        };
        let did = &bundles.publisher_did;
        // One whose files cannot be read is still listed, so it can be removed.
        let read = |cid: &String| stored(home, cid, did).ok().flatten();
        let service = read(cid);
        let (key, word) = told_name(&name).unwrap_or_default();
        let gone = withdrawn.contains_key(&(did.clone(), cid.clone()));
        let state = match (&bundles.active, gone) {
            (_, true) => "withdrawn",
            (None, _) => "waiting",
            (Some(_), _) if running(&name) => "running",
            (Some(_), _) => "stopped",
        };
        let waits = bundles
            .waiting
            .as_ref()
            .filter(|_| bundles.active.is_some());
        rows.push(Shown {
            word: word.to_owned(),
            publisher_did: did.clone(),
            publisher_key: key,
            version: service
                .as_ref()
                .map_or_else(String::new, |it| it.version.clone()),
            bundle_cid: cid.clone(),
            state,
            note: (state == "stopped")
                .then(|| limits::noted(home, &name))
                .flatten(),
            update: waits.and_then(read).map(|it| it.version.clone()),
            about: service.as_ref().and_then(|it| it.description.clone()),
            words: service.map(|it| it.words()).unwrap_or_default(),
            saved_bytes: kept::size(&kept::files(home, &name), limits::MAX_SAVED).ok(),
            used_by: users(home, &name)?,
            service: name,
        });
    }
    Ok(rows)
}

/// Takes a service away: its approval, its waiting update, its running copy and
/// its bundles. Its own files stay.
pub(crate) async fn remove(home: &Path, name: &str) -> anyhow::Result<()> {
    let bundles = kept::here(home)?.remove(name).unwrap_or_default();
    for cid in &bundles.all {
        crate::provider_install::uninstall_provider_bundle(home, cid).await?;
    }
    limits::clear_note(home, name);
    kept::forget(home, name)
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
