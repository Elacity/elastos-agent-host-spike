//! The Home owns the active version. Staged slots and principal data stay in place.
use crate::runtime::{shared_home_bundle_and_trust_dir, BundleMembers, Runtime};
use crate::update::compare_release_versions;
use anyhow::{ensure, Result};
use elastos_bundle_identity::LabCid;
use elastos_common::{CapsuleManifest, ManifestAsk};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

const SCHEMA: &str = "elastos.apps.installed-ledger/v1";
const MAX_INSTALLED_APPS: usize = 128;
/// Removals that have started and not ended.
const MAX_OPEN_REMOVALS: usize = 32;
/// 128 apps, each with four versions of 15 pins, stay under this.
const MAX_LEDGER_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const FILE: &str = "ElastOS/System/Auth/installed-apps.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    schema: String,
    apps: Vec<InstalledAppRecord>,
    /// Each listed version owns the CID and signer of every pin admitted
    /// with it. An empty entry means that version has no pins.
    #[serde(default)]
    pins: BTreeMap<String, crate::bundle_admission::SignedMembers>,
    /// Counts every change to this list. An approval names the count it
    /// was given for, so it works once and only for what the owner saw.
    #[serde(default)]
    number: u64,
    /// Removals that have started and not ended. The next start of Home stops
    /// what still runs of these apps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    open_removals: Vec<Removal>,
    /// Earlier test versions wrote these two. They are read and forgotten.
    #[serde(default, skip_serializing, rename = "kept_data")]
    _kept_data: serde::de::IgnoredAny,
    #[serde(default, skip_serializing, rename = "kept_data_incomplete")]
    _kept_data_incomplete: serde::de::IgnoredAny,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledAppRecord {
    pub publisher_did: String,
    pub app_name: String,
    pub active_cid: String,
    pub active_version: String,
    /// The active version's packages. Older records omitted this field.
    /// An app of ElastOS 2.0.2 (Bus v1) has an explicitly empty map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wit_interfaces: Option<BTreeMap<String, String>>,
    /// A modular manifest that names the proof package also names its item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<elastos_common::AccessPolicy>,
    pub approved_asks: Vec<ManifestAsk>,
    pub previous_cid: Option<String>,
    pub pending_update: Option<PendingAppUpdate>,
    /// The update the owner declined. Refresh does not offer this bundle again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_cid: Option<String>,
    /// The device that answered for the publisher last, with the addresses Home
    /// then used for it, if there were any. A refresh asks there.
    /// It says nothing about trust and is never used for Home's own releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_ticket: Option<String>,
    /// Each installation has its own number. An update keeps it.
    #[serde(default)]
    pub install_number: u64,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingAppUpdate {
    pub cid: String,
    pub version: String,
    pub asks: Vec<ManifestAsk>,
}

/// What an app asks for in `now` and did not ask for in `before`.
pub(crate) fn new_asks(before: &[ManifestAsk], now: &[ManifestAsk]) -> Vec<ManifestAsk> {
    let mut new = Vec::new();
    for ask in now {
        let old: Vec<_> = before
            .iter()
            .filter(|old| old.resource == ask.resource)
            .collect();
        // One earlier line has to cover all actions of this one, as before.
        let covered = |old: &&ManifestAsk| ask.actions.iter().all(|a| old.actions.contains(a));
        if old.iter().any(covered) {
            continue;
        }
        let mut ask = ask.clone();
        let known = |action: &_| old.iter().any(|old| old.actions.contains(action));
        if !ask.actions.iter().all(known) {
            ask.actions.retain(|action| !known(action));
        }
        new.push(ask);
    }
    new
}

/// Whether an app that could ask for `before` can now ask for something more.
pub(crate) fn asks_more(before: &[ManifestAsk], now: &[ManifestAsk]) -> bool {
    !new_asks(before, now).is_empty()
}

impl InstalledAppRecord {
    fn versions(&self) -> impl Iterator<Item = &String> {
        [
            Some(&self.active_cid),
            self.previous_cid.as_ref(),
            self.declined_cid.as_ref(),
            self.pending_update.as_ref().map(|update| &update.cid),
        ]
        .into_iter()
        .flatten()
    }

    /// The publisher withdrew the update that waits, so nobody is asked about
    /// it. The list keeps it until the publisher has a newer one.
    pub(crate) fn update_withdrawn(&self, set: &crate::bundle_revocation::RevocationSet) -> bool {
        self.pending_update
            .as_ref()
            .is_some_and(|p| set.contains_key(&(self.publisher_did.clone(), p.cid.clone())))
    }

    /// The card of an update that asks for more. What is new decides, so it
    /// stands first. The rest is what the owner agreed to before, and the
    /// publisher is still the same.
    pub(crate) fn words_of_update(&self, update: &PendingAppUpdate) -> String {
        let words = |asks: &[ManifestAsk]| {
            crate::capability_summary::summarize_app_asks(&self.app_name, asks).render()
        };
        let new = new_asks(&self.approved_asks, &update.asks);
        let mut body = format!(
            say!("cli.this_version_asks_for_something_new_new"),
            new = words(&new)
        );
        if !self.approved_asks.is_empty() {
            let before = words(&self.approved_asks);
            body.push_str(&format!("\nYou allowed it before\n{before}"));
        }
        let (publisher, cid) = (&self.publisher_did, &update.cid);
        body.push_str(&format!("\nPublisher: {publisher}\nBundle: {cid}"));
        body
    }

    fn widens(&self, asks: &[ManifestAsk]) -> bool {
        asks_more(&self.approved_asks, asks)
    }

    // The catalogue describes the active version, even while an update waits.
    pub(crate) fn record_manifest(&self) -> Result<CapsuleManifest> {
        let mut manifest: CapsuleManifest = serde_json::from_value(serde_json::json!({
            "schema":"elastos.capsule/v1", "name":self.app_name, "version":self.active_version,
            "role":"app", "type":"wasm", "runtime_abi":"elastos.component/v1",
            "execution":"component", "entrypoint":"", "asks":self.approved_asks
        }))?;
        // An older record says nothing of its packages, and every app has the core.
        let core = || elastos_common::named_interfaces(&["elastos:core@0.1"]);
        manifest.wit_interfaces = self.wit_interfaces.clone().unwrap_or_else(core);
        manifest.access.clone_from(&self.access);
        if !manifest.uses_bounded_bus() {
            manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V1_CONTRACT.into());
            manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v1_wit_sha256());
        }
        Ok(manifest)
    }

    pub(crate) fn catalog_manifest(&self) -> Result<CapsuleManifest> {
        let manifest = self.record_manifest()?;
        manifest.validate().map_err(anyhow::Error::msg)?;
        Ok(manifest)
    }

    /// Recover missing packages only for records written before Home kept
    /// them. The staged bundle must match the installed version's CID.
    pub(crate) fn catalog_manifest_for_home(&self, data_dir: &Path) -> Result<CapsuleManifest> {
        if self.wit_interfaces.is_some() {
            return self.catalog_manifest();
        }
        let Ok(active) = staged_app(data_dir, &self.active_cid) else {
            return self.catalog_manifest();
        };
        if active.name != self.app_name || active.version != self.active_version {
            return self.catalog_manifest();
        }
        let mut recovered = self.clone();
        recovered.wit_interfaces = Some(active.wit_interfaces);
        recovered.access = active.access;
        recovered.catalog_manifest()
    }
}

