use crate::{
    app_install::{self, InstalledAppRecord},
    built_webspaces::{files::Came, offer},
    bundle_admission::{bundle_signature_path, bundle_slot, BundleRefusal},
    carrier,
    marketplace_capsule_discovery::*,
    outside_services::{self, kept, Service},
    runtime::Runtime,
    stage_cmd,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
pub enum InstallOutcome {
    PublisherTrustRequired {
        publisher_did: String,
        fingerprint: String,
        human_summary: Value,
    },
    /// This version asks for more. The owner decides in Inbox.
    PermissionsWaiting,
    Installed(Box<InstalledAppRecord>),
    /// A service is here. `waits` for the owner's yes in Inbox, or it is an
    /// update that asks for nothing new.
    Service {
        word: String,
        waits: bool,
    },
    /// A WebSpace is a guest here now, under this name.
    WebSpace(String),
}
/// Neither Home's own apps nor its components have this app's name.
fn name_is_free(home: &Path, p: &Listing) -> Result<()> {
    let installed = crate::api::capsule_inventory::installed_external_component_names(home)
        .context("inventory_unavailable")?;
    let name = p.name.to_ascii_lowercase();
    let taken = crate::runtime::reserved_resident_name(&name)
        || installed.iter().any(|n| n.eq_ignore_ascii_case(&name));
    ensure!(!taken, "resident_name_reserved");
    Ok(())
}
/// What is known already is said before anybody is asked to trust anybody.
fn known_already(home: &Path, p: &Listing) -> Result<()> {
    if p.webspace.is_some() {
        return offer::may_come(home, &p.publisher_did, &p.name, &p.version);
    }
    match &p.service {
        Some(service) => {
            service.program_here()?;
            kept::may_come(home, service, &p.bundle_cid)
        }
        // Only an app takes its name here. A service has its maker's own before its word.
        None => {
            name_is_free(home, p)?;
            outside_services::all_here(home, &p.asks)
        }
    }
}
/// What this Home knows already can refuse an app or a service.
fn may_store(home: &Path, p: &Listing) -> Result<()> {
    if p.service.is_none() && p.webspace.is_none() {
        app_install::may_install(home, p)?;
    }
    let withdrawn = crate::bundle_revocation::load_revocations(home)?;
    crate::bundle_admission::check_bundle_not_revoked(&withdrawn, &p.bundle_cid, &p.publisher_did)?;
    Ok(())
}
/// Whether this Home would refuse the app, without asking its publisher. A
/// person asks this before they pay for it. `allow_ended`: the day of the offer
/// is over, and a purchase that Wallet already has still has to pass the rest.
pub(crate) fn could_install(
    home: &Path,
    notice: &CapsuleAnnouncementV1,
    allow_ended: bool,
) -> Result<()> {
    match verify_capsule_announcement(notice) {
        Ok(()) => {}
        Err(error) if allow_ended && error.to_string() == "offer_ended" => {}
        Err(error) => return Err(error),
    }
    known_already(home, &notice.payload)?;
    may_store(home, &notice.payload)
}
/// Fetch an offer into a folder of its own. Buy checks the bundle before asking
/// for payment. Install also checks the pass and tries the app in a worker.
/// The answer is the folder and the publisher's address.
pub(crate) async fn fetch_offered(
    runtime: &Runtime,
    endpoint: &iroh::Endpoint,
    home: &Path,
    p: &Listing,
    unbought: bool,
) -> Result<(tempfile::TempDir, String)> {
    let peer = carrier::did_to_public_key(&p.holder_did).context("invalid_holder")?;
    let client = carrier::CarrierClient::connect_known_endpoint(endpoint, peer.into(), 10)
        .await
        .context("publisher_not_reached")?;
    let checked = fetch_and_check(&client, runtime, home, p, unbought).await;
    client.close().await;
    let temp = checked?;
    let ticket = carrier::known_peer_ticket(endpoint, peer).await;
    Ok((temp, ticket))
}

async fn fetch_and_check(
    client: &carrier::CarrierClient,
    runtime: &Runtime,
    home: &Path,
    p: &Listing,
    unbought: bool,
) -> Result<tempfile::TempDir> {
    let (cid, mismatch) = (&p.bundle_cid, "announcement_manifest_mismatch");
    let temp = client.fetch_published_bundle_to_tempdir(cid).await;
    let temp = temp.map_err(|error| {
        // The publisher's Home answered, so it is never "not reached".
        let code = match error.to_string().as_str() {
            carrier::FETCHED_OTHER_FILES => mismatch,
            "not_published" => "offer_ended",
            "publisher_busy" => "publisher_busy",
            _ => "transfer_failed",
        };
        error.context(code)
    })?;
    let (folder, signature) = fetched(&temp, cid);
    let (bundle, report) = stage_cmd::staged_walk(&folder)?;
    ensure!(bundle.cid().to_string() == *cid, mismatch);
    let accepted = runtime
        .check_bundle_signature(&signature, &bundle.cid())
        .await?;
    ensure!(accepted.signer_did == p.publisher_did, "publisher_mismatch");
    let file: Value = serde_json::from_slice(&accepted.file)?;
    ensure!(file["signature"] == p.detached_signature, mismatch);
    let actual = crate::marketplace_capsule_publish::preview(
        &bundle,
        &p.publisher_did,
        p.holder_did.clone(),
        p.published_at,
        p.detached_signature.clone(),
    )?;
    ensure!(json!(actual) == json!(p), mismatch);
    // What Home knows already can refuse the app before anything of it is stored.
    may_store(home, p)?;
    // Neither a service nor a WebSpace has an app to open.
    if p.service.is_some() || p.webspace.is_some() {
        return Ok(temp);
    }
    // Keep direct pins beside the fetched app until it passes admission.
    // A preview or a refusal drops the whole temporary store.
    let store = if p.dependencies.is_empty() {
        home
    } else {
        temp.path()
    };
    let mut left =
        crate::bundle_admission::budget_after(stage_cmd::STAGING_BUNDLE_WALK_BUDGET, &report);
    for (name, pin) in &p.dependencies {
        let files = client
            .fetch_published_bundle_to_tempdir(pin)
            .await
            .context("transfer_failed")?;
        let (part, sig) = fetched(&files, pin);
        let walked = crate::bundle_admission::walk_under(&part, &mut left)?;
        let signer = runtime
            .check_bundle_signature(&sig, &walked.bundle.cid())
            .await?;
        ensure!(signer.signer_did == p.publisher_did, "publisher_mismatch");
        crate::marketplace_capsule_publish::dependency(
            &walked.bundle,
            name,
            pin,
            &p.publisher_did,
        )?;
        let stored = stage_cmd::stage_bundle(runtime, store, &part, &sig).await?;
        ensure!(
            stored.cid == *pin && stored.signer_did == p.publisher_did,
            mismatch
        );
    }
    // Both paths check the app and all it pins before any worker starts.
    // Storing and listing it later check again, because Home can have changed,
    // and what they refuse then can leave its files in the store.
    runtime
        .admit_app_offer(store, &signature, &bundle, &report, unbought)
        .await
        .map_err(|refusal| match refusal {
            BundleRefusal::NotAComponent(why) if why == crate::component::NOTHING_TO_OPEN => {
                anyhow::anyhow!("app_cannot_open")
            }
            BundleRefusal::StartFailed(why) => {
                tracing::warn!(%why, app = %p.name, "The published app cannot open");
                anyhow::anyhow!("app_cannot_open")
            }
            refusal => refusal.into(),
        })?;
    Ok(temp)
}
/// Where a fetched app and its signature are.
fn fetched(temp: &tempfile::TempDir, cid: &str) -> (PathBuf, PathBuf) {
    let signature = temp.path().join(format!("{cid}.sig.json"));
    (temp.path().join("bundle"), signature)
}
pub async fn install_discovered_capsule(
    runtime: &Runtime,
    endpoint: &iroh::Endpoint,
    home: &Path,
    notice: &CapsuleAnnouncementV1,
) -> Result<InstallOutcome> {
    verify_capsule_announcement(notice)?;
    let p = &notice.payload;
    known_already(home, p)?;
    // Read before anything is loaded: this is the installation the owner sees.
    let listed = app_install::list_number(home)?;
    let before = app_install::active_app(home, &p.publisher_did, &p.name)?;
    if !p.trusted(runtime.signature_verifier().await.approved_publishers()) {
        return Ok(InstallOutcome::PublisherTrustRequired {
            publisher_did: p.publisher_did.clone(),
            fingerprint: p.publisher_fingerprint.clone(),
            human_summary: p.view(None, false),
        });
    }
    let (temp, ticket) = fetch_offered(runtime, endpoint, home, p, false).await?;
    let cid = &p.bundle_cid;
    let (folder, signature) = fetched(&temp, cid);
    if let Some(service) = &p.service {
        return install_service(
            runtime,
            home,
            service,
            cid,
            (&folder, &signature),
            Some(ticket),
        )
        .await;
    }
    if p.webspace.is_some() {
        let came = Came {
            bundle_cid: cid.clone(),
            version: p.version.clone(),
            ticket,
        };
        let (home, maker) = (home.to_path_buf(), p.publisher_did.clone());
        // It reads and writes files. The fetched folder stays until it is done.
        let let_in = move || {
            let _fetched = temp;
            offer::let_in(&home, &folder, &maker, came)
        };
        let name = tokio::task::spawn_blocking(let_in).await??;
        return Ok(InstallOutcome::WebSpace(name));
    }
    #[cfg(all(test, unix))]
    hold::before_storing(home).await;
    // These files take the place of stored ones that were changed since.
    for (_, pin) in &p.dependencies {
        let id = pin.parse()?;
        let part = bundle_slot(temp.path(), &id);
        let sig = bundle_signature_path(temp.path(), &id);
        stage_cmd::set_changed_aside(home, &id, &p.publisher_did).await?;
        let stored = stage_cmd::stage_bundle(runtime, home, &part, &sig).await?;
        ensure!(
            stored.cid == *pin && stored.signer_did == p.publisher_did,
            "announcement_manifest_mismatch"
        );
    }
    stage_cmd::set_changed_aside(home, &cid.parse()?, &p.publisher_did).await?;
    stage_cmd::stage_bundle(runtime, home, &folder, &signature).await?;
    // The one list of installed apps. Home launches, updates and removes from it.
    let app = match before {
        Some((_, number)) => app_install::update_installed_app(runtime, home, cid, number).await,
        None => app_install::install_new_app(runtime, home, cid, listed).await,
    }?;
    // The app is installed, also when its publisher's address cannot be kept.
    if let Err(error) = app_install::remember_publisher(home, &p.publisher_did, ticket) {
        tracing::warn!(%error, app = %p.name, "The publisher's address was not saved");
    }
    Ok(match app.active_cid == p.bundle_cid {
        true => InstallOutcome::Installed(Box::new(app)),
        false => InstallOutcome::PermissionsWaiting,
    })
}

/// Stores a checked service. It runs when the owner said yes in Inbox. A newer
/// version that asks for nothing more takes over by itself.
async fn install_service(
    runtime: &Runtime,
    home: &Path,
    service: &Service,
    cid: &str,
    (folder, signature): (&Path, &Path),
    ticket: Option<String>,
) -> Result<InstallOutcome> {
    stage_cmd::stage_bundle(runtime, home, folder, signature).await?;
    kept::remember(home, &service.name, &service.publisher_did, ticket)?;
    let here = kept::here(home)?.remove(&service.name).unwrap_or_default();
    Ok(InstallOutcome::Service {
        word: service.word.clone(),
        waits: here.waiting.as_deref() == Some(cid),
    })
}

/// Lets a test act between the check of an app and its storing.
#[cfg(unix)]
#[cfg(test)]
pub(crate) mod hold {
    use std::{collections::HashMap, path::Path, path::PathBuf, sync::Mutex};
    use tokio::sync::oneshot::{channel, Receiver, Sender};

    type Held = (Sender<()>, Receiver<()>);
    static HELD: Mutex<Option<HashMap<PathBuf, Held>>> = Mutex::new(None);

    /// The next install into `home` says on the first that it is there, and goes
    /// on after the second.
    pub(crate) fn next_install(home: &Path) -> (Receiver<()>, Sender<()>) {
        let ((there, reached), (go_on, wait)) = (channel(), channel());
        let mut held = HELD.lock().unwrap();
        let held = held.get_or_insert_with(HashMap::new);
        held.insert(home.to_owned(), (there, wait));
        (reached, go_on)
    }

    pub(super) async fn before_storing(home: &Path) {
        let held = HELD
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|all| all.remove(home));
        if let Some((there, wait)) = held {
            let _ = there.send(());
            let _ = wait.await;
        }
    }
}