impl Ledger {
    fn used_by_another(&self, cid: &str, signer: &str) -> Option<String> {
        for app in &self.apps {
            for root in app.versions() {
                if root == cid && app.publisher_did != signer {
                    return Some(app.publisher_did.clone());
                }
                let pins = self.pins.get(root).into_iter().flatten();
                for (id, publisher) in pins {
                    if id == cid && publisher != signer {
                        return Some(publisher.clone());
                    }
                }
            }
        }
        None
    }

    #[cfg(unix)]
    fn forget_unused_pins(&mut self) {
        let versions: BTreeSet<_> = self
            .apps
            .iter()
            .flat_map(InstalledAppRecord::versions)
            .map(String::as_str)
            .collect();
        self.pins.retain(|root, _| versions.contains(root.as_str()));
    }

    fn validate(&self) -> Result<()> {
        use crate::bundle_admission::{BundleRefusal, CLOSURE_MAX_MEMBERS};
        ensure!(
            self.schema == SCHEMA,
            say!("cli.unknown_installed_app_ledger_format")
        );
        ensure!(
            self.apps.len() <= MAX_INSTALLED_APPS,
            say!("cli.too_many_installed_apps")
        );
        ensure!(
            self.open_removals.len() <= MAX_OPEN_REMOVALS,
            say!("cli.too_many_apps_are_being_removed")
        );
        let parse_cid = |text: &str| {
            text.parse::<LabCid>()
                .map_err(|_| BundleRefusal::CidFormInvalid(text.into()))
        };
        for (root, pins) in &self.pins {
            parse_cid(root)?;
            ensure!(
                pins.len() < CLOSURE_MAX_MEMBERS,
                BundleRefusal::ClosureTooMany
            );
            for (cid, signer) in pins {
                parse_cid(cid)?;
                crate::crypto::decode_did_key(signer).map_err(|_| {
                    BundleRefusal::SignatureUnparsed(
                        say!("cli.the_installed_app_list_has_an_invalid").into(),
                    )
                })?;
            }
        }
        let mut keys = BTreeSet::new();
        for app in &self.apps {
            ensure!(
                keys.insert((&app.publisher_did, &app.app_name)),
                say!("cli.duplicate_installed_app")
            );
            crate::crypto::decode_did_key(&app.publisher_did)?;
            app.active_cid.parse::<LabCid>()?;
            compare_release_versions("", &app.active_version)?;
            let mut manifest = app.record_manifest()?;
            manifest
                .validate_installed_record()
                .map_err(anyhow::Error::msg)?;
            if let Some(old) = &app.previous_cid {
                old.parse::<LabCid>()?;
                ensure!(
                    old != &app.active_cid,
                    say!("cli.invalid_previous_app_version")
                );
            }
            if let Some(declined) = &app.declined_cid {
                declined.parse::<LabCid>()?;
            }
            if let Some(p) = &app.pending_update {
                p.cid.parse::<LabCid>()?;
                ensure!(
                    p.cid != app.active_cid
                        && app.widens(&p.asks)
                        && compare_release_versions(&app.active_version, &p.version)?
                            == Ordering::Greater,
                    say!("cli.invalid_pending_app_update")
                );
                manifest.asks.clone_from(&p.asks);
                manifest
                    .validate_installed_record()
                    .map_err(anyhow::Error::msg)?;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(say!(
            "cli.expected_a_regular_installed_app_ledger"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_LEDGER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    fs::symlink_metadata(path)?;
    Err(io::ErrorKind::Unsupported.into())
}

fn read_ledger(dir: &Path) -> Result<Ledger> {
    let read = || {
        let mut parent = dir.to_owned();
        for part in ["ElastOS", "System", "Auth"] {
            parent.push(part);
            if !fs::symlink_metadata(&parent)?.is_dir() {
                return Err(io::Error::other(say!(
                    "cli.invalid_installed_app_directory"
                )));
            }
        }
        read_file(&dir.join(FILE))
    };
    let bytes = match read() {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Ledger {
                schema: SCHEMA.into(),
                apps: Vec::new(),
                pins: BTreeMap::new(),
                number: 0,
                open_removals: Vec::new(),
                _kept_data: Default::default(),
                _kept_data_incomplete: Default::default(),
            })
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(
        bytes.len() <= MAX_LEDGER_BYTES,
        say!("cli.installed_app_ledger_too_large")
    );
    let ledger: Ledger = serde_json::from_slice(&bytes)?;
    ledger.validate()?;
    Ok(ledger)
}

pub fn list_installed_apps(data_dir: &Path) -> Result<Vec<InstalledAppRecord>> {
    Ok(read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?.apps)
}

/// The signature lock keeps the slots stable while an older list is read.
/// The next install saves the recovered pins with the list.
#[cfg(unix)]
fn read_for_store(dir: &Path) -> Result<Ledger> {
    let mut ledger = read_ledger(dir)?;
    for root in ledger.apps.iter().flat_map(InstalledAppRecord::versions) {
        if let std::collections::btree_map::Entry::Vacant(entry) = ledger.pins.entry(root.clone()) {
            entry.insert(crate::bundle_admission::legacy_installed_pins(dir, root)?);
        }
    }
    Ok(ledger)
}

pub(crate) fn check_staging_publisher(data_dir: &Path, cid: &str, signer: &str) -> Result<()> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    #[cfg(unix)]
    let ledger = read_for_store(&dir)?;
    #[cfg(not(unix))]
    let ledger = read_ledger(&dir)?;
    ensure!(
        ledger.used_by_another(cid, signer).is_none(),
        crate::bundle_admission::BundleRefusal::InstalledFromAnotherPublisher
    );
    Ok(())
}

/// The other publisher whose installed app uses these files, if there is one.
/// A stored bundle has one signature, so a second publisher of the same files
/// would take that app over.
pub(crate) fn installed_from_another(
    data_dir: &Path,
    cid: &str,
    publisher_did: &str,
) -> Result<Option<String>> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let ledger = read_ledger(&dir)?;
    Ok(ledger.used_by_another(cid, publisher_did))
}

/// The bundle Home opens for this publisher's app, and the number of that
/// installation, if it is installed.
pub(crate) fn active_app(
    data_dir: &Path,
    publisher_did: &str,
    app_name: &str,
) -> Result<Option<(String, u64)>> {
    Ok(list_installed_apps(data_dir)?
        .into_iter()
        .find(|app| app.publisher_did == publisher_did && app.app_name == app_name)
        .map(|app| (app.active_cid, app.install_number)))
}

/// Keep the device an app came from with every app of its publisher. A ticket
/// that has addresses of that device stays until there are newer ones. A device
/// that a source of the owner names for this publisher is kept there already.
pub(crate) fn remember_publisher(dir: &Path, publisher_did: &str, ticket: String) -> Result<()> {
    let device = |ticket: &str| crate::carrier::decode_ticket_endpoints(ticket).pop();
    let Some(new) = device(&ticket) else {
        return Ok(());
    };
    let known = publisher_source(dir, publisher_did)?;
    if let Some(known) = known.and_then(|source| device(&source.connect_ticket)) {
        let listed = |source: &crate::sources::TrustedSource| {
            source.publisher_dids.iter().any(|did| did == publisher_did)
                && device(&source.connect_ticket).is_some_and(|its| its.id == new.id)
        };
        let sources = crate::sources::load_trusted_sources(dir)?.sources;
        let stays = match new.id == known.id {
            true => new.addrs.is_empty(),
            false => sources.iter().any(listed),
        };
        if stays {
            return Ok(());
        }
    }
    edit_ledger(dir, |ledger| {
        for app in &mut ledger.apps {
            if app.publisher_did == publisher_did {
                app.publisher_ticket = Some(ticket.clone());
            }
        }
        Ok(())
    })
}

/// The publisher of an installed app, as a place to ask for its catalog.
pub fn publisher_source(
    data_dir: &Path,
    publisher_did: &str,
) -> Result<Option<crate::sources::TrustedSource>> {
    let apps = list_installed_apps(data_dir)?;
    let known = apps
        .into_iter()
        .filter(|app| app.publisher_did == publisher_did)
        .find_map(|app| app.publisher_ticket);
    let known = match known {
        Some(ticket) => Some(ticket),
        // A publisher can be here with a service and no app.
        None => {
            let dir = shared_home_bundle_and_trust_dir(data_dir);
            match crate::outside_services::kept::ticket_of(&dir, publisher_did)? {
                Some(ticket) => Some(ticket),
                // Or with a WebSpace alone.
                None => crate::built_webspaces::files::makers(&dir)?
                    .into_iter()
                    .find_map(|(maker, ticket)| (maker == publisher_did).then_some(ticket)),
            }
        }
    };
    Ok(known.map(|connect_ticket| crate::sources::TrustedSource {
        name: "app-publisher".into(),
        publisher_dids: vec![publisher_did.into()],
        channel: String::new(),
        discovery_uri: String::new(),
        connect_ticket,
        gateways: Vec::new(),
        install_path: String::new(),
        installed_version: String::new(),
        head_cid: String::new(),
        publisher_node_id: String::new(),
        ipns_name: String::new(),
    }))
}

/// Where a terminal asks for a publisher's catalog: at the source that the owner
/// named for them with an address, or where their app or service came from.
pub fn refresh_source(
    data_dir: &Path,
    publisher_did: &str,
) -> Result<Option<crate::sources::TrustedSource>> {
    let mut named = crate::sources::load_trusted_sources(data_dir)?.sources;
    named.retain(|source| {
        let answers = !source.connect_ticket.is_empty() || !source.publisher_node_id.is_empty();
        answers && source.publisher_dids.iter().any(|did| did == publisher_did)
    });
    match named.into_iter().next() {
        Some(source) => Ok(Some(source)),
        None => publisher_source(data_dir, publisher_did),
    }
}

/// What the list says about a new app or version, before it is stored.
pub(crate) fn may_install(
    data_dir: &Path,
    offer: &crate::marketplace_capsule_discovery::Listing,
) -> Result<()> {
    let ledger = read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?;
    let (did, name, cid) = (&offer.publisher_did, &offer.name, &offer.bundle_cid);
    let taken = ledger.used_by_another(cid, did);
    ensure!(taken.is_none(), "installed_from_another_publisher");
    let here = |app: &InstalledAppRecord| {
        (&app.publisher_did, &app.app_name, &app.active_cid) == (did, name, cid)
    };
    if ledger.apps.iter().any(here) {
        return Ok(());
    }
    fits(&ledger.apps, did, name, &offer.version)
}

/// A new version of a listed app is newer. A new app finds a place and a name
/// of its own.
fn fits(apps: &[InstalledAppRecord], did: &str, name: &str, version: &str) -> Result<()> {
    let old = apps
        .iter()
        .find(|old| old.publisher_did == did && old.app_name == name);
    if let Some(old) = old {
        return match compare_release_versions(&old.active_version, version)? {
            Ordering::Less => anyhow::bail!(DOWNGRADE),
            Ordering::Equal => anyhow::bail!(SAME_VERSION),
            Ordering::Greater => Ok(()),
        };
    }
    ensure!(apps.len() < MAX_INSTALLED_APPS, "install_store_full");
    let homes_own = crate::runtime::reserved_resident_name(name);
    ensure!(!homes_own, HOME_NAME);
    // Home opens an app by its name, so two of one name would both stay closed.
    ensure!(!apps.iter().any(|old| old.app_name == name), NAME_TAKEN);
    // A person could not tell the two apart.
    let alike = |old: &InstalledAppRecord| old.app_name.eq_ignore_ascii_case(name);
    ensure!(!apps.iter().any(alike), SAME_NAME);
    Ok(())
}

/// The install check runs the app, and a paid app runs only for a person who
/// holds its item. An install in which Home knows no person is refused before
/// any of its code is compiled.
pub(crate) fn refuse_paid(
    app: &CapsuleManifest,
) -> std::result::Result<(), crate::bundle_admission::BundleRefusal> {
    match app.access {
        Some(_) => Err(crate::bundle_admission::BundleRefusal::PaidAppNotInstallable),
        None => Ok(()),
    }
}

/// Whether neither these bundles nor what they need is a helper program. With
/// `all_here`, each of them has to be on this Home too. Without it, one that is
/// missing is left to admission, which names it.
pub(crate) fn only_apps(dir: &Path, pins: &[String], all_here: bool) -> Result<bool> {
    let mut left = pins.to_vec();
    let mut seen = BTreeSet::new();
    while let Some(pin) = left.pop() {
        // Admission refuses a longer list in its own words.
        if seen.len() > crate::bundle_admission::CLOSURE_MAX_MEMBERS || !seen.insert(pin.clone()) {
            continue;
        }
        let slot = crate::bundle_admission::bundle_slot(dir, &pin.parse()?);
        if !slot.try_exists()? {
            if all_here {
                return Ok(false);
            }
            continue;
        }
        let bundle = crate::stage_cmd::staged_bundle(&slot)?;
        if bundle.manifest_role() == "provider" {
            return Ok(false);
        }
        if let Ok(app) = crate::bundle_admission::admit_bundle_manifest(&bundle) {
            left.extend(app.pins.into_iter().map(|(_, cid)| cid));
        }
    }
    Ok(true)
}

/// In v3.0 an app of another publisher may need other apps, and no helper
/// program of its own. Storing names a bundle that is missing.
fn needs_no_helper(dir: &Path, pins: Vec<(String, String)>) -> Result<()> {
    let pins: Vec<_> = pins.into_iter().map(|(_, cid)| cid).collect();
    ensure!(only_apps(dir, &pins, false)?, NEEDS_HELPER);
    Ok(())
}

/// The terminal asks this before it stores a folder. Only an app that can be
/// installed is held to it. Anything else, such as the viewers and services of
/// Home's own release, is judged by storing alone.
pub fn check_folder(data_dir: &Path, folder: &Path) -> Result<()> {
    use crate::bundle_admission::{admit_bundle_manifest, BundleKind};
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    match admit_bundle_manifest(&crate::stage_cmd::staged_bundle(folder)?) {
        Ok(app) if app.kind == BundleKind::Program => needs_no_helper(&dir, app.pins),
        _ => Ok(()),
    }
}

/// The manifest of a staged app, from files that still match its CID.
pub(crate) fn staged_app(data_dir: &Path, cid: &str) -> Result<CapsuleManifest> {
    use crate::bundle_admission::{admit_bundle_manifest, bundle_slot};
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let cid: LabCid = cid.parse()?;
    let slot = bundle_slot(&dir, &cid);
    ensure!(
        slot.try_exists()?,
        say!("cli.this_app_is_not_here_yet_run_stage_bundle")
    );
    let bundle = crate::stage_cmd::staged_bundle(&slot)?;
    ensure!(
        bundle.cid() == cid,
        say!("cli.the_files_of_this_app_were_changed")
    );
    let app = admit_bundle_manifest(&bundle)?;
    needs_no_helper(&dir, app.pins)?;
    Ok(app.manifest)
}

/// Whose parts an app brings that its own publisher did not make, one line for
/// each. Empty when all of it is the publisher's.
pub(crate) fn words_of_part_makers(app: &CapsuleManifest) -> String {
    let line = |(part, maker): (&String, &String)| {
        let key = match crate::crypto::decode_did_key(maker) {
            Ok(key) => crate::publisher_key::fingerprint(&key),
            Err(_) => maker.escape_debug().to_string(),
        };
        format!(
            say!("server.its_part_part_is_from_another_maker"),
            part = part.escape_debug(),
            key = key
        )
    };
    app.part_makers.iter().map(line).collect()
}

/// What a staged app is and asks for, to read before installing it.
pub fn describe_staged_app(data_dir: &Path, cid: &str) -> Result<String> {
    let app = staged_app(data_dir, cid)?;
    let mut text = format!("{} {}", app.name, app.version);
    if app.asks.is_empty() {
        text.push_str(" asks for no permissions.");
    } else {
        text.push_str(" may ask you for these permissions:");
    }
    let makers = words_of_part_makers(&app);
    if !app.asks.is_empty() {
        for line in crate::capability_summary::summarize_app_asks(&app.name, &app.asks).lines {
            text.push_str(&format!("\n  {}", line.text));
        }
    }
    text.push_str(&makers);
    Ok(text)
}

/// Who moves an app to a bundle, which decides what the ledger may do with it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Request {
    /// The owner asks for this bundle, even one declined before. An approval
    /// from a terminal names the list it was given for.
    Owner(Option<u64>),
    /// The owner installs an app that was not on the list when it had this
    /// number. One that was installed and removed meanwhile stays removed.
    New(u64),
    /// The owner updates the installation with this number. Loading the update
    /// takes a while, and an app that was removed meanwhile stays removed.
    Update(u64),
    /// A catalog refresh offers it. A bundle the owner declined stays declined.
    Refresh,
    /// The owner approves the permissions of the pending bundle.
    Approve,
}

pub async fn install_or_update_staged_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    Box::pin(install(runtime, data_dir, cid, Request::Owner(None))).await
}

/// An update the owner asked for while the app had this installation number.
pub(crate) async fn update_installed_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    number: u64,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, Request::Update(number)).await
}

/// An install that began when the app was not on the list with this number.
pub(crate) async fn install_new_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    number: u64,
) -> Result<InstalledAppRecord> {
    install(runtime, data_dir, cid, Request::New(number)).await
}

/// An install the owner approved while the list had this number.
pub(crate) async fn install_approved_app(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    number: Option<u64>,
) -> Result<InstalledAppRecord> {
    Box::pin(install(runtime, data_dir, cid, Request::Owner(number))).await
}

/// The number of the list of installed apps, which every change to it moves on.
pub fn list_number(data_dir: &Path) -> Result<u64> {
    Ok(read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?.number)
}

/// The decision is read again under the ledger's lock, so a refresh that was
/// already downloading cannot undo a denial made meanwhile.
pub(crate) async fn offer_staged_update(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    Box::pin(install(runtime, data_dir, cid, Request::Refresh)).await
}

/// The owner approves only the pending CID, rechecked under current trust.
pub async fn approve_pending_app_update(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
) -> Result<InstalledAppRecord> {
    Box::pin(install(runtime, data_dir, cid, Request::Approve)).await
}

async fn install(
    runtime: &Runtime,
    data_dir: &Path,
    cid: &str,
    request: Request,
) -> Result<InstalledAppRecord> {
    let admitted = runtime.admit_app_install(data_dir, cid).await?;
    install_admitted(data_dir, cid, admitted, request).await
}

/// Checking an app takes time. A withdrawal that arrived meanwhile decides, so
/// it never takes the place of a version that works.
pub(crate) async fn install_admitted(
    data_dir: &Path,
    cid: &str,
    admitted: crate::runtime::AdmittedApp,
    request: Request,
) -> Result<InstalledAppRecord> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let crate::runtime::AdmittedApp {
        members,
        manifest,
        signatures,
    } = admitted;
    let (_, publisher_did) = members
        .first()
        .ok_or_else(|| anyhow::anyhow!(say!("cli.the_app_has_no_publisher")))?;
    // A new installation must match this Runtime, even when older entries do not.
    manifest.validate().map_err(anyhow::Error::msg)?;
    let app = InstalledAppRecord {
        publisher_did: publisher_did.clone(),
        app_name: manifest.name,
        active_cid: cid.into(),
        active_version: manifest.version,
        wit_interfaces: Some(manifest.wit_interfaces),
        access: manifest.access,
        approved_asks: manifest.asks,
        previous_cid: None,
        pending_update: None,
        declined_cid: None,
        publisher_ticket: None,
        install_number: 0,
        updated_at: crate::auth::now_ts(),
    };
    // An update that a refresh found waits for the owner in any case.
    if request != Request::Refresh {
        crate::outside_services::all_here(&dir, &app.approved_asks)?;
    }
    // Two locks, always in this order: the one under which bundles and their
    // signatures are stored, and inside `commit` the one of the list. So the
    // list never names a publisher that the stored files do not have.
    let stored = wait_for_signature_lock(&dir).await?;
    tokio::task::spawn_blocking(move || {
        // Held here and not by the caller: a request that is cancelled goes
        // away, and this work goes on.
        let _stored = stored;
        commit(&dir, app, &members, &signatures, request)
    })
    .await?
}

/// Another process may hold the lock for a moment, so wait a little for it.
/// 100 attempts, 100 ms apart: 10 s. The list lock is taken only after this.
pub(crate) async fn wait_for_signature_lock(
    dir: &Path,
) -> Result<crate::provider_install::ProviderLifecycle> {
    let busy = |error: &anyhow::Error| {
        let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
        kind == Some(io::ErrorKind::WouldBlock)
    };
    for _ in 0..100 {
        match crate::provider_install::lock_lifecycle(dir).await {
            Err(error) if busy(&error) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            held => return held,
        }
    }
    anyhow::bail!(BUSY)
}

#[cfg(unix)]
static INSTALLED_APP_LOCKS: crate::auth_state_files::HomeMutexes = std::sync::OnceLock::new();

#[cfg(unix)]
fn commit(
    dir: &Path,
    mut app: InstalledAppRecord,
    members: &BundleMembers,
    signatures: &[(String, crate::bundle_admission::AcceptedSignature)],
    request: Request,
) -> Result<InstalledAppRecord> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    let approve = request == Request::Approve;
    let _guard = custody::home_mutex(&INSTALLED_APP_LOCKS, dir)
        .lock()
        .map_err(|_| anyhow::anyhow!(say!("cli.installed_app_lock_failed")))?;
    let path = dir.join(FILE);
    custody::ensure_regular_auth_parent(dir, path.parent().unwrap())?;
    let lock =
        custody::open_regular_lock_file(&path.with_extension("json.lock"), "installed apps")?;
    let _lock = FileLock::exclusive(lock)?;
    crate::runtime::check_members(members, &crate::bundle_revocation::load_revocations(dir)?)?;
    let mut ledger = read_for_store(dir)?;
    // Their files are installed, so the stored signature changed since. Only the
    // first publisher's own signature brings that app back.
    if let Some(first) = members
        .iter()
        .find_map(|(id, signer)| ledger.used_by_another(id, signer))
    {
        let key = crate::bundle_admission::short_key(&first);
        return Err(crate::bundle_admission::BundleRefusal::PublisherChanged(key).into());
    }
    crate::bundle_admission::check_stored_signatures(dir, signatures)?;
    // The slots and signatures share one store. Its own name and the folders
    // above it must last before the installed list can point to it.
    let store = crate::bundle_admission::by_cid(dir);
    elastos_common::durable_file::confirm(dir, &store.join(&app.active_cid))?;
    if let Request::Owner(Some(number)) = request {
        ensure!(ledger.number == number, APPS_CHANGED);
    }
    let next = ledger.number + 1;
    let fits = fits(
        &ledger.apps,
        &app.publisher_did,
        &app.app_name,
        &app.active_version,
    );
    let current = ledger
        .apps
        .iter_mut()
        .find(|old| old.publisher_did == app.publisher_did && old.app_name == app.app_name);
    if let Some(old) = current {
        if !approve && old.active_cid == app.active_cid {
            elastos_common::durable_file::confirm(dir, &path)?;
            return Ok(old.clone());
        }
        if request == Request::Refresh && old.declined_cid.as_ref() == Some(&app.active_cid) {
            return Ok(old.clone());
        }
        if let Request::Update(number) = request {
            ensure!(old.install_number == number, APPS_CHANGED);
        }
        fits?;
        if approve {
            ensure!(
                old.pending_update
                    .as_ref()
                    .is_some_and(|p| p.cid == app.active_cid
                        && p.version == app.active_version
                        && p.asks == app.approved_asks),
                say!("cli.pending_app_update_changed")
            );
        }
        if !approve && old.widens(&app.approved_asks) {
            old.pending_update = Some(PendingAppUpdate {
                cid: app.active_cid,
                version: app.active_version,
                asks: app.approved_asks,
            });
            old.declined_cid = None;
            old.updated_at = app.updated_at;
            app = old.clone();
        } else {
            app.previous_cid = Some(old.active_cid.clone());
            app.publisher_ticket = old.publisher_ticket.clone();
            app.install_number = old.install_number;
            *old = app.clone();
        }
    } else {
        ensure!(!approve, say!("cli.this_app_has_no_pending_update"));
        ensure!(!matches!(request, Request::Update(_)), REMOVED_MEANWHILE);
        if let Request::New(number) = request {
            let key = removal_key(dir, &app.publisher_did, &app.app_name);
            let removed = removals().get(&key).copied();
            ensure!(
                removed.is_none_or(|at| at <= number),
                REMOVED_WHILE_INSTALLING
            );
        }
        // The owner removed the app while this refresh was downloading.
        if request == Request::Refresh {
            return Ok(app);
        }
        fits?;
        app.install_number = next;
        ledger.apps.push(app.clone());
    }
    let (root, _) = &members[0];
    ledger.pins.insert(root.clone(), members[1..].to_vec());
    ledger.forget_unused_pins();
    ledger.number = next;
    ledger.validate()?;
    ensure!(
        serde_json::to_vec_pretty(&ledger)?.len() <= MAX_LEDGER_BYTES,
        say!("cli.installed_app_ledger_too_large")
    );
    if let Err(error) = custody::write_secret_json_atomic(&path, &ledger) {
        // The new list can be in place all the same. What it says is what happened.
        if !read_ledger(dir).is_ok_and(|now| now.number == next) {
            return Err(error);
        }
        tracing::warn!(%error, app = %app.app_name, "The app list was saved with an error");
    }
    // A readable list after a failed rename sync can still disappear.
    elastos_common::durable_file::confirm(dir, &path)?;
    Ok(app)
}

#[cfg(all(test, unix))]
#[test]
fn an_install_waits_for_the_store_and_the_list_even_on_retry() -> Result<()> {
    use crate::bundle_admission::tests::{did, key, signed, CID_A};
    use elastos_common::durable_file::stop_after;
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let publisher = key(1);
    let signer = did(&publisher.verifying_key());
    let members: BundleMembers = vec![(CID_A.into(), signer.clone())].into();
    let file = signed(CID_A, &publisher);
    let slot = crate::bundle_admission::by_cid(dir);
    fs::create_dir_all(slot.join(CID_A))?;
    fs::write(slot.join(format!("{CID_A}.sig.json")), &file)?;
    let signature = crate::bundle_admission::AcceptedSignature {
        signer_did: signer.clone(),
        file,
    };
    let signatures = [(CID_A.to_owned(), signature)];
    let app: InstalledAppRecord = serde_json::from_value(serde_json::json!({
        "publisher_did": signer, "app_name": "notes-app", "active_cid": CID_A,
        "active_version": "0.1.0", "approved_asks": [], "updated_at": 1
    }))?;
    let install = || {
        commit(
            dir,
            app.clone(),
            &members,
            &signatures,
            Request::Owner(None),
        )
    };
    assert!(stop_after(0, install).is_none());
    assert!(read_ledger(dir)?.apps.is_empty());
    assert!(stop_after(1, install).is_none());
    assert_eq!(read_ledger(dir)?.apps.len(), 1);
    assert!(stop_after(1, install).is_none());
    assert_eq!(install()?.active_cid, CID_A);
    assert_eq!(read_ledger(dir)?.number, 1);
    Ok(())
}

/// Change the ledger under its locks. An error from `change` writes nothing.
#[cfg(unix)]
fn edit_ledger<T>(dir: &Path, change: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
    use crate::{auth_state_files as custody, host_lock::FileLock};
    let _guard = custody::home_mutex(&INSTALLED_APP_LOCKS, dir)
        .lock()
        .map_err(|_| anyhow::anyhow!(say!("cli.installed_app_lock_failed")))?;
    let path = dir.join(FILE);
    custody::ensure_regular_auth_parent(dir, path.parent().unwrap())?;
    let lock =
        custody::open_regular_lock_file(&path.with_extension("json.lock"), "installed apps")?;
    let _lock = FileLock::exclusive(lock)?;
    let mut ledger = read_ledger(dir)?;
    let done = change(&mut ledger)?;
    ledger.forget_unused_pins();
    ledger.validate()?;
    ensure!(
        serde_json::to_vec_pretty(&ledger)?.len() <= MAX_LEDGER_BYTES,
        say!("cli.installed_app_ledger_too_large")
    );
    custody::write_secret_json_atomic(&path, &ledger)?;
    Ok(done)
}

#[cfg(not(unix))]
fn edit_ledger<T>(_: &Path, _: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
    anyhow::bail!(say!("cli.installed_app_storage_unsupported"))
}

/// Whether this update still waits for the owner's answer about its rights. Inbox
/// asks this before the passkey's yes is used up.
pub(crate) fn update_waits(data_dir: &Path, cid: &str) -> Result<bool> {
    let apps = list_installed_apps(data_dir)?;
    let waits =
        |app: &InstalledAppRecord| app.pending_update.as_ref().is_some_and(|p| p.cid == cid);
    Ok(apps.iter().any(waits))
}

pub fn clear_pending_app_update(dir: &Path, cid: &str) -> Result<()> {
    edit_ledger(dir, |ledger| {
        let Some(app) = ledger.apps.iter_mut().find(|app| {
            app.pending_update
                .as_ref()
                .is_some_and(|pending| pending.cid == cid)
        }) else {
            anyhow::bail!(NOT_PENDING);
        };
        app.pending_update = None;
        app.declined_cid = Some(cid.to_owned());
        ledger.number += 1;
        Ok(())
    })
}

pub(crate) const NOT_INSTALLED: &str = say!("cli.this_app_is_not_installed_2");
pub(crate) const DOWNGRADE: &str = say!("cli.cannot_downgrade_an_installed_app");
pub(crate) const SAME_VERSION: &str = say!("cli.this_version_already_has_an_active_bundle");
pub(crate) const NEEDS_HELPER: &str = say!("cli.this_app_needs_a_helper_program_of_its_own");
pub(crate) const NOT_PENDING: &str = say!("cli.this_app_update_is_no_longer_pending");
pub(crate) const NO_LONGER_NEW: &str = say!("server.this_news_is_no_longer_current_your_app_was");
pub(crate) const OTHER_VERSION: &str = say!("server.the_publisher_does_not_offer_this_version_any");
pub(crate) const VERSION_WITHDRAWN: &str =
    say!("server.the_publisher_withdrew_this_version_so_home");
pub(crate) const PAID_UPDATE: &str = say!("cli.a_paid_app_has_a_new_version_whoever_holds");
const BUSY: &str = say!("cli.home_is_busy_with_other_files_try_again");
pub(crate) const APPS_CHANGED: &str = say!("cli.the_installed_apps_changed_since_this_was");
pub(crate) const REMOVED_MEANWHILE: &str = say!("cli.you_removed_this_app_while_its_update_was");
const REMOVED_WHILE_INSTALLING: &str = say!("cli.you_removed_this_app_while_another_window_was");
pub(crate) const SAME_NAME: &str = say!("cli.an_installed_app_has_the_same_name_with_other");

pub(crate) const HOME_NAME: &str = say!("cli.one_of_homes_own_apps_has_this_name_or_it");
/// The same for the person who makes the app.
pub(crate) const CHOOSE_ANOTHER_NAME: &str = say!("cli.home_keeps_this_name_for_its_own_apps_like");
pub(crate) const NAME_TAKEN: &str = say!("cli.an_app_with_this_name_from_another_publisher");

/// Why an app was not installed or removed, in words for the owner, when they are known.
pub(crate) fn told_to_owner(error: &anyhow::Error) -> Option<String> {
    use crate::bundle_admission::BundleRefusal;
    if let Some(refusal) = error.downcast_ref::<BundleRefusal>() {
        let mut cause = refusal;
        while let BundleRefusal::Requirement { refusal, .. } = cause {
            cause = refusal;
        }
        return match cause {
            BundleRefusal::Revoked { .. } => {
                Some(say!("cli.the_publisher_withdrew_this_app_it_was_not").into())
            }
            BundleRefusal::AsksForAnotherAppsData(_) => {
                Some(say!("cli.this_app_asks_for_the_saved_data_of_another").into())
            }
            BundleRefusal::AskTooWide(_) => {
                Some(say!("cli.this_app_asks_for_more_than_one_app_may_have").into())
            }
            _ => refusal.advice(),
        };
    }
    if let Some(missing) = error.downcast_ref::<crate::outside_services::Missing>() {
        return Some(missing.to_string());
    }
    if let Some(why) = error.downcast_ref::<crate::built_webspaces::offer::NotTaken>() {
        return Some(why.to_string());
    }
    let text = error.to_string();
    if [
        crate::outside_services::kept::TOO_MANY,
        crate::outside_services::kept::NOT_NEWER,
        crate::outside_services::kept::CHANGING,
    ]
    .contains(&text.as_str())
    {
        return Some(text);
    }
    Some(match text.as_str() {
        DOWNGRADE => say!("cli.you_have_a_newer_version_of_this_app_it_stays").into(),
        SAME_VERSION => say!("cli.you_have_this_version_with_other_files_it").into(),
        SAME_NAME
        | NAME_TAKEN
        | HOME_NAME
        | NEEDS_HELPER
        | NO_LONGER_NEW
        | OTHER_VERSION
        | VERSION_WITHDRAWN
        | BUSY
        | REMOVED_MEANWHILE
        | REMOVED_WHILE_INSTALLING => text,
        NOT_INSTALLED => say!("cli.this_app_is_not_installed").into(),
        APPS_CHANGED => say!("cli.this_app_was_installed_again_since_you_asked").into(),
        _ => return None,
    })
}

/// One installation that the owner removes. Its saved data always stays, in the
/// folder of this publisher's app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Removal {
    pub publisher_did: String,
    pub app_name: String,
    pub install_number: u64,
}

/// Take one installation off the list, so Home no longer offers or launches it.
/// Its staged files stay, and the owner can still open one by its CID unless it
/// was withdrawn. The removal is written down, so a Home that stops halfway
/// ends it when it starts again.
pub(crate) fn begin_removal(dir: &Path, removal: &Removal) -> Result<()> {
    let begun = edit_ledger(dir, |ledger| {
        removal.listed(&ledger.apps)?;
        ledger.apps.retain(|app| {
            app.publisher_did != removal.publisher_did || app.app_name != removal.app_name
        });
        ledger.open_removals.push(removal.clone());
        ledger.number += 1;
        let key = removal_key(dir, &removal.publisher_did, &removal.app_name);
        removals().insert(key, ledger.number);
        Ok(())
    });
    // The new list can be in place although writing it reported an error. What
    // the list says is what happened.
    match begun {
        Err(error) => match read_ledger(dir) {
            Ok(ledger) if ledger.open_removals.contains(removal) => {
                tracing::warn!(%error, app = %removal.app_name, "The app list was saved with an error");
                Ok(())
            }
            _ => Err(error),
        },
        begun => begun,
    }
}

/// The number that the list got when this Home took an app off it. An install
/// ends with the Home that runs it, so this needs no file.
type Removals = BTreeMap<(std::path::PathBuf, String, String), u64>;
static REMOVALS: std::sync::Mutex<Removals> = std::sync::Mutex::new(BTreeMap::new());

fn removals() -> std::sync::MutexGuard<'static, Removals> {
    REMOVALS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn removal_key(dir: &Path, publisher: &str, app: &str) -> (std::path::PathBuf, String, String) {
    (
        shared_home_bundle_and_trust_dir(dir),
        publisher.into(),
        app.into(),
    )
}

#[cfg(test)]
pub(crate) fn list_app_for_test(dir: &Path, mut app: InstalledAppRecord) -> Result<Removal> {
    edit_ledger(dir, |ledger| {
        ledger.number += 1;
        app.install_number = ledger.number;
        let removal = Removal {
            publisher_did: app.publisher_did.clone(),
            app_name: app.app_name.clone(),
            install_number: app.install_number,
        };
        ledger.apps.push(app);
        Ok(removal)
    })
}

/// The app's copies have stopped.
pub(crate) fn end_removal(dir: &Path, removal: &Removal) -> Result<()> {
    edit_ledger(dir, |ledger| {
        ledger.open_removals.retain(|open| open != removal);
        Ok(())
    })
}

/// The removals a stopped Home left halfway.
pub(crate) fn open_removals(data_dir: &Path) -> Result<Vec<Removal>> {
    Ok(read_ledger(&shared_home_bundle_and_trust_dir(data_dir))?.open_removals)
}

impl Removal {
    /// The installation this removal means, if the list still has it.
    pub(crate) fn listed<'a>(
        &self,
        apps: &'a [InstalledAppRecord],
    ) -> Result<&'a InstalledAppRecord> {
        let app = apps
            .iter()
            .find(|app| app.publisher_did == self.publisher_did && app.app_name == self.app_name)
            .ok_or_else(|| anyhow::anyhow!(NOT_INSTALLED))?;
        ensure!(app.install_number == self.install_number, APPS_CHANGED);
        Ok(app)
    }
}

#[cfg(not(unix))]
fn commit(
    _: &Path,
    _: InstalledAppRecord,
    _: &BundleMembers,
    _: &[(String, crate::bundle_admission::AcceptedSignature)],
    request: Request,
) -> Result<InstalledAppRecord> {
    match request {
        Request::Owner(_)
        | Request::New(_)
        | Request::Update(_)
        | Request::Refresh
        | Request::Approve => {}
    }
    anyhow::bail!(say!("cli.installed_app_storage_unsupported"))
}
