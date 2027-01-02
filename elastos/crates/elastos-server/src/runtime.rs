//! Core runtime implementation

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, RwLock as StdRwLock};
use tokio::sync::RwLock;

use crate::access_gate::{AccessDenial, AccessGate, AccessQuery, InstalledGate, PaidLaunch};
use crate::app_openers::{Openers, MADE_ROOM};
use crate::bundle_admission::{self, AcceptedSignature, BundleKind, BundleRefusal};
use crate::bundle_revocation::{load_revocations, RevocationSet};
use crate::model_budget::{AgentKey, ModelBudget};
use crate::resource_bridge::{BridgePrincipal, LaunchContent};
use elastos_bundle_identity::{checked_bundle_within, Budget, CheckedBundle, LabCid};
use elastos_common::{AuthorityBound, CapsuleManifest, CapsuleType, ElastosError, Result};
use elastos_compute::providers::screen::words::{FileRef, Refused};
use elastos_compute::providers::screen::{Answered, AppScreen, Who};
use elastos_compute::providers::{
    component_bridge_leg, BridgeHostcall, BridgeHostcallAsync, ComponentBridgeLeg,
    ComponentProvider, ModuleBundle, APP_ENDED, STOPPED_BEFORE_RUN, STOPPED_DURING_START,
};
use elastos_compute::{CapsuleHandle, ComputeProvider, ResidentLifecycle};
use elastos_storage::StorageProvider;

use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capsule::check_entrypoint_file;
use elastos_runtime::primitives::audit::AuditEvent;
use elastos_runtime::primitives::SecureTimestamp;
use elastos_runtime::provider::ProviderRegistry;
use elastos_runtime::signature::{hash_content, SignatureVerifier};

/// Test only: the next component host call panics inside the guest's call.
#[cfg(test)]
static PLANT_HOST_PANIC: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static HOST_PANIC_HOLD: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static HOST_PANIC_RELEASE: AtomicBool = AtomicBool::new(false);

/// Plant one panic in the next host call a guest makes. The flag is consumed
/// by that call. Release builds do not carry this.
#[cfg(test)]
pub(crate) fn plant_host_panic() {
    PLANT_HOST_PANIC.store(true, Ordering::Release);
}

/// Keep that panic inside the host call until [`release_planted_host_panic`].
/// The wait is the host thread, at most 20 seconds, and it is not guest fuel.
#[cfg(test)]
pub(crate) fn hold_planted_host_panic() {
    HOST_PANIC_RELEASE.store(false, Ordering::Release);
    HOST_PANIC_HOLD.store(true, Ordering::Release);
}

#[cfg(test)]
pub(crate) fn release_planted_host_panic() {
    HOST_PANIC_RELEASE.store(true, Ordering::Release);
}

#[cfg(test)]
fn take_planted_host_panic() -> bool {
    let planted = PLANT_HOST_PANIC.swap(false, Ordering::AcqRel);
    if planted && HOST_PANIC_HOLD.load(Ordering::Acquire) {
        let started = std::time::Instant::now();
        while !HOST_PANIC_RELEASE.load(Ordering::Acquire)
            && started.elapsed() < std::time::Duration::from_secs(20)
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        HOST_PANIC_HOLD.store(false, Ordering::Release);
    }
    planted
}

/// The status of an activation that answered `starting` and whose worker has
/// not yet reported that the guest entered `run`.
pub const CAPSULE_STARTING: &str = "starting";
/// The one answer to an activation's start: it is ready to run, or it ended
/// before that, with the cause.
type StartAnswer = tokio::sync::watch::Receiver<Option<std::result::Result<(), String>>>;

/// A listed activation and the launches that wait for it, all under the one
/// lock of [`Runtime::openings`]. Joining, leaving, taking the answer and the
/// decision to end it are each one step there.
struct Opening {
    answer: StartAnswer,
    /// The launches that started or joined it and have not left.
    waiting: usize,
    /// A launch took the answer, so a person sees the app or its failure.
    shown: bool,
    /// How many launches joined it.
    joins: u64,
    /// Every launch left first, or its person closed it. It is being stopped;
    /// nobody can join it.
    ending: bool,
}

/// An app that is loaded and not started yet. A start that goes away or fails
/// before that lets go of the app. One that began is ended by its own watcher.
struct Unstarted(Option<(Arc<ComponentProvider>, elastos_common::CapsuleId)>);

impl Unstarted {
    fn new(component: Option<&Arc<ComponentProvider>>, handle: &CapsuleHandle) -> Self {
        let component = component.filter(|_| handle.manifest.is_component_capsule());
        Self(component.map(|component| (component.clone(), handle.id.clone())))
    }
}

impl Drop for Unstarted {
    fn drop(&mut self) {
        if let Some((component, id)) = self.0.take() {
            tokio::spawn(async move { component.drop_unstarted(&id).await });
        }
    }
}

/// The app a launch is counted for, and whether that app was there before it.
type Held = StdMutex<Option<(String, bool)>>;

tokio::task_local! {
    /// The app that the launch running this start is counted for.
    static HELD: Arc<Held>;
}

/// A launch and its hold on the app it started or joined. It takes the answer
/// or it leaves. When the last one leaves an app that nobody was shown, the
/// app ends, ready or not.
pub(crate) struct Launch {
    runtime: Arc<Runtime>,
    held: Arc<Held>,
}

impl Drop for Launch {
    fn drop(&mut self) {
        let held = self.held.lock().expect("held app").take();
        let Some((id, _)) = held.filter(|(id, _)| self.runtime.leave_opening(id)) else {
            return;
        };
        let runtime = self.runtime.clone();
        tokio::spawn(async move {
            let why = "nobody waited for it to open";
            let _ = runtime.stop_capsule_with_reason(&id, why).await;
        });
    }
}

impl Launch {
    /// Runs a start or a join for this launch. The app is held from the moment
    /// it is counted, so a request that goes away at any await leaves it. A
    /// start is too large to pass by value: it would fill a thread's stack.
    pub(crate) async fn of<T>(
        runtime: &Arc<Runtime>,
        start: std::pin::Pin<Box<impl std::future::Future<Output = T>>>,
    ) -> (T, Self) {
        let launch = Self {
            runtime: runtime.clone(),
            held: Arc::default(),
        };
        let started = HELD.scope(launch.held.clone(), start).await;
        (started, launch)
    }

    /// Whether this launch joined an app that another one had started.
    pub(crate) fn joined(&self) -> bool {
        let held = self.held.lock().expect("held app");
        held.as_ref().is_some_and(|(_, joined)| *joined)
    }

    /// Waits until the app is ready to run, and returns the status to tell. An
    /// app in a process of its own compiles there, after its launch let go of
    /// every lock; the worker's own deadline bounds that. A start that failed,
    /// or was stopped before that, is an error with its cause. The list hides
    /// the entry once revocation settles. DELETE can still read the watcher's
    /// result until retention expires. An agent's end needs its launch lock,
    /// so the caller holds none.
    pub(crate) async fn opened(self) -> std::result::Result<&'static str, String> {
        let held = self.held.lock().expect("held app").clone();
        let answer = held.and_then(|(id, _)| {
            // The entry stays while this launch is counted.
            let openings = self.runtime.openings.lock().expect("openings");
            let answer = openings.get(&id)?.answer.clone();
            Some((id, answer))
        });
        // An app that was compiled before its launch was answered.
        let Some((id, mut answer)) = answer else {
            return Ok(CAPSULE_STARTING);
        };
        let answer = match answer.wait_for(Option::is_some).await {
            Ok(answer) => answer.clone().expect("an answer"),
            Err(_) => Err("its start was lost".into()),
        };
        // Nothing is awaited between the answer and this mark.
        self.runtime.show_opening(&id);
        let Err(cause) = answer else {
            return Ok(CAPSULE_RUNNING);
        };
        Err(format!("the app did not start: {cause}"))
    }
}
/// Dock and Launcher name the Documents capsule. A document open names a file.
/// Only a person of this Home can open Documents without one.
pub(crate) const DOCUMENTS_LAUNCH_REQUIRES_DOCUMENT: &str =
    "documents launch requires a selected document";
/// The status of an activation whose guest is compiled, linked and handed to
/// its `run`.
pub const CAPSULE_RUNNING: &str = "running";
/// The status of an activation that ended.
pub const CAPSULE_STOPPED: &str = "stopped";
/// The status of an activation that trapped.
pub const CAPSULE_FAILED: &str = "failed";
/// The cause of an activation whose guest's `run` returned success.
pub const CAUSE_COMPLETED: &str = "completed";
pub const BOUNDED_V2_REFUSAL: &str = say!("server.apps_with_interface_pins_or_elastos_bus_2_0_0");
const OTHER_PUBLISHER: &str = "Capsule signature verification failed for the installed publisher";
pub(crate) const PAID_AGENT_REFUSAL: &str = "a paid app does not start as an agent";

/// Keep the gate's decision typed until the caller chooses HTTP or CLI errors.
#[derive(Debug)]
pub(crate) enum LaunchError {
    Access(AccessDenial),
    Other(ElastosError),
}

impl From<ElastosError> for LaunchError {
    fn from(error: ElastosError) -> Self {
        Self::Other(error)
    }
}

impl From<LaunchError> for ElastosError {
    fn from(error: LaunchError) -> Self {
        match error {
            LaunchError::Access(denial) => elastos_access_error(denial),
            LaunchError::Other(error) => error,
        }
    }
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Access(denial) => elastos_access_error(denial.clone()).fmt(f),
            Self::Other(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for LaunchError {}

pub(crate) fn access_check_unavailable(denial: &AccessDenial) -> bool {
    match denial {
        AccessDenial::NotConfigured
        | AccessDenial::WebAccess(_)
        | AccessDenial::WalletYes
        | AccessDenial::ContractWallet
        | AccessDenial::Unavailable(_)
        | AccessDenial::UnsupportedChain(_) => true,
        AccessDenial::OwnershipDenied
        | AccessDenial::NoCopy
        | AccessDenial::NoVerifiedWallet
        | AccessDenial::PrincipalRequired => false,
    }
}

pub(crate) fn elastos_access_error(denial: AccessDenial) -> ElastosError {
    let text = denial.to_string();
    if access_check_unavailable(&denial) {
        ElastosError::Compute(text)
    } else {
        ElastosError::PermissionDenied(text)
    }
}

pub(crate) fn bundle_access_refusal(denial: AccessDenial) -> BundleRefusal {
    let text = denial.to_string();
    if access_check_unavailable(&denial) {
        BundleRefusal::AccessUnavailable(text)
    } else {
        BundleRefusal::AccessDenied(text)
    }
}

fn is_human_principal_id(principal_id: &str) -> bool {
    principal_id
        .strip_prefix("person:local:")
        .is_some_and(|id| {
            !id.is_empty()
                && !id
                    .chars()
                    .any(|ch| ch == ':' || ch.is_whitespace() || ch.is_control())
        })
}

/// How long a settled ended activation stays listed, so its session, status
/// and cause can still be read after the response that started it has gone.
/// That end hands the entry's removal to the [`RETENTION_SWEEPER`]; a listing
/// also prunes a settled entry this old. An end whose revocation is not saved
/// is not on this clock.
pub const ENDED_CAPSULE_RETENTION: std::time::Duration = std::time::Duration::from_secs(60);

/// Ended rows kept while their revocation is still unsaved, and activation
/// stops kept after that row has been dropped. A store that never recovers
/// cannot grow either map past this many.
pub(crate) const UNSETTLED_ENDED_CAP: usize = 32;

/// Unknown steps kept for one agent. Older names are dropped past this.
/// Evicting the session row drops that session's names as well.
pub(crate) const MAX_UNKNOWN_STEPS_PER_AGENT: usize = 32;

/// The registry map the Runtime and every activation's end share.
type CapsuleRegistry = RwLock<HashMap<String, RunningCapsuleInfo>>;

#[path = "runtime_retention.rs"]
mod retention;
use retention::{cap_orphan_stops, prune_ended, prune_unsettled_over_cap, RETENTION_SWEEPER};

/// A resident that cannot take the selector is replaced. A full queue, and a
/// principal or manifest refusal, leave the live resident in place.
fn selector_delivery_can_reopen(err: &ElastosError) -> bool {
    match err {
        ElastosError::CapsuleNotFound(_) => true,
        ElastosError::Compute(reason) if reason == "launch selector unavailable" => true,
        _ => false,
    }
}

/// Whether a notice withdraws this bundle. Unreadable notices count as one: a
/// launch would be refused for them too.
fn withdrawn(data_dir: &Path, cid: &str) -> bool {
    bundle_admission::store_revocations(data_dir).map_or(true, |notices| {
        notices.keys().any(|(_, named)| named == cid)
    })
}

fn single_v2_app(manifest: &CapsuleManifest) -> bool {
    // A Home view is no window, and a person looks at one Home.
    let one = manifest.window_policy == Some(elastos_common::CapsuleWindowPolicy::Single)
        || manifest.role == elastos_common::CapsuleRole::Shell;
    manifest.is_component_capsule()
        && manifest.uses_bounded_bus()
        && one
        && manifest.agent.is_none()
}

/// A run that goes on is about to hear of a start of this person.
fn gets_a_start(run: &str, person: &BridgePrincipal) {
    #[cfg(unix)]
    if let Some((session, _)) = person.sign_in() {
        crate::api::home_door::opens_in(run, &session);
    }
    #[cfg(not(unix))]
    let _ = (run, person);
}

/// Home shows one Documents to a person, whatever its window policy says.
fn one_for_a_person(manifest: &CapsuleManifest) -> bool {
    (manifest.name == "documents" && manifest.uses_bounded_bus()) || single_v2_app(manifest)
}

/// Information about a running capsule (for API responses and lifecycle management)
#[derive(Debug, Clone)]
pub struct RunningCapsuleInfo {
    /// Unique capsule instance ID
    pub id: String,
    /// Root identity retained even after the signed closure is released.
    pub bundle_cid: Option<String>,
    /// Capsule name from manifest
    pub name: String,
    /// Current status (`starting`, `running`, `stopped` or `failed`)
    pub status: String,
    /// Capsule type (WASM, MicroVM)
    pub capsule_type: CapsuleType,
    /// Handle for stopping the capsule (optional, not all capsules have handles)
    pub handle: Option<CapsuleHandle>,
    /// The session this instance runs in: the capsule id the bridge and the
    /// pending store use for it, which is also the instance id.
    pub session_id: String,
    /// The principal admission bound the instance to, for an agent launch or
    /// a launch grant.
    pub principal: Option<String>,
    /// Why the activation ended, once it has: `completed` for a natural
    /// return, or the trap's message.
    pub cause: Option<String>,
    /// True only when this end settled the instance's grants, even if the guest trapped.
    pub authority_settled: bool,
    /// Set only by guest storage settlement. A trap also supplies free-form cause text.
    pub wipe_failed: bool,
    /// When the activation ended; `None` while it is starting or running.
    pub ended_at: Option<std::time::Instant>,
}

/// How much of an app's own words Home shows after its end.
const LAST_WORDS: usize = 300;

impl RunningCapsuleInfo {
    /// The words an app itself gave for its end, as a sentence for a person.
    pub(crate) fn last_words(&self) -> Option<String> {
        let (_, said) = self.cause.as_deref()?.split_once(APP_ENDED)?;
        let said: String = said.chars().take(LAST_WORDS).collect();
        Some(format!("The app ended: {said}"))
    }

    /// What its person reads when this app ended with an error. None while it
    /// runs, and after a stop or a normal end.
    pub(crate) fn error_for_its_person(&self) -> Option<String> {
        let failed = self.ended_at.is_some() && self.status == CAPSULE_FAILED;
        let because = || say!("server.the_app_ended_because_of_an_error").into();
        failed.then(|| self.last_words().unwrap_or_else(because))
    }
}

/// Woken after an activation's entry says that it ended.
static CAPSULE_ENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Which unsigned local capsules the Runtime admits.
enum UnsignedCapsules {
    /// A source or CI Home with `dev_mode = true`, at this data directory.
    Allowed(PathBuf),
    /// Only capsules setup installed from the signed release of the Home at this data dir.
    InstalledRelease(PathBuf),
    /// Unsigned capsules are refused. The Home's data dir is known once
    /// admission is configured; a Runtime that was never configured has none.
    Refused(Option<PathBuf>),
}

/// Inputs for reloading `[[trusted_publishers]]` from `trust_dir/config.toml`
/// without losing the base trusted keys configured for this Runtime.
#[derive(Clone)]
struct TrustReload {
    generation: u64,
    base_keys: Vec<ed25519_dalek::VerifyingKey>,
    trust_dir: PathBuf,
}

/// An app that may be installed: who signed each part, what the app is, and the
/// signatures it was checked with.
pub(crate) struct AdmittedApp {
    pub(crate) members: BundleMembers,
    pub(crate) manifest: CapsuleManifest,
    pub(crate) signatures: Vec<(String, AcceptedSignature)>,
}

/// The verified closure a start by CID admitted before anything is loaded.
struct AdmittedClosure {
    members: BundleMembers,
    /// The stored signature each member was admitted with. A child the release
    /// names has none: its record is in the signed release.
    signatures: Vec<(String, AcceptedSignature)>,
    starts: VerifiedBundle,
    accepted: AcceptedSignature,
    launch: Option<Arc<LaunchContent>>,
    page: Option<crate::page_launch::Page>,
    content_name: Option<String>,
}

/// Each admission owns the root followed by the pins from the same walk.
pub(crate) type BundleMembers = Arc<[(String, String)]>;

pub(crate) fn check_members(
    members: &BundleMembers,
    set: &RevocationSet,
) -> std::result::Result<(), BundleRefusal> {
    members
        .iter()
        .try_for_each(|(cid, signer)| bundle_admission::check_bundle_not_revoked(set, cid, signer))
}

/// The Home data directory that owns staged bundles (`capsules/by-cid`) and
/// approved publisher rows (`config.toml`). On a two-process Home the managed
/// Runtime's own `data_dir` is the child directory while the gateway owns the
/// parent directory named by `ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR`.
pub(crate) fn shared_home_bundle_and_trust_dir(data_dir: &Path) -> PathBuf {
    crate::api::gateway::home_launch_auth_data_dir(data_dir)
}

/// Home's own names, in any mix of large and small letters: a person could not
/// tell the two apart, and on a Mac they are one folder.
pub(crate) fn reserved_resident_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("home")
        || name.starts_with("wallet")
        || matches!(
            name.as_str(),
            "system"
                | "inbox"
                | "shell"
                | "people"
                | "library"
                | "documents"
                | "browser"
                | "marketplace"
                | "services"
                | "chat-room"
                | "assistant"
                | "agent-host"
                | "archive-manager"
                | "gba-emulator"
                | "media-viewer"
                | "file-viewer"
                | "creator"
                | "custody"
        )
}

pub(crate) fn read_trusted_publishers_bounded(
    trust_dir: &Path,
) -> Vec<elastos_runtime::bootstrap::TrustedPublisher> {
    let table = match crate::config_file::read(trust_dir) {
        Ok(table) => table,
        Err(error) => {
            tracing::warn!(
                path = %trust_dir.join("config.toml").display(),
                %error,
                "refusing approved publishers because config.toml could not be read"
            );
            return Vec::new();
        }
    };
    let Some(value) = table.get("trusted_publishers") else {
        return Vec::new();
    };
    match value
        .clone()
        .try_into::<Vec<elastos_runtime::bootstrap::TrustedPublisher>>()
    {
        Ok(publishers) => publishers,
        Err(error) => {
            tracing::warn!(
                path = %trust_dir.join("config.toml").display(),
                %error,
                "refusing approved publishers because trusted_publishers is invalid"
            );
            Vec::new()
        }
    }
}

fn rebuild_verifier(
    base_keys: &[ed25519_dalek::VerifyingKey],
    approved: Vec<elastos_runtime::bootstrap::TrustedPublisher>,
) -> SignatureVerifier {
    let mut verifier = SignatureVerifier::new();
    for key in base_keys {
        if let Err(error) = verifier.add_trusted_key(*key) {
            tracing::error!(%error, "validated base trusted key refused on reload");
        }
    }
    for publisher in approved {
        verifier.add_approved_publisher(publisher);
    }
    verifier
}

/// Whether this verifier accepts what `signer_did` signs.
pub(crate) fn accepts_signer(verifier: &SignatureVerifier, signer_did: &str) -> bool {
    crate::crypto::decode_did_key(signer_did)
        .is_ok_and(|key| bundle_admission::publisher_key_is_accepted(verifier, signer_did, &key))
}

/// Whether every member still has a signer this Home accepts: a key it trusts,
/// a publisher its owner approves, or who signs its installed release. The last
/// is read now, as a start of the release's own member reads it.
fn members_stand(verifier: &SignatureVerifier, dir: &Path, members: &BundleMembers) -> bool {
    let others: Vec<_> = members
        .iter()
        .filter(|(_, signer)| !accepts_signer(verifier, signer))
        .collect();
    if others.is_empty() {
        return true;
    }
    let release = crate::setup::installed_release_source(dir).ok().flatten();
    release.is_some_and(|source| {
        others
            .iter()
            .all(|(_, signer)| source.publisher_dids.contains(signer))
    })
}

/// The keys this Home trusts and the publishers its owner approves, read now.
#[cfg(unix)]
pub(crate) fn home_verifier(
    data_dir: &Path,
) -> std::result::Result<SignatureVerifier, BundleRefusal> {
    let invalid = |error: String| BundleRefusal::ManifestInvalid(error);
    let (config, _) = elastos_runtime::bootstrap::RuntimeConfig::load(data_dir);
    let installed = crate::setup::installed_release_source(data_dir)
        .map_err(|error| invalid(error.to_string()))?;
    let mut base_keys = Vec::new();
    for key in &config.trusted_keys {
        let bytes = hex::decode(key.trim())
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .ok_or_else(|| invalid("a trusted key is not valid".into()))?;
        let key = ed25519_dalek::VerifyingKey::from_bytes(&bytes)
            .map_err(|error| invalid(error.to_string()))?;
        base_keys.push(key);
    }
    for did in installed.iter().flat_map(|source| &source.publisher_dids) {
        let key = crate::crypto::decode_did_key(did).map_err(|error| invalid(error.to_string()))?;
        base_keys.push(key);
    }
    Ok(rebuild_verifier(
        &base_keys,
        read_trusted_publishers_bounded(data_dir),
    ))
}

/// The name of the staged bundle `cid`, when this Home would accept it now:
/// its publisher is still trusted or approved, and it is not withdrawn.
#[cfg(unix)]
pub(crate) fn accepted_bundle_name(
    data_dir: &Path,
    cid: &LabCid,
) -> std::result::Result<String, BundleRefusal> {
    accepted_bundle(data_dir, cid).map(|(name, _)| name)
}

/// The same with the publisher who signed it.
#[cfg(unix)]
pub(crate) fn accepted_bundle(
    data_dir: &Path,
    cid: &LabCid,
) -> std::result::Result<(String, String), BundleRefusal> {
    let invalid = |error: String| BundleRefusal::ManifestInvalid(error);
    let verifier = home_verifier(data_dir)?;
    let file = bundle_admission::bundle_signature_path(data_dir, cid);
    let accepted = bundle_admission::check_bundle_signature(&file, cid, &verifier)?;
    let withdrawn = bundle_admission::store_revocations(data_dir)?;
    bundle_admission::check_bundle_not_revoked(&withdrawn, cid, &accepted.signer_did)?;
    let manifest = bundle_admission::bundle_slot(data_dir, cid).join("capsule.json");
    let bytes = elastos_common::capsule_manifest_file::read(&manifest)
        .map_err(|error| invalid(error.to_string()))?;
    let manifest: CapsuleManifest =
        serde_json::from_slice(&bytes).map_err(|error| invalid(error.to_string()))?;
    Ok((manifest.name, accepted.signer_did))
}

/// A folder start of a component refuses a requirement: that closure is the
/// by-CID start's and the install's. An admitted launch, including a WASM
/// folder the CLI already admitted, already walked its closure, so the loader
/// does not refuse the requirement again.
pub(crate) fn component_folder_requires_refusal(
    admitted_launch: bool,
    manifest: &CapsuleManifest,
) -> Option<String> {
    if admitted_launch {
        return None;
    }
    manifest
        .requires
        .first()
        .filter(|_| manifest.is_component_capsule())
        .map(|requirement| format!("bundle_requirement_unpinned: {}", requirement.name))
}

/// A component folder start outside dev mode, as the folder gate's one walk
/// read it: the manifest that walk read from `capsule.json`, the CID that
/// names the bytes, the entrypoint bytes from that same walk, and the data dir
/// whose by-CID store may accept the CID. `None` for the data dir is a Runtime
/// with no configured Home store.
struct FolderStart {
    manifest: CapsuleManifest,
    manifest_bytes: Vec<u8>,
    #[cfg(unix)]
    budget: Budget,
    cid: FolderIdentity,
    entrypoint: Vec<u8>,
    data_dir: Option<PathBuf>,
}

/// What the one check found out about a component folder.
#[cfg(unix)]
struct HeldFolder {
    /// The signer of its release record, for a member of the release.
    publisher: Option<String>,
    members: bundle_admission::SignedMembers,
    parts: Option<ModuleBundle>,
    /// Whose app it is, for the folder of a staged bundle.
    slot_signer: Option<String>,
}

enum FolderIdentity {
    Walk {
        cid: LabCid,
        /// Kept until the signer is known: the app's record and parts come from
        /// the same snapshot as its entrypoint.
        walked: Box<bundle_admission::WalkedBundle>,
    },
    #[cfg(unix)]
    Archive(Box<crate::release_closure::VerifiedArchiveComponent>),
}

/// The Home accepts this walked CID through its install ledger or its signed slot.
#[cfg(unix)]
pub(crate) enum FolderProof {
    Recorded(LabCid),
    /// The slot, and who signed it.
    SignedSlot(LabCid, String),
}

// Only Unix passes the proof to the shared admission policy. Elsewhere it is
// the signer of the slot that accepted the folder, if one did.
#[cfg(not(unix))]
type FolderProof = Option<String>;

/// Who signed the slot that accepted a folder. An install record names nobody.
fn proof_slot_signer(proof: &FolderProof) -> Option<String> {
    #[cfg(unix)]
    return match proof {
        FolderProof::Recorded(_) => None,
        FolderProof::SignedSlot(_, signer) => Some(signer.clone()),
    };
    #[cfg(not(unix))]
    proof.clone()
}

impl FolderIdentity {
    /// The parts of this app that `signer` signed, from the bytes held here.
    fn admit_parts(
        &self,
        signer: &str,
    ) -> std::result::Result<Option<ModuleBundle>, BundleRefusal> {
        match self {
            Self::Walk { walked, .. } => {
                bundle_admission::admit_module_record(&walked.bundle, signer)
            }
            #[cfg(unix)]
            Self::Archive(archive) => {
                let manifest = bundle_admission::record_manifest(Some(&archive.manifest_bytes))?;
                bundle_admission::admit_loose_records(
                    &archive.entrypoint,
                    &archive.parts,
                    signer,
                    &manifest.part_makers,
                )
            }
        }
    }

    fn archive_verified(&self) -> bool {
        match self {
            Self::Walk { .. } => false,
            #[cfg(unix)]
            Self::Archive(..) => true,
        }
    }

    fn cid_text(&self) -> String {
        match self {
            Self::Walk { cid, .. } => cid.to_string(),
            #[cfg(unix)]
            Self::Archive(archive) => archive.cid.clone(),
        }
    }
}

/// The signer that admitted a capsule: the trusted key that verified it, the
/// installed signed release, or dev_mode's unsigned admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Signer {
    /// A trusted capsule-signing key, named by its `did:key`.
    Key { did: String },
    /// Admitted as a capsule of the installed signed release.
    InstalledRelease,
    /// Admitted unsigned because `dev_mode = true`.
    UnsignedDev,
    /// The existing activation keeps its original launch and audit record.
    Reused(String),
}

/// Navigation data, or what a Home view shows. It gives no right. An externally
/// tagged enum admits exactly one key.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum LaunchSelector {
    ConversationId(String),
    Did(String),
    NotificationId(String),
    /// The page of Sharing that a person chose in System.
    View(String),
    HomeView(Box<crate::home_view::HomeView>),
    /// An installed game, for the app that plays it.
    Game(String),
    /// A file of the person's Library, for a viewer with the larger screen.
    File(String),
    /// The start value of an app with the larger screen: a small JSON object
    /// from the app that opened it. It is data, whatever is in it.
    Start(serde_json::Value),
    /// A start value for the run that the person's window shows. Only when that
    /// run is over does a new one begin with it.
    OpenRun {
        run: String,
        start: serde_json::Value,
    },
}

impl LaunchSelector {
    pub(crate) fn valid_for(&self, name: &str) -> bool {
        match (name, self) {
            (_, Self::Start(value) | Self::OpenRun { start: value, .. }) => {
                crate::app_screens::is_start_value(value)
            }
            ("chat-room", Self::ConversationId(id)) => {
                crate::collaboration_protocol::validate_id(id, "conversation_id").is_ok()
            }
            ("people", Self::Did(did)) => crate::crypto::decode_did_key(did).is_ok(),
            ("inbox", Self::NotificationId(id)) => {
                !id.is_empty()
                    && id.len() <= 256
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
            }
            (crate::api::gateway::SHARING_APP, Self::View(page)) => {
                matches!(page.as_str(), "mine" | "people")
            }
            ("home-cli", Self::HomeView(view)) => view.fits(),
            // Whether the app takes games or files is decided at the start, by
            // its checked manifest.
            (_, Self::Game(id)) => {
                (1..=128).contains(&id.len())
                    && !id.starts_with('.')
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }
            (_, Self::File(uri)) => {
                uri.starts_with("localhost://")
                    && uri.len() <= 4096
                    && !uri.chars().any(char::is_control)
            }
            _ => false,
        }
    }

    /// What a viewer is opened with, if this is that.
    fn opened(&self) -> Option<crate::game_launch::Opened> {
        use crate::game_launch::Opened;
        match self {
            Self::Game(id) => Some(Opened::Installed(id.clone())),
            Self::File(uri) => Some(Opened::Library(uri.clone())),
            _ => None,
        }
    }
}

pub(crate) struct BundleLaunch {
    principal: Option<BridgePrincipal>,
    selector: Option<LaunchSelector>,
}

impl From<Option<BridgePrincipal>> for BundleLaunch {
    fn from(principal: Option<BridgePrincipal>) -> Self {
        Self {
            principal,
            selector: None,
        }
    }
}

pub(crate) enum LaunchInput {
    Document(String),
    Selector(LaunchSelector),
}

/// The running apps that came as signed bundles, by capsule id. Each has its
/// own folder for saved data, and its calls are held to it. A program of the
/// release and an agent are not here.
type BundleApps = Arc<StdRwLock<HashMap<String, crate::app_data::AppData>>>;

fn forget_bundle_app(apps: &BundleApps, id: &elastos_common::CapsuleId) {
    let mut apps = apps.write().unwrap_or_else(|err| err.into_inner());
    apps.remove(&id.0);
}

/// Whether a start waits for the activation to end.
enum LaunchMode {
    /// Wait for the guest's `run` to end: a CLI run, a bundle start, a test.
    Bounded(BundleMembers, Option<PathBuf>),
    /// A component returns once its guest entered `run`, and stays in the
    /// registry until it ends. Other capsule types stay bounded.
    Detached,
    /// The activation's stop owns these identities until the watcher ends it.
    /// The last field is the installation Home listed when this start was
    /// admitted, or `None` for a bundle it did not list. A start of files that
    /// were never staged has no such field.
    DetachedBundle(BundleMembers, Option<PathBuf>, Option<Option<u64>>),
}

impl LaunchMode {
    fn bounded() -> Self {
        Self::Bounded(Arc::default(), None)
    }
}

/// The shared loader preserves the refusal for callers that start by CID.
/// Folder and agent launches expose the same refusal through their manifest error.
#[derive(Debug)]
enum StartFailure {
    Runtime(ElastosError),
    Bundle(BundleRefusal),
}

impl From<ElastosError> for StartFailure {
    fn from(error: ElastosError) -> Self {
        Self::Runtime(error)
    }
}

impl From<StartFailure> for ElastosError {
    fn from(error: StartFailure) -> Self {
        match error {
            StartFailure::Runtime(error) => error,
            StartFailure::Bundle(refusal) => Self::InvalidManifest(refusal.to_string()),
        }
    }
}

impl From<StartFailure> for BundleRefusal {
    fn from(error: StartFailure) -> Self {
        match error {
            StartFailure::Runtime(error) => Self::StartFailed(error.to_string()),
            StartFailure::Bundle(refusal) => refusal,
        }
    }
}

/// Identity and manifest returned by signed folder admission.
pub struct FolderAdmission<'a> {
    runtime: &'a Runtime,
    cid: String,
    manifest: Vec<u8>,
    signer: Signer,
    release_publisher: Option<String>,
    members: bundle_admission::SignedMembers,
}

impl std::fmt::Debug for FolderAdmission<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FolderAdmission")
            .field("cid", &self.cid)
            .finish_non_exhaustive()
    }
}

impl FolderAdmission<'_> {
    pub fn cid(&self) -> &str {
        &self.cid
    }

    pub fn manifest(&self) -> &[u8] {
        &self.manifest
    }
}

#[derive(Clone, Copy)]
enum FolderLaunchPolicy<'a> {
    RuntimeDefault,
    RequireSigned { expected_cid: Option<&'a LabCid> },
    ServeWasm(&'a FolderAdmission<'a>),
}

/// One admitted agent's model identity and ceiling for one activation.
#[derive(Clone)]
struct AgentModelCeiling {
    ceiling: u64,
    key: AgentKey,
}

struct AdmittedComponentStart {
    signer: Option<Signer>,
    members: bundle_admission::SignedMembers,
    manifest: CapsuleManifest,
    entrypoint: Vec<u8>,
    files: bundle_admission::AppFiles,
    manifest_bytes: Vec<u8>,
    model_admission: AgentModelCeiling,
    live_run: Option<AgentLiveRun>,
    cid: String,
}

/// The start/stop gate for one Runtime: the plane generation and one
/// generation per agent. Off bumps a generation while it holds the mutex.
///
/// Lock order for starting and stopping agents. Every path takes these in
/// this order, and none waits on an earlier one while it holds a later one:
///
/// 1. the gateway's Home locks: `confirm`, then `finish`, then the plane's
///    `home_gate`;
/// 2. one agent's launch turn (`launch_turns`);
/// 3. this gate (`hold_off` takes every gate of one Home in address order);
/// 4. `agent_launches`, then `stop_marks`, then `live_runs`; the registry;
///    the agent file lock and the auth lock.
///
/// The launch turn comes before this gate because a Start holds its turn
/// while it loads and takes the gate to register. So the gate is held only
/// for short steps that wait on nothing above it: reading or raising a
/// generation, the `refuse_start` read, and registration. Nothing keeps the
/// gate across a Stop, a record write or a gateway lock. Off, Retire and a
/// plane stop call `hold_off`, which raises the generation and marks this
/// Home's Starts refused under the gate, then lets the gate go. The value it
/// returns keeps new Starts refused until the off flag or the tombstone is
/// written; it is not a lock, so a Stop under it can wait on a launch turn.
#[derive(Default)]
pub(crate) struct StartEpoch {
    plane: u64,
    agents: HashMap<String, u64>,
}

impl StartEpoch {
    pub(crate) fn bump(&mut self, agent_id: Option<&str>) {
        match agent_id {
            Some(agent_id) => {
                let generation = self.agents.entry(agent_id.to_string()).or_insert(0);
                *generation = generation.saturating_add(1);
            }
            None => {
                self.plane = self.plane.saturating_add(1);
            }
        }
    }
}

/// The plane generation and one agent's generation, read under the start gate.
#[derive(Clone, Copy)]
struct StartStamp {
    plane: u64,
    agent: u64,
}

/// One admitted Start that has not registered its guest yet.
struct AdmittedLoad {
    plane: u64,
    agent: u64,
    token: u64,
}

/// Drops this Start's admitted-load note. A later Start for the same agent
/// has its own token, so this drop leaves that note in place.
struct AdmittedLoadGuard<'a> {
    runtime: &'a Runtime,
    agent_id: String,
    token: u64,
}

impl Drop for AdmittedLoadGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .finish_admitted_load(&self.agent_id, self.token);
    }
}

impl<'a> AdmittedLoadGuard<'a> {
    fn begin(runtime: &'a Runtime, agent_id: &str, stamp: StartStamp) -> Self {
        static LOAD_TOKENS: AtomicU64 = AtomicU64::new(1);
        let token = LOAD_TOKENS.fetch_add(1, Ordering::Relaxed);
        runtime
            .admitted_loads
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .entry(agent_id.to_string())
            .or_default()
            .push(AdmittedLoad {
                plane: stamp.plane,
                agent: stamp.agent,
                token,
            });
        Self {
            runtime,
            agent_id: agent_id.to_string(),
            token,
        }
    }
}

/// The main ElastOS runtime
pub struct Runtime {
    pub enclaves: std::sync::OnceLock<Arc<crate::enclave::EnclaveManager>>,
    // Keep the storage provider alive for runtime/lifecycle ownership even
    // before direct storage API calls are exposed from this layer.
    _storage: Arc<dyn StorageProvider>,
    /// Compute providers (WASM, crosvm, etc.)
    compute_providers: Vec<Arc<dyn ComputeProvider>>,
    /// Signature verifier for capsule integrity
    signature_verifier: RwLock<SignatureVerifier>,
    /// Inputs for reloading `[[trusted_publishers]]` on each admission check.
    /// Lock order: never held while acquiring `signature_verifier`.
    trust_reload: StdRwLock<Option<TrustReload>>,
    pub(crate) running_bundle_providers: crate::provider_install::RunningBundleProviders,
    /// Unsigned capsule admission; signed capsules always use the verifier.
    unsigned_capsules: RwLock<UnsignedCapsules>,
    /// Provider registry (optional, set when server mode is active). Home keeps
    /// it. This Runtime can stay on record after its Home has stopped, as that
    /// of an agent which did not end, and Home ends only when nobody keeps it.
    provider_registry: RwLock<Option<std::sync::Weak<ProviderRegistry>>>,
    /// Registry of running capsules (for API queries). Shared with each
    /// activation's ending watcher so the entry it wrote at admission can be
    /// ended without the Runtime handle.
    running_capsules: Arc<RwLock<HashMap<String, RunningCapsuleInfo>>>,
    /// The apps that run without a row in that registry.
    unlisted: Arc<StdMutex<UnlistedApps>>,
    /// The starts of listed activations, for [`Launch`].
    openings: StdMutex<HashMap<String, Opening>>,
    /// The one task that prepares apps ahead of a person's press.
    preparing: StdMutex<Option<tokio::task::AbortHandle>>,
    /// Agent starts share this gate so a replay cannot pass between grant
    /// consumption and registration of its running session. The activation's
    /// end holds the same mutex: it puts the start tuple on the one stop
    /// audit, then drops the record.
    agent_launches: Arc<tokio::sync::Mutex<AgentLaunchState>>,
    /// Live Stop tokens and the committed stop mark. A non-empty token set
    /// is that agent's stopping mark. Lock order: `agent_launches`, then this
    /// mutex. It is held for a few instructions and never across an await.
    /// Drop of a token takes only this mutex. The committed mark is written
    /// here, in the same hold as the cause, so that write does not await.
    stop_marks: Arc<StdMutex<AgentStopMarks>>,
    /// This Runtime's plan instances and the effects that have reached their
    /// work. Another Runtime has another book, so one end cannot see the
    /// other's session.
    pub(crate) plan_book: Arc<StdMutex<PlanBook>>,
    /// One live run per agent. Set when the run is admitted. Cleared when
    /// that run's ending releases it, and also when the start is dropped
    /// before the ending owns it. The token travels with the start that
    /// admitted it. An effect already in flight keeps it until that effect
    /// is settled or its record is unknown. `agent_launches` covers the grant
    /// check and the session record, not the load. `launch_turns` is one turn
    /// per agent, held from that check until the session record is stored, and
    /// by the end until it has read the record. Different agents do not share
    /// a turn.
    live_runs: Arc<StdMutex<AgentLiveRuns>>,
    launch_turns: Arc<StdMutex<HashMap<String, LaunchTurn>>>,
    /// Serialize a person's single-window opens and Documents replacements
    /// from lookup through registration.
    /// Lock order: this turn, then `agent_launches` when a replaced resident
    /// is stopped. Nothing takes this turn while `agent_launches` is held.
    resident_turns: Arc<StdMutex<HashMap<[u8; 32], LaunchTurn>>>,
    /// Off takes this gate, raises the plane or one agent's generation and
    /// marks new Starts refused, then lets the gate go before it stops. A
    /// Start reads the generation under the gate, loads outside it, and
    /// registers under the gate only when that generation and the on flag
    /// are unchanged. The lock order is at [`StartEpoch`].
    /// Every in-flight Start for one id keeps its own note. Dropping one
    /// does not erase the others.
    start_epoch: Arc<tokio::sync::Mutex<StartEpoch>>,
    admitted_loads: StdMutex<HashMap<String, Vec<AdmittedLoad>>>,
    /// Reference to the component provider for ABI-specific launch.
    component_provider: Option<Arc<ComponentProvider>>,
    host_state: Arc<elastos_compute::providers::HostState>,
    /// Per-launch manifest capability ceilings for capsule bridge requests.
    bridge_manifest_capabilities: Arc<StdRwLock<HashMap<String, Vec<AuthorityBound>>>>,
    bundle_apps: BundleApps,
    /// Whose identity and whose signature each running app has, by its id.
    bridge_principal_dids: Arc<StdRwLock<HashMap<String, RunningIdentity>>>,
    /// Model-token ceiling for an admitted agent, by capsule id. A missing
    /// entry is not an admitted agent. Present, including 0, is the ceiling
    /// admission recorded and passed into the start. The manifest is not
    /// read again for this number.
    bridge_model_token_ceilings: Arc<StdRwLock<HashMap<String, AgentModelCeiling>>>,
    model_budget: Arc<ModelBudget>,
    model_offer_bounds: Arc<StdRwLock<HashMap<String, crate::resource_bridge::ModelOfferBound>>>,
    /// The capability store and manager a detached activation's end settles
    /// through, set with the provider registry. `None` is a Runtime with no
    /// capability plane (the CLI): an ending there has nothing to settle.
    instance_authority: StdRwLock<Option<InstanceAuthority>>,
    shared_files: Arc<crate::shared_files::SharedFiles>,
    runs_left: Arc<crate::model_runs::RunsLeft>,
    /// A detached activation's stop request, by its capsule id: the flag the
    /// bridge's wait loop reads and the cause its end records. It goes when
    /// the activation ends.
    activation_stops: Arc<StdRwLock<HashMap<String, Arc<ActivationStop>>>>,
    /// Guests whose files could not be wiped, each with the name of its app.
    unwiped_guests: UnwipedGuests,
    /// For each program a content launch is running, by its capsule id: the
    /// content it was launched with. Kept like the ceilings, beside them.
    launch_contents: Arc<StdRwLock<HashMap<String, Arc<LaunchContent>>>>,
    /// Launches kept for their page after the program's start is over, by a
    /// launch id of their own (`page_launch.rs`). The bridge never reads them.
    pub(crate) page_launches: crate::page_launch::PageLaunches,
    /// The apps that run in a virtual machine of their own.
    machines: std::sync::OnceLock<Arc<crate::supervisor::Supervisor>>,
    /// The rights check for a capsule whose manifest declares `access`.
    /// A Runtime with no rights adapter installed refuses every check.
    pub(crate) access_gate: InstalledGate,
    /// Who installs apps with this Runtime. See [`Runtime::installs_for`].
    installer: std::sync::OnceLock<String>,
    /// Test only: which stop-wait bound applies. The key is this token, not
    /// the heap address of `activation_stops`. Zero is the 40s default.
    #[cfg(test)]
    stop_wait_token: std::sync::atomic::AtomicU64,
    /// Test only: this plant's data folder. Gates, pauses and holds match it.
    /// Set once, before the first gate. A runtime with no folder keeps its
    /// own id so two plants still do not share a gate.
    #[cfg(test)]
    plant_key: std::sync::OnceLock<String>,
}

#[derive(Default)]
struct AgentLaunchState {
    used: HashMap<String, u64>,
    /// The start record for an agent session, keyed by session id. The
    /// session's one end removes it, whether the owner stopped the guest or
    /// the guest ended on its own.
    sessions: HashMap<String, AgentSessionRecord>,
}

/// One Stop's tokens, and the agents whose stop has committed.
/// The token mark is a non-empty set for that agent. `requested` stays
/// after the token is cleared, until Start sees no live row.
#[derive(Default)]
struct AgentStopMarks {
    tokens: HashMap<String, HashSet<u64>>,
    next: u64,
    /// Set once a stop has committed for this agent. Dropping the Stop
    /// token does not clear it. Start stays refused while a live row
    /// remains, and clears it once no live row remains.
    requested: HashSet<String>,
}

/// One Runtime's plan instances, and each effect that has reached its work.
///
/// Lock order: this mutex is never taken while `agent_launches` or
/// `stop_marks` is held, and it is never held across an await. Start takes
/// `agent_launches`, then `stop_marks`. A committed stop writes its mark on
/// `stop_marks` and does not take `agent_launches` again. The end and
/// `try_enter` take only this mutex: the check and the mark are one hold of it.
pub(crate) struct PlanBook {
    instances: HashMap<String, PlanInstance>,
    /// Effect id to the session it is working for. Two effects of one session
    /// are two entries, so the first to finish does not clear the second.
    inflight: HashMap<u64, PlanFlight>,
    /// Effects whose record is unknown. Stop names these and then drops them,
    /// so a run of timeouts does not keep a flight or an instance.
    unknown: Vec<UnknownPlanStep>,
    /// Live-run tokens kept while an effect of an ended session is still in
    /// flight. The last such effect, settled or unknown, drops the token.
    held_runs: HashMap<String, AgentLiveRun>,
    next: u64,
    /// A test's instant. Product reads use the real clock.
    #[cfg(test)]
    clock: Option<std::time::Instant>,
}

struct PlanInstance {
    agent_id: String,
    /// The end has taken this lock. A new effect refuses.
    stopping: bool,
    /// Home was locked. An effect that was let in before refuses too.
    locked: bool,
}

struct PlanFlight {
    session_id: String,
    agent_id: String,
    request_id: String,
}

struct UnknownPlanStep {
    session_id: String,
    agent_id: String,
    request_id: String,
    /// Drop this name at this instant. None while the session is live or a
    /// flight of it is still in progress. The last flight's departure sets it.
    purge_at: Option<std::time::Instant>,
}

/// One step Stop can name after its record was stored as unknown.
pub(crate) struct NamedUnknownStep {
    pub(crate) session_id: String,
    pub(crate) request_id: String,
}

/// What one Stop of a session says, read under one hold of the plan lock.
pub(crate) struct PlanStopDecision {
    /// The session is still live, or an effect of it can still land.
    pub(crate) stopping: bool,
    /// Request ids whose record is unknown. Copied while `stopping`, removed
    /// when this Stop is the one that says stopped.
    pub(crate) unknown_steps: Vec<String>,
}

pub(crate) struct PlanEffectGuard {
    book: Option<Arc<StdMutex<PlanBook>>>,
    id: u64,
    /// The outcome is known. `Drop` then removes this effect and no other.
    /// A drop before that leaves the mark until settlement records unknown.
    release: bool,
}

impl PlanEffectGuard {
    pub(crate) fn idle() -> Self {
        Self {
            book: None,
            id: 0,
            release: true,
        }
    }

    /// The effect returned. The mark comes off this effect only.
    pub(crate) fn release(mut self) {
        self.release = true;
    }
}

impl Drop for PlanEffectGuard {
    fn drop(&mut self) {
        let Some(book) = &self.book else {
            return;
        };
        if !self.release {
            return;
        }
        let mut book = plan_book(book);
        finish_flight(&mut book, self.id, false);
    }
}

fn new_plan_book() -> Arc<StdMutex<PlanBook>> {
    Arc::new(StdMutex::new(PlanBook {
        instances: HashMap::new(),
        inflight: HashMap::new(),
        unknown: Vec::new(),
        held_runs: HashMap::new(),
        next: 1,
        #[cfg(test)]
        clock: None,
    }))
}

type PlanHomeSlot = std::sync::Weak<StdMutex<PlanBook>>;

fn plan_homes() -> &'static StdMutex<HashMap<PathBuf, PlanHomeSlot>> {
    static HOMES: std::sync::OnceLock<StdMutex<HashMap<PathBuf, PlanHomeSlot>>> =
        std::sync::OnceLock::new();
    HOMES.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn plan_home_key(home: &Path) -> PathBuf {
    std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf())
}

/// The plan book already wired for this Home, when that book is still alive.
/// The agent plane is the only caller, and that plane listens on Unix.
#[cfg(unix)]
pub(crate) fn wired_plan_book(home: &Path) -> Option<Arc<StdMutex<PlanBook>>> {
    let homes = plan_homes().lock().unwrap_or_else(|err| err.into_inner());
    homes
        .get(&plan_home_key(home))
        .and_then(PlanHomeSlot::upgrade)
}

/// Within one process, one Home has one plan book for dispatch and Stop.
/// A second live book fails.
/// The installed two-process path runs no agent today and its proof comes with the package.
pub(crate) fn wire_home_runtime(home: &Path, book: &Arc<StdMutex<PlanBook>>) {
    let key = plan_home_key(home);
    let mut homes = plan_homes().lock().unwrap_or_else(|err| err.into_inner());
    let live = homes.get(&key).and_then(PlanHomeSlot::upgrade);
    if let Some(found) = live.as_ref() {
        if !Arc::ptr_eq(found, book) {
            panic!("one Home runs plan dispatch and Stop on two Runtimes within one process");
        }
        return;
    }
    homes.insert(key, Arc::downgrade(book));
}

/// The next id at or after `start` that `occupied` does not already hold.
fn fresh_id(start: u64, occupied: impl Fn(u64) -> bool) -> u64 {
    let mut id = start;
    while occupied(id) {
        id = id.wrapping_add(1);
    }
    id
}

/// Request id to the book that holds its flight. Settlement of `unknown`
/// resolves that flight without holding the book across the dispatch.
fn open_effects() -> &'static StdMutex<HashMap<String, Arc<StdMutex<PlanBook>>>> {
    static OPEN: std::sync::OnceLock<StdMutex<HashMap<String, Arc<StdMutex<PlanBook>>>>> =
        std::sync::OnceLock::new();
    OPEN.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn track_open_effect(request_id: &str, book: &Arc<StdMutex<PlanBook>>) {
    if request_id.is_empty() {
        return;
    }
    open_effects()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(request_id.to_string(), Arc::clone(book));
}

fn forget_open_effect(request_id: &str) {
    if request_id.is_empty() {
        return;
    }
    open_effects()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(request_id);
}

fn finish_flight(book: &mut PlanBook, id: u64, as_unknown: bool) {
    let Some(flight) = book.inflight.remove(&id) else {
        return;
    };
    forget_open_effect(&flight.request_id);
    let session_id = flight.session_id.clone();
    if as_unknown {
        push_unknown(
            book,
            UnknownPlanStep {
                session_id: flight.session_id,
                agent_id: flight.agent_id,
                request_id: flight.request_id,
                purge_at: None,
            },
        );
    }
    reap(book, &session_id);
    release_held_live_run(book, &session_id);
}

fn book_now(book: &PlanBook) -> std::time::Instant {
    #[cfg(test)]
    if let Some(now) = book.clock {
        return now;
    }
    #[cfg(not(test))]
    let _ = book;
    std::time::Instant::now()
}

fn drop_due_unknown(book: &mut PlanBook) {
    let now = book_now(book);
    book.unknown
        .retain(|step| step.purge_at.is_none_or(|due| now < due));
}

/// Keeps at most [`MAX_UNKNOWN_STEPS_PER_AGENT`] names for one agent.
/// The oldest name for that agent is the one that goes.
fn push_unknown(book: &mut PlanBook, step: UnknownPlanStep) {
    let agent_id = step.agent_id.clone();
    book.unknown.push(step);
    let over = book
        .unknown
        .iter()
        .filter(|step| step.agent_id == agent_id)
        .count()
        .saturating_sub(MAX_UNKNOWN_STEPS_PER_AGENT);
    for _ in 0..over {
        if let Some(pos) = book
            .unknown
            .iter()
            .position(|step| step.agent_id == agent_id)
        {
            book.unknown.remove(pos);
        }
    }
}

/// Drops names whose purge time has come. A name has none while its session
/// is live or a flight of it is in progress. The registry lock is not held.
fn purge_unknown_session(book: &mut PlanBook, _session_id: &str) {
    drop_due_unknown(book);
}

/// The plan instance is gone or already stopping.
fn session_has_ended(book: &PlanBook, session_id: &str) -> bool {
    book.instances
        .get(session_id)
        .is_none_or(|inst| inst.stopping)
}

/// Names of this session with no purge time get one retention from now.
fn stamp_unknown_retention(book: &mut PlanBook, session_id: &str) {
    let due = book_now(book) + ENDED_CAPSULE_RETENTION;
    for step in &mut book.unknown {
        if step.session_id == session_id && step.purge_at.is_none() {
            step.purge_at = Some(due);
        }
    }
}

/// The last effect of a session drops the live-run token the end parked.
/// Settled and unknown take the same path. The plan lock is held, then the
/// token's drop takes `live_runs`. Nothing takes the plan lock while it holds
/// `live_runs`.
fn release_held_live_run(book: &mut PlanBook, session_id: &str) {
    if book
        .inflight
        .values()
        .any(|flight| flight.session_id == session_id)
    {
        return;
    }
    book.held_runs.remove(session_id);
}

/// The record now says unknown. This effect no longer holds its instance.
/// Stop can answer stopped and name the step. The record is left unknown.
pub(crate) fn resolve_unknown_plan_effect(request_id: &str) {
    let book = open_effects()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(request_id)
        .cloned();
    let Some(book) = book else {
        return;
    };
    let mut locked = plan_book(&book);
    let id = locked
        .inflight
        .iter()
        .find(|(_, flight)| flight.request_id == request_id)
        .map(|(id, _)| *id);
    if let Some(id) = id {
        finish_flight(&mut locked, id, true);
    }
}

fn plan_book(book: &StdMutex<PlanBook>) -> std::sync::MutexGuard<'_, PlanBook> {
    book.lock().unwrap_or_else(|err| err.into_inner())
}

fn instance_open(book: &PlanBook, session_id: &str, agent_id: &str) -> bool {
    book.instances
        .get(session_id)
        .is_some_and(|inst| !inst.stopping && inst.agent_id == agent_id)
}

fn reap(book: &mut PlanBook, session_id: &str) {
    if book
        .inflight
        .values()
        .any(|flight| flight.session_id == session_id)
    {
        return;
    }
    if session_has_ended(book, session_id) {
        stamp_unknown_retention(book, session_id);
    }
    if book
        .instances
        .get(session_id)
        .is_some_and(|inst| inst.stopping)
    {
        book.instances.remove(session_id);
    }
}

impl PlanBook {
    fn mark_stopping(&mut self, session_id: &str) {
        if let Some(inst) = self.instances.get_mut(session_id) {
            inst.stopping = true;
        }
        reap(self, session_id);
    }

    #[cfg(all(test, unix))]
    pub(crate) fn close_for_test(&mut self, session_id: &str) {
        self.mark_stopping(session_id);
    }

    /// Home was locked. A yes from before that holds for no further step, also
    /// when an agent does not stop and Home is open again.
    #[cfg(unix)]
    pub(crate) fn mark_all_stopping(&mut self) {
        for instance in self.instances.values_mut() {
            instance.locked = true;
        }
        let sessions: Vec<_> = self.instances.keys().cloned().collect();
        for session in sessions {
            self.mark_stopping(&session);
        }
    }
}

#[cfg(test)]
type PlanDecisionHook = Box<dyn Fn(&mut PlanBook) + Send>;

#[cfg(test)]
static PLAN_DECISION_HOOK: std::sync::LazyLock<StdMutex<HashMap<String, PlanDecisionHook>>> =
    std::sync::LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Runs under the plan lock, before the check-and-mark, and only for this
/// session, so a test can close the instance in the same hold. Each session
/// keeps its own hook: one test cannot replace another's. The hook is given
/// `&mut PlanBook` while the caller still holds the lock, so it cannot drop
/// that lock.
#[cfg(all(test, unix))]
pub(crate) fn arm_plan_decision_hook(
    session_id: &str,
    hook: impl Fn(&mut PlanBook) + Send + 'static,
) {
    PLAN_DECISION_HOOK
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(session_id.to_string(), Box::new(hook));
}

#[cfg(all(test, unix))]
pub(crate) fn disarm_plan_decision_hook(session_id: &str) {
    PLAN_DECISION_HOOK
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(session_id);
}

#[cfg(test)]
fn take_plan_decision_hook(session_id: &str) -> Option<PlanDecisionHook> {
    PLAN_DECISION_HOOK
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(session_id)
}

/// Held after the end marks the instance and before `release` drops the
/// step's admission. A dispatch after that drop cannot see the mark.
#[cfg(all(test, unix))]
pub(crate) struct PlanEndPause {
    pub entered: Arc<tokio::sync::Notify>,
    pub release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
struct PlanEndGate {
    session_id: String,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static PLAN_END_GATES: StdMutex<Vec<PlanEndGate>> = StdMutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) fn arm_after_plan_end_mark(session_id: &str) -> PlanEndPause {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    PLAN_END_GATES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(PlanEndGate {
            session_id: session_id.to_string(),
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
    PlanEndPause { entered, release }
}

#[cfg(all(test, unix))]
async fn pause_after_plan_end_mark(session_id: &str) {
    let gate = {
        let mut gates = PLAN_END_GATES.lock().unwrap_or_else(|err| err.into_inner());
        let pos = gates.iter().rposition(|gate| gate.session_id == session_id);
        pos.map(|pos| gates.swap_remove(pos))
    };
    if let Some(gate) = gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
}

impl AgentStopMarks {
    fn holds(&self, agent_id: &str) -> bool {
        self.tokens.get(agent_id).is_some_and(|set| !set.is_empty())
    }
}

/// The facts a Start keeps so the owner's Stop can write the same tuple.
pub(crate) struct AgentStartFacts<'a> {
    pub(crate) agent_id: &'a str,
    pub(crate) owner: &'a str,
    pub(crate) host_cid: &'a str,
    pub(crate) launch_id: &'a str,
    pub(crate) expires_at: u64,
    /// The Home whose plan waits this Start counts against.
    pub(crate) data_dir: &'a std::path::Path,
}

/// One agent session's audit tuple, stored at Start and taken at Stop.
#[derive(Clone)]
pub(crate) struct AgentSessionRecord {
    pub(crate) agent_id: String,
    pub(crate) owner: String,
    pub(crate) host_cid: String,
    pub(crate) launch_id: String,
    pub(crate) session_id: String,
}

/// One launch's content in the Runtime's table, for as long as this value
/// lives. It is put there when the value is made and taken away when the
/// value is dropped, however that happens: at the end of the start, or when
/// the start is cancelled and its future dropped.
struct LaunchHeld {
    table: Arc<StdRwLock<HashMap<String, Arc<LaunchContent>>>>,
    id: String,
}

impl LaunchHeld {
    fn new(
        table: &Arc<StdRwLock<HashMap<String, Arc<LaunchContent>>>>,
        id: &str,
        launch: Arc<LaunchContent>,
    ) -> Self {
        // A poisoned lock still holds the map: the entry goes in all the same,
        // as it goes out in `drop`.
        let mut launches = table.write().unwrap_or_else(|it| it.into_inner());
        launches.insert(id.to_string(), launch);
        drop(launches);
        Self {
            table: table.clone(),
            id: id.to_string(),
        }
    }
}

impl Drop for LaunchHeld {
    fn drop(&mut self) {
        // A poisoned lock still holds the map: the entry goes all the same.
        let mut launches = match self.table.write() {
            Ok(launches) => launches,
            Err(poisoned) => poisoned.into_inner(),
        };
        launches.remove(&self.id);
    }
}

/// Apps without a row among the running capsules, by their capsule ids: a
/// bounded component while its start runs, and a virtual machine until it is
/// stopped. A Home lock and a revoke find them here.
type UnlistedApps = HashMap<String, (Arc<dyn ComputeProvider>, CapsuleHandle, BundleMembers)>;

/// One start on that list, for as long as the start runs.
struct Unlisted {
    list: Arc<StdMutex<UnlistedApps>>,
    id: String,
    /// The app runs on after its start returned.
    stays: bool,
}

impl Unlisted {
    fn new(
        list: &Arc<StdMutex<UnlistedApps>>,
        provider: &Arc<dyn ComputeProvider>,
        handle: &CapsuleHandle,
        members: &BundleMembers,
    ) -> Self {
        let id = handle.id.0.clone();
        let app = (provider.clone(), handle.clone(), Arc::clone(members));
        list.lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(id.clone(), app);
        Self {
            list: list.clone(),
            id,
            stays: false,
        }
    }
}

impl Drop for Unlisted {
    fn drop(&mut self) {
        if !self.stays {
            let mut list = self.list.lock().unwrap_or_else(|err| err.into_inner());
            list.remove(&self.id);
        }
    }
}

/// The capability store and manager a detached activation's end settles and
/// revokes through: the same pair the bridge asked a grant from. A revoke
/// that store cannot save is kept in the pending revocation list of the Home
/// at `data_dir`.
#[derive(Clone)]
struct InstanceAuthority {
    pending_store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    capability_manager: Arc<elastos_runtime::capability::CapabilityManager>,
    data_dir: std::path::PathBuf,
    /// Home writes `capability_store/pending_revocations`. The plane does not.
    persist_revocations: bool,
}

/// Keep the issuing authority and exact row together until the guest accepts the event.
pub(crate) struct FrameFileGrant {
    authority: InstanceAuthority,
    request: elastos_runtime::capability::pending::RequestId,
    token: elastos_runtime::capability::CapabilityToken,
}

impl FrameFileGrant {
    pub(crate) fn encode(&self) -> std::result::Result<(String, String), &'static str> {
        let grant = crate::app_grant_id::id_for_app(&self.token)
            .map_err(|_| "Home could not issue the grant")?;
        Ok((grant, self.token.resource().to_string()))
    }

    pub(crate) fn token(&self) -> &elastos_runtime::capability::CapabilityToken {
        &self.token
    }

    pub(crate) async fn revoke(&self, reason: &str) {
        // A failed save still revokes in memory. Settle the row in both cases.
        if let Err(error) = self
            .authority
            .capability_manager
            .revoke(*self.token.id(), reason)
            .await
        {
            tracing::error!(%error, "could not save the picker revocation");
        }
        self.authority
            .pending_store
            .revoke_request_by(
                self.request.as_str(),
                reason,
                elastos_runtime::capability::Settler::Runtime,
            )
            .await;
    }
}

impl InstanceAuthority {
    /// `Some` for Home's runtime. `None` for the agent plane, whose
    /// revocations stay in the memory store this authority already holds.
    fn revocation_dir(&self) -> Option<&std::path::Path> {
        self.persist_revocations.then_some(self.data_dir.as_path())
    }
}

const RUN_GOES_ON: &str = "a model run did not confirm its end and may still go on";

impl RunningCapsuleInfo {
    /// Whether it ended while a model run of it may still go on.
    pub(crate) fn has_a_run_left(&self) -> bool {
        let cause = self.cause.as_deref();
        cause.is_some_and(|cause| cause.contains(RUN_GOES_ON))
    }
}

const GUEST_WIPE_FAILED: &str = "guest storage wipe failed";
const EARLIER_FILES_LEFT: &str = say!("server.this_apps_earlier_files_could_not_be_removed");

/// What an end could not do. `unlisted` is `Some` only when the grants are not
/// settled; a guest's failed wipe alone leaves them settled.
#[derive(Debug)]
struct EndMiss {
    detail: String,
    unlisted: Option<Vec<TokenId>>,
}

/// Settle one instance. Close the slot even without an authority. `Some`
/// closes that instance's pending plans, revokes its one-use plan token, and
/// revokes the grants in its store. `guests` hears each revoked grant.
async fn settle_instance_authority(
    authority: Option<&InstanceAuthority>,
    capsule_id: &str,
    cause: &str,
    guests: Option<&elastos_compute::providers::ComponentProvider>,
    slot: Option<&Arc<crate::enclave::bridge::Guest>>,
) -> std::result::Result<(), EndMiss> {
    let mut wipe_failed = false;
    if let Some(guest) = slot {
        wipe_failed = guest.wipe().await.is_err();
        #[cfg(test)]
        note_guest_step(if wipe_failed { "not wiped" } else { "wiped" });
        guest.release_managed_shell().await;
    }
    let revoked = match authority {
        Some(authority) => {
            let _ = crate::api::gateway::close_instance_plans(
                &authority.data_dir,
                capsule_id,
                "instance ended",
            );
            crate::resource_bridge::revoke_plan_one_use_tokens(
                &authority.capability_manager,
                &authority.data_dir,
                capsule_id,
            )
            .await;
            crate::api::handlers::settle::settle_and_revoke_guests(
                &authority.pending_store,
                &authority.capability_manager,
                authority.revocation_dir(),
                capsule_id,
                cause,
                guests.map(|g| g.host_state()).as_deref(),
                guests,
            )
            .await
        }
        None => Ok(()),
    };
    let (mut detail, mut unlisted) = (Vec::new(), None);
    if let Err(miss) = revoked {
        detail.push(format!("revocation not saved: {}", miss.detail));
        unlisted = Some(miss.unlisted);
    }
    if wipe_failed {
        detail.push(GUEST_WIPE_FAILED.into());
    }
    if detail.is_empty() {
        return Ok(());
    }
    Err(EndMiss {
        detail: detail.join("; "),
        unlisted,
    })
}

/// The cause an activation records when the task watching it went away before
/// the guest's outcome was known.
const CAUSE_TASK_LOST: &str = "activation task ended before its outcome";

/// Open and committed stops. The first cause stays while any caller remains.
struct StopCalls {
    cause: Option<String>,
    open: HashSet<u64>,
    committed: u64,
}

/// One activation's stop. The cause and the flag are written on commit.
/// The first commit's cause stays. A ticket that is dropped or fails is withdrawn.
struct ActivationStop {
    members: BundleMembers,
    /// The installation this copy runs from. A removal stops only copies of the
    /// installation it takes away, and none that was installed after it.
    install_number: OnceLock<u64>,
    /// The sign-ins that opened this copy, if a person did.
    openers: OnceLock<Arc<Openers>>,
    flag: Arc<crate::resource_bridge::ActivationStopFlag>,
    calls: StdMutex<StopCalls>,
    order: Arc<elastos_compute::providers::ActivationOrder>,
    settled: tokio::sync::Notify,
    /// The Home this activation ran on, so its stop wakes only that Home's
    /// parked plan waits. `None` for a stop that cannot name its Home.
    data_dir: Option<PathBuf>,
    /// When this end failed to save its revocation. The cap drops the oldest
    /// of those stops first, once the row is already gone.
    unsettled_at: StdMutex<Option<std::time::Instant>>,
    /// Grant tokens that did not land on the pending list. The request is
    /// already denied, so this is the copy a later sweep writes. The cap
    /// drops these ids with the stop.
    unlisted: StdMutex<Vec<TokenId>>,
}

impl ActivationStop {
    fn new(data_dir: Option<PathBuf>) -> Self {
        Self {
            members: Arc::default(),
            install_number: OnceLock::new(),
            openers: OnceLock::new(),
            flag: Arc::new(crate::resource_bridge::ActivationStopFlag {
                guest: crate::enclave::bridge::current(),
                ..Default::default()
            }),
            calls: StdMutex::new(StopCalls {
                cause: None,
                open: HashSet::new(),
                committed: 0,
            }),
            order: Arc::default(),
            settled: tokio::sync::Notify::new(),
            data_dir,
            unsettled_at: StdMutex::new(None),
            unlisted: StdMutex::new(Vec::new()),
        }
    }

    fn open_id(&self) -> u64 {
        let mut calls = self.calls.lock().unwrap_or_else(|err| err.into_inner());
        let id = loop {
            let candidate = self.order.stop_intent();
            if !calls.open.contains(&candidate) {
                break candidate;
            }
        };
        calls.open.insert(id);
        id
    }

    /// The first commit writes the cause. A later commit keeps that cause.
    fn finish(&self, id: u64, reason: &str) {
        let quiet = {
            let mut calls = self.calls.lock().unwrap_or_else(|err| err.into_inner());
            if !calls.open.remove(&id) {
                return;
            }
            if self.order.precedes_exit(id) {
                calls.cause.get_or_insert_with(|| match reason {
                    "revoked" => reason.to_owned(),
                    _ => format!("{CAPSULE_STOPPED}: {reason}"),
                });
            }
            calls.committed = calls.committed.saturating_add(1);
            self.flag.requested.store(true, Ordering::Release);
            calls.open.is_empty()
        };
        crate::resource_bridge::notify_plan_waiters(self.data_dir.as_deref());
        if quiet || self.cause().is_some() {
            self.settled.notify_one();
        }
    }

    fn any_open(&self) -> bool {
        let calls = self.calls.lock().unwrap_or_else(|err| err.into_inner());
        !calls.open.is_empty()
    }

    /// A stop is staged while a ticket is open, and committed once the flag
    /// is raised. The watcher may still be writing `ended_at`.
    fn is_stopping(&self) -> bool {
        self.flag.requested.load(Ordering::Acquire) || self.any_open()
    }

    fn withdraw(&self, id: u64) {
        let mut calls = self.calls.lock().unwrap_or_else(|err| err.into_inner());
        calls.open.remove(&id);
        // An open ticket never raised the flag. Its withdrawal cannot
        // undo the end of the instance.
        if calls.open.is_empty() && calls.committed == 0 {
            calls.cause = None;
        }
        if calls.open.is_empty() {
            self.settled.notify_one();
        }
    }

    /// Records the reason and raises the flag. Tests use this for a stop that
    /// has no provider call between the two.
    #[cfg(test)]
    fn request(&self, reason: &str) {
        let id = self.open_id();
        self.finish(id, reason);
    }

    /// The reason this stop was requested with, if any.
    fn cause(&self) -> Option<String> {
        self.calls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .cause
            .clone()
    }

    /// Whether the bridge's wait loop left the guest's call because of this
    /// stop: then the stop, not the call, is what ended the guest.
    fn cancelled(&self) -> bool {
        self.flag.cancelled.load(Ordering::Acquire)
    }
}

/// One caller's ticket. Drop withdraws it unless `commit` already ran.
struct OpenStop {
    stop: Arc<ActivationStop>,
    id: u64,
    reason: String,
    live: bool,
}

impl Drop for OpenStop {
    fn drop(&mut self) {
        if self.live {
            self.stop.withdraw(self.id);
        }
    }
}

impl OpenStop {
    fn stage(stop: &Arc<ActivationStop>, reason: &str) -> Self {
        Self {
            stop: Arc::clone(stop),
            id: stop.open_id(),
            reason: reason.to_string(),
            live: true,
        }
    }

    fn commit(mut self) {
        self.live = false;
        self.stop.finish(self.id, &self.reason);
    }
}

/// Stop-wait bounds for tests. The key is the plant folder plus the token
/// stored on that runtime.
#[cfg(test)]
static TEST_STOP_WAITS: StdMutex<Vec<(String, u64, std::time::Duration)>> =
    StdMutex::new(Vec::new());

#[cfg(test)]
static NEXT_STOP_WAIT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Sessions whose watcher is inside the open-stop wait, and how long that
/// wait lasted once it returned. Keyed by session id.
#[cfg(test)]
static STOP_TICKET_WAIT_NOTES: StdMutex<Vec<String>> = StdMutex::new(Vec::new());

#[cfg(test)]
static STOP_TICKET_WAIT_DONE: StdMutex<Vec<(String, std::time::Duration)>> =
    StdMutex::new(Vec::new());

#[cfg(test)]
fn note_stop_ticket_wait(session_id: &str) {
    let mut notes = STOP_TICKET_WAIT_NOTES
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if !notes.iter().any(|id| id == session_id) {
        notes.push(session_id.to_string());
    }
}

#[cfg(test)]
fn note_stop_ticket_wait_done(session_id: &str, waited: std::time::Duration) {
    STOP_TICKET_WAIT_DONE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push((session_id.to_string(), waited));
}

#[cfg(all(test, unix))]
fn stop_ticket_wait_noted(session_id: &str) -> bool {
    STOP_TICKET_WAIT_NOTES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .any(|id| id == session_id)
}

#[cfg(all(test, unix))]
fn stop_ticket_wait_done(session_id: &str) -> Option<std::time::Duration> {
    STOP_TICKET_WAIT_DONE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .rev()
        .find(|(id, _)| id == session_id)
        .map(|(_, waited)| *waited)
}

/// First observation of whether Stop had marked this agent before its rows
/// were read. Keyed by the plant folder and the agent id.
#[cfg(test)]
static STOP_MARK_BEFORE_ROWS: StdMutex<Vec<(String, String, Option<bool>)>> =
    StdMutex::new(Vec::new());

/// Pauses Stop after its token is set and before the registry is read.
#[cfg(test)]
struct StopRowsGate {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

/// Pauses or panics one admitted Start at a named await, after its live run
/// is set. Keyed by the live-run map so parallel tests stay apart.
#[cfg(test)]
struct LiveRunGate {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    panic: bool,
}

#[cfg(test)]
static LIVE_RUN_GATES: StdMutex<Vec<(String, &'static str, LiveRunGate)>> =
    StdMutex::new(Vec::new());

/// Waits when a test armed `point` for this plant. An unarmed point returns
/// at once. The end uses the same gate as a Start. The key is the data folder.
#[cfg(test)]
async fn await_live_run_gate(key: &str, point: &'static str) {
    let gate = {
        let mut gates = LIVE_RUN_GATES.lock().unwrap_or_else(|err| err.into_inner());
        let Some(pos) = gates
            .iter()
            .rposition(|(stored, name, _)| stored == key && *name == point)
        else {
            return;
        };
        gates.swap_remove(pos).2
    };
    if gate.panic {
        panic!("live run panic at {point}");
    }
    gate.entered.notify_one();
    gate.release.notified().await;
}

#[cfg(test)]
static REFUSE_AFTER_ADMIT: StdMutex<Vec<String>> = StdMutex::new(Vec::new());

#[cfg(test)]
static STOP_ROWS_GATES: StdMutex<Vec<(String, String, StopRowsGate)>> = StdMutex::new(Vec::new());

#[cfg(test)]
static STOP_PANIC_AFTER_MARK: StdMutex<Vec<(String, String)>> = StdMutex::new(Vec::new());

/// A capsule stop that fails before the row ends. Keyed by the plant folder
/// and the session id.
#[cfg(test)]
static FAIL_CAPSULE_STOP: StdMutex<Vec<(String, String)>> = StdMutex::new(Vec::new());

/// Provider `stop` calls observed by a test, keyed by the plant folder.
#[cfg(test)]
static PROVIDER_STOP_CALLS: StdMutex<Vec<String>> = StdMutex::new(Vec::new());

/// Holds provider stops after the reason is staged and before the flag is raised.
#[cfg(all(test, unix))]
struct ProviderStopHold {
    entered: Arc<tokio::sync::Notify>,
    releases: StdMutex<Vec<Arc<tokio::sync::Notify>>>,
    arrived: std::sync::atomic::AtomicUsize,
}

#[cfg(all(test, unix))]
static PROVIDER_STOP_HOLDS: StdMutex<Vec<(String, String, Arc<ProviderStopHold>)>> =
    StdMutex::new(Vec::new());

/// The await that used to sit between the provider's `Ok` and the commit.
#[cfg(all(test, unix))]
struct CommittedStopGate {
    key: String,
    session: String,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static COMMITTED_STOP_GATES: StdMutex<Vec<CommittedStopGate>> = StdMutex::new(Vec::new());

/// The await a test puts between the provider's `Ok` and the commit.
/// Keyed by the plant folder and the session id.
#[cfg(all(test, unix))]
static PRE_COMMIT_GATES: StdMutex<Vec<CommittedStopGate>> = StdMutex::new(Vec::new());

/// One armed pause after a stop has committed. Drop lets the stop continue.
#[cfg(all(test, unix))]
pub(crate) struct CommittedStopPause {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
impl CommittedStopPause {
    pub(crate) async fn entered(&self) {
        self.entered.notified().await;
    }

    pub(crate) fn release(&self) {
        self.release.notify_one();
    }
}

#[cfg(all(test, unix))]
impl Drop for CommittedStopPause {
    fn drop(&mut self) {
        self.release.notify_one();
    }
}

/// One armed hold. Drop releases any stop still waiting on it.
#[cfg(all(test, unix))]
pub(crate) struct ProviderStopPause {
    key: String,
    session: String,
    hold: Arc<ProviderStopHold>,
}

#[cfg(all(test, unix))]
impl ProviderStopPause {
    pub(crate) fn arrived(&self) -> usize {
        self.hold.arrived.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) async fn entered(&self) {
        self.hold.entered.notified().await;
    }

    /// Lets the next waiting stop continue. The last to arrive goes first.
    pub(crate) fn release_one(&self) {
        let release = self
            .hold
            .releases
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .pop();
        if let Some(release) = release {
            release.notify_one();
        }
    }

    /// Lets the earliest waiting stop continue.
    pub(crate) fn release_oldest(&self) {
        let mut releases = self
            .hold
            .releases
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if releases.is_empty() {
            return;
        }
        let release = releases.remove(0);
        drop(releases);
        release.notify_one();
    }
}

#[cfg(all(test, unix))]
impl Drop for ProviderStopPause {
    fn drop(&mut self) {
        let mut holds = PROVIDER_STOP_HOLDS
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(pos) = holds
            .iter()
            .rposition(|(key, session, _)| *key == self.key && session == &self.session)
        {
            holds.swap_remove(pos);
        }
        drop(holds);
        let releases = self
            .hold
            .releases
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        for release in releases {
            release.notify_one();
        }
    }
}

/// What a guest does at the first line of its watcher, before it runs.
/// Keyed by agent id. The launch turn is still held, so the guest's end
/// cannot pass `hold_launch_turn` until the start returns.
#[cfg(all(test, unix))]
pub(crate) enum GuestOpening {
    /// Tell the test whether the plan instance is open, then run the guest.
    Dispatch(tokio::sync::oneshot::Sender<bool>),
    /// End the activation at once, before guest code.
    Exit,
}

#[cfg(all(test, unix))]
static GUEST_OPENING: StdMutex<Vec<(String, GuestOpening)>> = StdMutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) fn arm_guest_opening(agent_id: &str, opening: GuestOpening) {
    GUEST_OPENING
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push((agent_id.to_string(), opening));
}

#[cfg(all(test, unix))]
fn guest_opening_is_armed(agent_id: &str) -> bool {
    GUEST_OPENING
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .any(|(id, _)| id == agent_id)
}

#[cfg(all(test, unix))]
fn take_guest_opening(agent_id: &str) -> Option<GuestOpening> {
    let mut armed = GUEST_OPENING.lock().unwrap_or_else(|err| err.into_inner());
    let pos = armed.iter().rposition(|(id, _)| id == agent_id)?;
    Some(armed.swap_remove(pos).1)
}

/// Pauses one watcher at a named point. The key is the plant's data folder.
#[cfg(all(test, unix))]
struct WatchPause {
    plant: String,
    point: &'static str,
    release: Arc<tokio::sync::Notify>,
    entered: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static WATCH_PAUSES: StdMutex<Vec<WatchPause>> = StdMutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) struct WatchHold {
    pub(crate) release: Arc<tokio::sync::Notify>,
    pub(crate) entered: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
impl Drop for WatchHold {
    fn drop(&mut self) {
        let mut pauses = WATCH_PAUSES.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(pos) = pauses
            .iter()
            .rposition(|pause| Arc::ptr_eq(&pause.release, &self.release))
        {
            pauses.swap_remove(pos);
        }
        drop(pauses);
        self.release.notify_one();
    }
}

#[cfg(all(test, unix))]
fn arm_watch_pause(plant: &str, point: &'static str) -> WatchHold {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    WATCH_PAUSES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(WatchPause {
            plant: plant.to_string(),
            point,
            release: Arc::clone(&release),
            entered: Arc::clone(&entered),
        });
    WatchHold { release, entered }
}

#[cfg(all(test, unix))]
async fn pause_watch(plant: &str, point: &'static str) {
    let pause = {
        let mut pauses = WATCH_PAUSES.lock().unwrap_or_else(|err| err.into_inner());
        let pos = pauses
            .iter()
            .rposition(|pause| pause.plant == plant && pause.point == point);
        pos.map(|pos| pauses.swap_remove(pos))
    };
    if let Some(pause) = pause {
        pause.entered.notify_one();
        pause.release.notified().await;
    }
}

#[cfg(test)]
pub(crate) struct StopRowsPause {
    pub(crate) entered: Arc<tokio::sync::Notify>,
    pub(crate) release: Arc<tokio::sync::Notify>,
}

/// Holds one armed live-run await. Drop removes it if the start never reached it.
#[cfg(test)]
pub(crate) struct LiveRunPause {
    pub(crate) entered: Arc<tokio::sync::Notify>,
    pub(crate) release: Arc<tokio::sync::Notify>,
    key: String,
    point: &'static str,
}

#[cfg(test)]
impl Drop for LiveRunPause {
    fn drop(&mut self) {
        let mut gates = LIVE_RUN_GATES.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(pos) = gates
            .iter()
            .rposition(|(stored, name, _)| *stored == self.key && *name == self.point)
        {
            gates.swap_remove(pos);
        }
    }
}

/// Holds one armed refusal after admission. Drop removes it if the start never took it.
#[cfg(test)]
pub(crate) struct RefuseAfterAdmit {
    key: String,
}

#[cfg(test)]
impl Drop for RefuseAfterAdmit {
    fn drop(&mut self) {
        let mut armed = REFUSE_AFTER_ADMIT
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(pos) = armed.iter().rposition(|stored| *stored == self.key) {
            armed.swap_remove(pos);
        }
    }
}

#[cfg(test)]
pub(crate) struct StopWaitLimit {
    plant: String,
    token: u64,
}

#[cfg(test)]
impl Drop for StopWaitLimit {
    fn drop(&mut self) {
        let mut waits = TEST_STOP_WAITS
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        waits.retain(|(plant, token, _)| plant != &self.plant || *token != self.token);
    }
}

/// Clears this Stop's token when Stop returns or is dropped. It does not
/// clear another Stop's token, and it does not clear `stop_requested`.
pub(crate) struct AgentStopGuard {
    marks: Arc<StdMutex<AgentStopMarks>>,
    agent_id: String,
    token: u64,
}

impl Drop for AgentStopGuard {
    fn drop(&mut self) {
        let mut marks = self.marks.lock().unwrap_or_else(|err| err.into_inner());
        let Some(set) = marks.tokens.get_mut(&self.agent_id) else {
            return;
        };
        set.remove(&self.token);
        if set.is_empty() {
            marks.tokens.remove(&self.agent_id);
        }
    }
}

/// Admitted runs, one set per agent. A non-empty set is that agent's live run.
/// The mutex is held for a few instructions and never across an await.
#[derive(Default)]
struct AgentLiveRuns {
    tokens: HashMap<String, HashSet<u64>>,
    next: u64,
    /// A planted registry row's token, so ending that row removes the same one.
    #[cfg(test)]
    planted: HashMap<String, (String, u64)>,
}

impl AgentLiveRuns {
    fn holds(&self, agent_id: &str) -> bool {
        self.tokens.get(agent_id).is_some_and(|set| !set.is_empty())
    }

    fn admit(&mut self, agent_id: &str) -> u64 {
        let token = fresh_id(self.next, |id| {
            self.tokens
                .get(agent_id)
                .is_some_and(|set| set.contains(&id))
        });
        self.next = token.wrapping_add(1);
        self.tokens
            .entry(agent_id.to_string())
            .or_default()
            .insert(token);
        token
    }

    fn clear(&mut self, agent_id: &str, token: u64) {
        let Some(set) = self.tokens.get_mut(agent_id) else {
            return;
        };
        set.remove(&token);
        if set.is_empty() {
            self.tokens.remove(agent_id);
        }
    }
}

/// One agent's start and its end share this turn. Different agents do not.
/// The owner installed these files as another publisher's app. They do not open
/// as anybody else's. Every admitted member is checked, so a pin keeps the
/// publisher recorded with the installed version.
fn refuse_anothers_files(
    dir: &Path,
    members: &[(String, String)],
) -> std::result::Result<(), BundleRefusal> {
    for (cid, signer) in members {
        match crate::app_install::installed_from_another(dir, cid, signer) {
            Ok(None) => {}
            Ok(Some(publisher)) => {
                return Err(BundleRefusal::PublisherChanged(
                    bundle_admission::short_key(&publisher),
                ));
            }
            Err(error) => {
                tracing::warn!(%error, "Could not read the installed apps");
                return Err(BundleRefusal::StartFailed(
                    "installed app list unavailable".into(),
                ));
            }
        }
    }
    Ok(())
}

/// The number of the installation this bundle opens, or `None` when no version
/// of the app is installed. An installed app opens in its active version only.
fn listed_installation(
    dir: &Path,
    signer: &str,
    name: &str,
    cid: &str,
    members: &[(String, String)],
) -> std::result::Result<Option<u64>, BundleRefusal> {
    refuse_anothers_files(dir, &[(cid.to_owned(), signer.to_owned())])?;
    refuse_anothers_files(dir, members)?;
    match crate::app_install::active_app(dir, signer, name) {
        Ok(Some((active, _))) if active != cid => Err(BundleRefusal::NotActiveVersion),
        Ok(active) => Ok(active.map(|(_, number)| number)),
        Err(error) => {
            tracing::warn!(%error, "Could not read the installed apps");
            Err(BundleRefusal::StartFailed(
                "installed app list unavailable".into(),
            ))
        }
    }
}

/// Who asks for a permission, for the card in Inbox. Unknown parts are empty.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct AskingApp {
    #[serde(default)]
    pub(crate) app: String,
    #[serde(default)]
    pub(crate) publisher_did: String,
    #[serde(default)]
    pub(crate) place: String,
    /// The folder of the person it runs for. See `principal_did::folder_of`.
    #[serde(default)]
    pub(crate) folder: String,
}

type LaunchTurn = Arc<tokio::sync::Mutex<()>>;

/// Owns one admitted run. Dropping it, by the ending, a cancel, a panic, or a
/// refusal after admission, removes only this token.
struct AgentLiveRun {
    runs: Arc<StdMutex<AgentLiveRuns>>,
    agent_id: String,
    token: u64,
    plane: u64,
    agent_epoch: u64,
    data_dir: PathBuf,
}

impl Drop for AgentLiveRun {
    fn drop(&mut self) {
        let mut runs = self.runs.lock().unwrap_or_else(|err| err.into_inner());
        runs.clear(&self.agent_id, self.token);
    }
}

/// Where an end that is still owed runs when its guard is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwedEnd {
    /// In a task of the current runtime.
    Task,
    /// On a thread of its own: the task was dropped before the end finished,
    /// as a runtime shutting down drops the tasks it has not run.
    Thread,
    /// Nowhere: the thread could not finish it either.
    Lost,
}

/// Owns a detached component's admission context until its watcher has
/// ended it. One ending, however the activation ends: the worker is stopped,
/// the session's pending requests are denied and its grants revoked, the
/// ceiling and principal go away, one `capsule_stop` is audited with the
/// cause, and the registry entry records the status, cause and end. Nothing
/// here starts the activation again.
/// A guest's new start that is loaded and waits for the earlier one to end. If
/// it never runs, for whatever reason, the component provider forgets it.
struct PreparedStart(Option<(Arc<ComponentProvider>, elastos_common::CapsuleId)>);

impl PreparedStart {
    fn give_back(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let (component, id) = self.0.take()?;
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        Some(runtime.spawn(async move {
            component.forget_instance(&id).await;
            #[cfg(test)]
            note_guest_step("given back");
        }))
    }
}

impl Drop for PreparedStart {
    fn drop(&mut self) {
        let _ = self.give_back();
    }
}

type UnwipedGuests = Arc<StdMutex<Vec<(String, Arc<crate::enclave::bridge::Guest>)>>>;

/// Test only: what happened to guests' starts, in order.
#[cfg(test)]
static GUEST_STEPS: StdMutex<Vec<&'static str>> = StdMutex::new(Vec::new());
#[cfg(test)]
fn note_guest_step(step: &'static str) {
    GUEST_STEPS.lock().unwrap().push(step);
}

#[path = "runtime_activation_end.rs"]
mod activation_end;
use activation_end::{start_ended_by_stop, ActivationContextHeld};

/// The only place a by-CID start can build a [`VerifiedBundle`].
///
/// The struct's fields are private to this module. A struct literal written
/// outside it, including one shaped `Ok(VerifiedBundle { ... })`, does not
/// compile. [`VerifiedBundle::check`] is the function here that builds one.
mod verified_bundle {
    use std::path::Path;

    use elastos_bundle_identity::{CheckedBundle, LabCid};
    use elastos_common::CapsuleManifest;
    use elastos_compute::providers::ModuleBundle;

    use crate::bundle_admission::{
        self, AcceptedSignature, AdmittedBundle, BundleKind, BundleRefusal,
    };

    /// Only this maker can request a node without closing the graph.
    #[cfg(unix)]
    pub(crate) struct ClosureNode<'a>(
        pub Option<&'a crate::capsule_record::ReleasePins>,
        pub &'a crate::bundle_revocation::RevocationSet,
        (),
    );

    /// A slot or a child held under archive custody. A program loads
    /// from [`VerifiedBundle::into_component`].
    pub(crate) struct VerifiedBundle {
        cid: LabCid,
        /// Who the admission found signed it: the slot signature, or the
        /// release record of a child held under archive custody.
        signer: String,
        admitted: AdmittedBundle,
        parts: Option<ModuleBundle>,
    }

    impl VerifiedBundle {
        /// Builds the bundle the start keeps. The walked CID equals `asked`,
        /// its signature or archive custody holds, the manifest is admitted,
        /// and free programs pass import checks. Paid programs defer the check
        /// to pin admission or, for the program to start, to the rights gate.
        pub(crate) async fn check(
            bundle: &CheckedBundle,
            asked: &LabCid,
            store: &Path,
            (trust, pins): super::ClosureTrust<'_>,
            child: Option<&bundle_admission::VerifiedReleaseChild>,
            budget: elastos_bundle_identity::Budget,
        ) -> std::result::Result<(Self, Option<AcceptedSignature>), BundleRefusal> {
            let bundle = child.map_or(bundle, |child| &child.walked().bundle);
            if bundle.cid() != *asked {
                // Refused either way. Name the part when one is the difference.
                return Err(bundle_admission::changed_part(bundle).unwrap_or_else(|| {
                    BundleRefusal::CidMismatch {
                        asked: asked.to_string(),
                        computed: bundle.cid().to_string(),
                    }
                }));
            }
            // `signed_bundle` checks the publisher and its revocations. A
            // child under archive custody has no slot signature, so its node
            // policy carries the same revocations to the check.
            let signature = bundle_admission::bundle_signature_path(store, asked);
            let signed = match child {
                None => Some(bundle_admission::signed_bundle(&signature, bundle, trust)?),
                Some(_) => None,
            };
            let accepted = signed.as_ref().map(|slot| slot.accepted().clone());
            #[cfg(unix)]
            let (admitted, signer, parts) = {
                use bundle_admission::{admit_capsule, AdmissionPolicy, CapsuleSource};
                let source = match (child, signed.as_ref()) {
                    (Some(child), _) => CapsuleSource::ReleaseChild(child),
                    (None, Some(signed)) => CapsuleSource::Supplied(signed),
                    (None, None) => return Err(BundleRefusal::Unsigned),
                };
                let pins = match &accepted {
                    Some(root) => {
                        bundle_admission::release_for_root(pins, trust.0, &root.signer_did, bundle)
                    }
                    None => pins,
                };
                let policy = AdmissionPolicy::ClosureNode(ClosureNode(pins, trust.1, ()));
                let node = admit_capsule(store, source, policy, budget, store).await?;
                node.into_node()
                    .ok_or(BundleRefusal::SignatureNotAccepted)?
            };
            #[cfg(not(unix))]
            let (admitted, signer, parts) = {
                let _ = (pins, budget);
                let signer = accepted.as_ref().ok_or(BundleRefusal::Unsigned)?;
                let parts = bundle_admission::admit_module_record(bundle, &signer.signer_did)?;
                (
                    bundle_admission::admit_bundle_manifest(bundle)?,
                    signer.signer_did.clone(),
                    parts,
                )
            };
            if admitted.kind == BundleKind::Program && admitted.manifest.access.is_none() {
                crate::component::validate_component_imports_for_manifest(
                    &admitted.component,
                    &admitted.manifest,
                )
                .map_err(BundleRefusal::NotAComponent)?;
            }
            Ok((
                VerifiedBundle {
                    cid: *asked,
                    signer,
                    admitted,
                    parts,
                },
                accepted,
            ))
        }

        pub(super) fn check_paid_dependency(&self) -> Result<(), BundleRefusal> {
            if self.kind() == BundleKind::Program && self.manifest().access.is_some() {
                crate::component::validate_component_imports_for_manifest(
                    &self.admitted.component,
                    self.manifest(),
                )
                .map_err(BundleRefusal::NotAComponent)?;
            }
            Ok(())
        }

        pub(crate) fn cid(&self) -> &LabCid {
            &self.cid
        }

        pub(crate) fn signer(&self) -> &str {
            &self.signer
        }

        pub(crate) fn kind(&self) -> BundleKind {
            self.admitted.kind
        }

        pub(crate) fn manifest(&self) -> &CapsuleManifest {
            &self.admitted.manifest
        }

        pub(crate) fn bus_contract(&self) -> Option<&str> {
            self.admitted.manifest.bus_contract.as_deref()
        }

        pub(crate) fn pins(&self) -> &[(String, String)] {
            &self.admitted.pins
        }

        pub(crate) fn take_pins(&mut self) -> Vec<(String, String)> {
            std::mem::take(&mut self.admitted.pins)
        }

        pub(crate) fn take_files(&mut self) -> std::collections::BTreeMap<String, Vec<u8>> {
            std::mem::take(&mut self.admitted.files)
        }

        /// The checked parts the app may run. The loader takes them once.
        pub(crate) fn take_parts(&mut self) -> Option<ModuleBundle> {
            self.parts.take()
        }

        /// The manifest and the entrypoint bytes the loader compiles.
        pub(crate) fn into_component(self) -> (CapsuleManifest, Vec<u8>) {
            (self.admitted.manifest, self.admitted.component)
        }
    }
}

use crate::capsule_record::ReleasePins;
#[cfg(unix)]
pub(crate) use verified_bundle::ClosureNode;
use verified_bundle::VerifiedBundle;
type ClosureTrust<'a> = (bundle_admission::BundleTrust<'a>, Option<&'a ReleasePins>);

/// Test only: the four tables the installed bridge host call reads for one
/// capsule id, so a row can make a late call under exactly what an end left.
#[cfg(test)]
pub(crate) struct BridgeTables {
    pub principal_did: Option<String>,
    pub manifest_capabilities: Vec<AuthorityBound>,
    pub launch: Option<Arc<LaunchContent>>,
    pub model_token_ceiling: Option<u64>,
    pub stop: Option<Arc<crate::resource_bridge::ActivationStopFlag>>,
}

/// The tables both bridge hostcalls read. Built once where those closures
/// are installed, and captured there. A call looks its own capsule id up
/// and drops the locks before the bridge runs.
impl ComponentBridgeTables {
    fn app(&self, capsule_id: &str) -> Option<crate::app_data::AppData> {
        let apps = self.bundle_apps.read();
        apps.unwrap_or_else(|it| it.into_inner())
            .get(capsule_id)
            .cloned()
    }

    /// An app's limits, led to its own data folder.
    fn own_limits(&self, capsule_id: &str, limits: Vec<AuthorityBound>) -> Vec<AuthorityBound> {
        match self.app(capsule_id) {
            Some(app) => app.own_limits(limits),
            None => limits,
        }
    }
}

struct ComponentBridgeTables {
    bundle_apps: BundleApps,
    registry: std::sync::Weak<ProviderRegistry>,
    capability_manager: Arc<elastos_runtime::capability::CapabilityManager>,
    pending_store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    data_dir: PathBuf,
    manifest_capabilities: Arc<StdRwLock<HashMap<String, Vec<AuthorityBound>>>>,
    principal_dids: Arc<StdRwLock<HashMap<String, RunningIdentity>>>,
    model_token_ceilings: Arc<StdRwLock<HashMap<String, AgentModelCeiling>>>,
    model_budget: Arc<ModelBudget>,
    model_offer_bounds: Arc<StdRwLock<HashMap<String, crate::resource_bridge::ModelOfferBound>>>,
    activation_stops: Arc<StdRwLock<HashMap<String, Arc<ActivationStop>>>>,
    launch_contents: Arc<StdRwLock<HashMap<String, Arc<LaunchContent>>>>,
    host_state: Option<Arc<elastos_compute::providers::HostState>>,
    plan_book: Arc<StdMutex<PlanBook>>,
    shared_files: Arc<crate::shared_files::SharedFiles>,
}

/// What Home knows of a running app's people.
#[derive(Clone, Default)]
struct RunningIdentity {
    /// The public identity of whoever it runs for: a person's from their
    /// session, an agent's from its admission.
    principal_did: Option<String>,
    /// The key that signed it. An app of Home's own release has none of its
    /// own, and neither has an unsigned one in dev mode.
    publisher_did: Option<String>,
}

struct LaunchIdentity {
    principal_id: Option<String>,
    running: RunningIdentity,
    /// The sign-in that opened it. See [`Openers`].
    sign_in: Option<(String, String)>,
}

impl From<BridgePrincipal> for LaunchIdentity {
    fn from(principal: BridgePrincipal) -> Self {
        Self {
            running: RunningIdentity {
                principal_did: principal.public_did(),
                publisher_did: None,
            },
            sign_in: principal.sign_in(),
            principal_id: Some(principal.into_bridge_principal_string()),
        }
    }
}

/// A bounded program that a content page starts. It cannot ask who the person
/// is, and its rights end with it.
impl From<Option<String>> for LaunchIdentity {
    fn from(principal_id: Option<String>) -> Self {
        Self {
            principal_id,
            running: RunningIdentity::default(),
            sign_in: None,
        }
    }
}

/// Which live copy of an app an opening may go on with.
#[derive(Clone, Copy)]
enum Reuse<'a> {
    /// The one copy of an app with one window.
    OneWindow,
    /// This run too, which the person's window shows.
    Run(&'a str),
    /// The copy that runs, whatever windows the app declares.
    AnyWindows,
}

impl Runtime {
    pub(crate) fn detach_guest(&self, owner: &elastos_runtime::session::SessionId) -> bool {
        // Release the activation table before the manager takes its slot lock.
        let guests: Vec<_> = self
            .activation_stops
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter_map(|s| s.flag.guest.clone())
            .filter(|g| &g.owner == owner)
            .collect();
        // Try every wipe even if an earlier one failed.
        let mut all_closed = true;
        for guest in &guests {
            if guest.close().is_err() {
                all_closed = false;
            }
        }
        all_closed
    }

    /// Home's shared grant and frame projection, also used by the Supervisor.
    pub fn host_state(&self) -> Arc<elastos_compute::providers::HostState> {
        self.host_state.clone()
    }

    pub fn component_guests(&self) -> Option<Arc<ComponentProvider>> {
        self.component_provider.clone()
    }

    /// From now on apps with the larger screen reach Home through this Runtime.
    pub(crate) fn serve_screens(self: &Arc<Self>, data_dir: &std::path::Path) {
        if let Some(component) = &self.component_provider {
            let home = crate::app_screens::RuntimeScreens::new(
                Arc::downgrade(self),
                data_dir.to_path_buf(),
            );
            component.set_screen_home(home);
        }
    }

    pub(crate) fn browse_frame_files(
        &self,
        principal: &str,
        directory: &str,
        start: u16,
    ) -> std::result::Result<serde_json::Value, &'static str> {
        let authority = self.instance_authority.read().expect("instance authority");
        let authority = authority.as_ref().ok_or("the file store is unavailable")?;
        let auth_dir = crate::api::gateway::home_launch_auth_data_dir(&authority.data_dir);
        if crate::shared_files::home_is_locked(&auth_dir) {
            return Err("unlock Home to choose a file");
        }
        crate::library::file_picker_entries(&auth_dir, principal, directory, start)
            .map_err(|_| "Home could not open this folder")
    }

    pub(crate) fn grant_frame_file(
        &self,
        app: &str,
        sharer: &crate::shared_files::Sharer,
        relative: &str,
    ) -> std::result::Result<FrameFileGrant, &'static str> {
        if !sharer.shares() {
            return Err("sign in again to share a file");
        }
        let (principal, auth_dir) = (sharer.person.as_str(), &sharer.auth_dir);
        let (uri, path) = crate::library::file_picker_target(auth_dir, principal, relative)
            .map_err(|_| "the selected file is not available")?;
        if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            return Err("the selected file is not available");
        }
        if !self.app_may_be_given(app, sharer, &uri, "read") {
            return Err("the app cannot read this file");
        }
        self.grant_one_file(app, uri)
    }

    /// Whether the app's signed manifest lets it be handed this file for this.
    fn app_may_be_given(
        &self,
        app: &str,
        sharer: &crate::shared_files::Sharer,
        uri: &str,
        action: &str,
    ) -> bool {
        let ceilings = self.bridge_manifest_capabilities.read();
        let ceilings = ceilings.expect("bridge capabilities");
        ceilings.get(app).is_some_and(|caps| {
            let (person, dir) = (
                Some(sharer.person.as_str()),
                Some(sharer.auth_dir.as_path()),
            );
            crate::resource_bridge::manifest_allows_resource(caps, uri, action, person, dir)
        })
    }

    /// The right to read one file. The caller knows that the person gave it.
    fn grant_one_file(
        &self,
        app: &str,
        uri: String,
    ) -> std::result::Result<FrameFileGrant, &'static str> {
        use elastos_runtime::capability::{Action, ResourceId, TokenConstraints};

        let authority = self.instance_authority.read().expect("instance authority");
        let authority = authority.as_ref().ok_or("the file store is unavailable")?;
        let resource = ResourceId::new(uri);
        let person = self.bridge_principal_did(app);
        let (request, token) = authority.pending_store.record_approved_session_grant(
            elastos_runtime::session::SessionId(app.to_owned()),
            resource.clone(),
            Action::Read,
            "Selected in the Home file picker".into(),
            || {
                let manager = &authority.capability_manager;
                let (action, limits) = (Action::Read, TokenConstraints::default());
                manager
                    .issue_for_principal_did(app, person, resource, action, limits, None)
                    .map_err(|_| "nobody could sign the permission")
            },
        )?;
        Ok(FrameFileGrant {
            authority: authority.clone(),
            request,
            token,
        })
    }

    /// The larger screen of this run, when it is a run of this app for this
    /// person and has not ended.
    pub(crate) async fn app_screen(
        &self,
        run: &str,
        app: &str,
        person: &str,
    ) -> Option<Arc<AppScreen>> {
        let running = self.running_capsules.read().await;
        let info = running.get(run)?;
        if info.name != app
            || info.principal.as_deref() != Some(person)
            || info.ended_at.is_some()
            || self.activation_is_stopping(run)
        {
            return None;
        }
        let id = elastos_common::CapsuleId::new(run);
        self.host_state().screen(Some(person), &id)
    }

    /// Gives one file to a run of an app with the larger screen: a right of its
    /// own, which ends with the sign-in and with the run, and one that the app
    /// opened `by_library` with its right to Library. The answer is the app's
    /// name for it.
    async fn hand_over(
        &self,
        run: &str,
        sharer: crate::shared_files::Sharer,
        uri: String,
        by_library: bool,
    ) -> std::result::Result<String, &'static str> {
        let grant = Arc::new(self.grant_one_file(run, uri)?);
        let guests = self.component_guests().ok_or("the app has stopped")?;
        self.shared_files().note(run, sharer, grant.clone());
        let named = grant.encode().ok().and_then(|(token, resource)| {
            let id = elastos_common::CapsuleId::new(run);
            guests.hand_over_file(&id, &token, &resource, by_library)
        });
        let Some(name) = named else {
            self.shared_files()
                .undo(&grant, "the app has stopped")
                .await;
            return Err("the app has stopped");
        };
        // An app holds a bounded number of files, and the oldest made room.
        self.shared_files()
            .end_let_go(&self.host_state(), Some(guests.as_ref()))
            .await;
        Ok(name)
    }

    /// A file that the person chose in Home's own list for this file button, or
    /// dropped there: the app's name for it, and Home's.
    pub(crate) async fn hand_over_chosen_file(
        &self,
        screen: &AppScreen,
        sign_in: &str,
        (window, element): (u32, &str),
        relative: &str,
    ) -> Answered<(FileRef, String)> {
        let who = screen.who();
        let gone = || Refused::not_found("the selected file is not available");
        let person = who.person.as_deref().ok_or_else(gone)?;
        let sharer = self.picker_sharer(person, sign_in);
        let sharer = sharer.filter(|sharer| sharer.shares());
        let sharer = sharer.ok_or_else(|| Refused::denied("sign in again to share a file"))?;
        let (uri, path) = crate::library::file_picker_target(&sharer.auth_dir, person, relative)
            .map_err(|_| gone())?;
        if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            return Err(gone());
        }
        let size = crate::library::file_picker_size(&sharer.auth_dir, person, &uri, &path)
            .map_err(|_| gone())?;
        crate::app_screens::can_be_read_in_parts(size)?;
        let name = uri.rsplit('/').next().unwrap_or_default().to_owned();
        let mut file = FileRef {
            grant: String::new(),
            media_type: crate::library::media_type_for_name(&name).into(),
            name,
            size,
            may_change: false,
        };
        file.may_change = screen.may_give(window, element, &file)?;
        let may = |action| self.app_may_be_given(&who.run, &sharer, &uri, action);
        if !may("read") || (file.may_change && !may("write")) {
            return Err(Refused::denied(
                "this app does not ask for files like this one",
            ));
        }
        let handed = self.hand_over(&who.run, sharer, uri.clone(), false).await;
        file.grant = handed.map_err(Refused::unavailable)?;
        Ok((file, uri))
    }

    /// The same for a file that an app opened through the service `library` to
    /// change it. Home's own process looked it up for the person who allowed
    /// that. A right that the app's manifest does not cover would open nothing.
    pub(crate) async fn hand_over_library_file(
        &self,
        who: &Who,
        sign_in: &str,
        uri: &str,
    ) -> Answered<String> {
        let person = who.person.as_deref();
        let sharer = person.and_then(|person| self.picker_sharer(person, sign_in));
        let sharer = sharer.filter(|sharer| sharer.shares());
        let sharer = sharer.ok_or_else(|| Refused::denied("sign in again to share a file"))?;
        let may = |action| self.app_may_be_given(&who.run, &sharer, uri, action);
        if !may("read") || !may("write") {
            return Err(Refused::denied(
                "this app does not ask for files like this one",
            ));
        }
        let handed = self.hand_over(&who.run, sharer, uri.to_owned(), true).await;
        handed.map_err(Refused::unavailable)
    }

    /// Whether this run of an app was given that file to change it, not only to
    /// read it.
    pub(crate) async fn changes_file(&self, run: &str, uri: &str) -> bool {
        let running = self.running_capsules.read().await;
        let Some(person) = running.get(run).map(|info| info.principal.clone()) else {
            return false;
        };
        drop(running);
        let id = elastos_common::CapsuleId::new(run);
        let screen = self.host_state().screen(person.as_deref(), &id);
        screen.is_some_and(|screen| screen.changes(uri))
    }

    /// Home's name for a folder of this person's Library, and whether it is
    /// there on the disk. The first folders are made when a file goes in.
    fn library_place(&self, person: &str, relative: &str) -> Option<(String, bool)> {
        let authority = self.instance_authority.read().expect("instance authority");
        let auth_dir =
            crate::api::gateway::home_launch_auth_data_dir(&authority.as_ref()?.data_dir);
        let (uri, path) = crate::library::file_picker_target(&auth_dir, person, relative).ok()?;
        let first = relative.is_empty() || crate::app_screens::FIRST_FOLDERS.contains(&relative);
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => Some((uri, true)),
            Err(error) if first && error.kind() == std::io::ErrorKind::NotFound => {
                Some((uri, false))
            }
            _ => None,
        }
    }

    /// Home's name for a folder of this person, which Home's own list named.
    pub(crate) fn library_folder(&self, person: &str, relative: &str) -> Answered<String> {
        let place = self.library_place(person, relative);
        // "Not found" is the word for a save that has its place already.
        let gone = || Refused::invalid("this folder is not there");
        place.map(|(uri, _)| uri).ok_or_else(gone)
    }

    /// One folder of this person's Library, for Home's own list. The folders
    /// that every Library has stand there also before anything is in them.
    pub(crate) fn browse_library(
        &self,
        person: &str,
        relative: &str,
        start: u16,
    ) -> std::result::Result<serde_json::Value, &'static str> {
        let waits = |name: &str| matches!(self.library_place(person, name), Some((_, false)));
        let mut found = match waits(relative) {
            true => serde_json::json!({ "entries": [], "next": null }),
            false => self.browse_frame_files(person, relative, start)?,
        };
        let last = found["next"].is_null();
        if let Some(entries) = found["entries"].as_array_mut() {
            if relative.is_empty() && last {
                let first = crate::app_screens::FIRST_FOLDERS;
                entries.extend(first.into_iter().filter(|name| waits(name)).map(
                    |name| serde_json::json!({ "name": name, "uri": name, "directory": true }),
                ));
                let place = |entry: &serde_json::Value| {
                    let name = entry["name"].as_str().unwrap_or_default().to_owned();
                    (entry["directory"] != true, name)
                };
                entries.sort_by_key(place);
            }
        }
        Ok(found)
    }

    /// The app never heard of these files.
    pub(crate) async fn take_back_files(&self, who: &Who, files: &[(FileRef, String)]) {
        let id = elastos_common::CapsuleId::new(who.run.as_str());
        let (host, guests) = (self.host_state(), self.component_guests());
        for (file, _) in files {
            host.revoke_grant(&id, &file.grant);
        }
        self.shared_files()
            .end_let_go(&host, guests.as_deref())
            .await;
    }

    /// The sign-in that answers a picker in Home's window.
    pub(crate) fn picker_sharer(
        &self,
        person: &str,
        session: &str,
    ) -> Option<crate::shared_files::Sharer> {
        let authority = self.instance_authority.read().expect("instance authority");
        let data_dir = &authority.as_ref()?.data_dir;
        Some(crate::shared_files::Sharer {
            auth_dir: crate::api::gateway::home_launch_auth_data_dir(data_dir),
            person: person.to_owned(),
            session: session.to_owned(),
        })
    }

    pub(crate) fn shared_files(&self) -> &crate::shared_files::SharedFiles {
        &self.shared_files
    }

    /// Create a new runtime with a single compute provider (backward compatible)
    pub fn new(storage: Arc<dyn StorageProvider>, compute: Arc<dyn ComputeProvider>) -> Self {
        Self {
            _storage: storage,
            compute_providers: vec![compute],
            signature_verifier: RwLock::new(SignatureVerifier::new()),
            trust_reload: StdRwLock::new(None),
            running_bundle_providers: Default::default(),
            unsigned_capsules: RwLock::new(UnsignedCapsules::Refused(None)),
            provider_registry: RwLock::new(None),
            running_capsules: Arc::new(RwLock::new(HashMap::new())),
            unlisted: Default::default(),
            openings: StdMutex::default(),
            preparing: StdMutex::default(),
            agent_launches: Arc::new(tokio::sync::Mutex::new(AgentLaunchState::default())),
            stop_marks: Arc::new(StdMutex::new(AgentStopMarks::default())),
            enclaves: Default::default(),
            plan_book: new_plan_book(),
            live_runs: Arc::new(StdMutex::new(AgentLiveRuns::default())),
            launch_turns: Arc::new(StdMutex::new(HashMap::new())),
            resident_turns: Arc::new(StdMutex::new(HashMap::new())),
            start_epoch: Arc::new(tokio::sync::Mutex::new(StartEpoch::default())),
            admitted_loads: StdMutex::new(HashMap::new()),
            component_provider: None,
            host_state: Arc::new(elastos_compute::providers::HostState::new()),
            bridge_manifest_capabilities: Arc::new(StdRwLock::new(HashMap::new())),
            bundle_apps: Default::default(),
            bridge_principal_dids: Arc::new(StdRwLock::new(HashMap::new())),
            bridge_model_token_ceilings: Arc::new(StdRwLock::new(HashMap::new())),
            model_budget: Arc::new(ModelBudget::new()),
            model_offer_bounds: Arc::new(StdRwLock::new(HashMap::new())),
            instance_authority: StdRwLock::new(None),
            shared_files: Arc::default(),
            runs_left: Arc::default(),
            activation_stops: Arc::default(),
            unwiped_guests: Arc::default(),
            launch_contents: Arc::default(),
            page_launches: Default::default(),
            machines: Default::default(),
            access_gate: InstalledGate::default(),
            installer: Default::default(),
            #[cfg(test)]
            stop_wait_token: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            plant_key: std::sync::OnceLock::new(),
        }
    }

    pub fn with_providers_and_component(
        storage: Arc<dyn StorageProvider>,
        compute_providers: Vec<Arc<dyn ComputeProvider>>,
        component_provider: Option<Arc<ComponentProvider>>,
    ) -> Self {
        Self {
            _storage: storage,
            compute_providers,
            signature_verifier: RwLock::new(SignatureVerifier::new()),
            trust_reload: StdRwLock::new(None),
            running_bundle_providers: Default::default(),
            unsigned_capsules: RwLock::new(UnsignedCapsules::Refused(None)),
            provider_registry: RwLock::new(None),
            running_capsules: Arc::new(RwLock::new(HashMap::new())),
            unlisted: Default::default(),
            openings: StdMutex::default(),
            preparing: StdMutex::default(),
            agent_launches: Arc::new(tokio::sync::Mutex::new(AgentLaunchState::default())),
            stop_marks: Arc::new(StdMutex::new(AgentStopMarks::default())),
            enclaves: Default::default(),
            plan_book: new_plan_book(),
            live_runs: Arc::new(StdMutex::new(AgentLiveRuns::default())),
            launch_turns: Arc::new(StdMutex::new(HashMap::new())),
            resident_turns: Arc::new(StdMutex::new(HashMap::new())),
            start_epoch: Arc::new(tokio::sync::Mutex::new(StartEpoch::default())),
            admitted_loads: StdMutex::new(HashMap::new()),
            host_state: component_provider
                .as_ref()
                .map(|component| component.host_state())
                .unwrap_or_default(),
            component_provider,
            bridge_manifest_capabilities: Arc::new(StdRwLock::new(HashMap::new())),
            bundle_apps: Default::default(),
            bridge_principal_dids: Arc::new(StdRwLock::new(HashMap::new())),
            bridge_model_token_ceilings: Arc::new(StdRwLock::new(HashMap::new())),
            model_budget: Arc::new(ModelBudget::new()),
            model_offer_bounds: Arc::new(StdRwLock::new(HashMap::new())),
            instance_authority: StdRwLock::new(None),
            shared_files: Arc::default(),
            runs_left: Arc::default(),
            activation_stops: Arc::default(),
            unwiped_guests: Arc::default(),
            launch_contents: Arc::default(),
            page_launches: Default::default(),
            machines: Default::default(),
            access_gate: InstalledGate::default(),
            installer: Default::default(),
            #[cfg(test)]
            stop_wait_token: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            plant_key: std::sync::OnceLock::new(),
        }
    }

    /// Replace the rights check. The next paid-capsule check uses `gate`.
    pub async fn set_access_gate(&self, gate: Arc<dyn AccessGate>) {
        self.access_gate.set(gate).await;
    }

    /// Lets this person install a paid app whose item they hold. An install
    /// opens the app once, and `gate` answers for it as it does for a start.
    pub(crate) async fn installs_for(&self, person: &str, gate: Arc<dyn AccessGate>) {
        self.set_access_gate(gate).await;
        self.installer.get_or_init(|| person.to_string());
    }

    /// The one rights check of every launch route. It runs before a component
    /// is loaded, so before any of the app's code is compiled and before a
    /// process is started for it.
    pub(crate) async fn enforce_capsule_access_gate(
        &self,
        manifest: &CapsuleManifest,
        principal: Option<&BridgePrincipal>,
    ) -> std::result::Result<Option<PaidLaunch>, AccessDenial> {
        let person = principal.map(BridgePrincipal::principal_str);
        self.check_pass(manifest, person).await
    }

    async fn check_pass(
        &self,
        manifest: &CapsuleManifest,
        person: Option<&str>,
    ) -> std::result::Result<Option<PaidLaunch>, AccessDenial> {
        let Some(policy) = manifest.access.as_ref() else {
            return Ok(None);
        };
        let person = person
            .filter(|id| is_human_principal_id(id))
            .ok_or(AccessDenial::PrincipalRequired)?;
        let query = AccessQuery {
            principal_id: person.to_string(),
            policy: policy.clone(),
            session: None,
        };
        PaidLaunch::open(self.access_gate.clone(), query)
            .await
            .map(Some)
    }

    // A paid app's launch stays here until ActivationContextHeld::release.
    async fn bind_paid_launch(&self, handle: &CapsuleHandle, paid: Option<PaidLaunch>) {
        if let Some(paid) = paid {
            if let Some(component) = &self.component_provider {
                let holder = paid.holder().to_string();
                component.set_launch_holder(&handle.id, holder).await;
            }
            let launch = LaunchContent::paid(paid.for_session(handle.id.as_str()));
            self.launch_contents
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(handle.id.0.clone(), Arc::new(launch));
        }
    }

    /// Gives a viewer the game or the file it was opened with, a person's saved
    /// games when it plays games, and its first message. All of it goes with
    /// the activation, as a paid launch does.
    async fn bind_viewer(
        &self,
        handle: &CapsuleHandle,
        principal: Option<&BridgePrincipal>,
        opened: Option<crate::game_launch::Opened>,
    ) -> std::result::Result<(), LaunchError> {
        use crate::game_launch::{is_game_viewer, Opened, Opening};
        let failed = |why: String| ElastosError::Compute(why);
        let games = is_game_viewer(&handle.manifest);
        if opened.is_none() && !games {
            return Ok(());
        }
        let data_dir = {
            let authority = self.instance_authority.read();
            let authority = authority.unwrap_or_else(|err| err.into_inner());
            authority.as_ref().map(|it| it.data_dir.clone())
        };
        let registry = self.provider_registry.read().await.clone();
        let registry = registry
            .map(|it| {
                it.upgrade()
                    .ok_or_else(|| failed("this Home is ending".into()))
            })
            .transpose()?;
        let (Some(data_dir), Some(registry), Some(person)) = (data_dir, registry, principal) else {
            return Err(failed("a viewer is opened by a person of this Home".into()).into());
        };
        let home_dir = shared_home_bundle_and_trust_dir(&data_dir);
        let visitor = person.visitor(&home_dir);
        let opening = Opening {
            home_dir: &home_dir,
            registry,
            person: person.principal_str(),
            visitor: visitor.map_err(|err| failed(err.to_string()))?,
            viewer: &handle.manifest,
        };
        let prepared = match opened {
            Some(Opened::Library(uri)) if !games => opening.with_file(&uri).await,
            opened => {
                let prepared = opening.with_games(opened).await;
                prepared.map_err(|err| failed(err.to_string()))?
            }
        };
        let component = self.component_provider.as_ref();
        let component = component.ok_or_else(|| failed("missing component provider".into()))?;
        component
            .deliver_launch_selector(&handle.id, person.principal_str(), prepared.start)
            .await?;
        self.launch_contents
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(
                handle.id.0.clone(),
                Arc::new(LaunchContent::viewer(prepared.launch)),
            );
        Ok(())
    }

    /// Runs one bridge future on `handle`, on this thread. A `spawn_blocking`
    /// worker whose runtime handle is entered stays on that thread too.
    pub(crate) fn block_on_component_bridge<T>(
        handle: &tokio::runtime::Handle,
        leg: ComponentBridgeLeg,
        fut: impl std::future::Future<Output = T> + Send,
    ) -> T
    where
        T: Send,
    {
        let ComponentBridgeLeg::Caller = leg;
        handle.block_on(fut)
    }

    /// The model account a capsule's bridge calls spend. The key is the agent
    /// admission stored for that capsule, so every session of the agent shares
    /// one ceiling. A missing entry is not an admitted agent.
    fn model_dispatch_budget(
        capsule_id: &str,
        ceilings: &StdRwLock<HashMap<String, AgentModelCeiling>>,
        account: &Arc<ModelBudget>,
        offers: &Arc<StdRwLock<HashMap<String, crate::resource_bridge::ModelOfferBound>>>,
    ) -> (
        Option<u64>,
        Option<crate::resource_bridge::ModelDispatchBudget>,
    ) {
        // A test plants the launch release here, after the capability read and
        // before this ceiling read. The copied capabilities stay; the account does not.
        #[cfg(test)]
        if tests::consume_launch_release_plant(capsule_id) {
            ceilings
                .write()
                .unwrap_or_else(|err| err.into_inner())
                .remove(capsule_id);
        }
        let held = ceilings
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(capsule_id)
            .cloned();
        let ceiling = held.as_ref().map(|held| held.ceiling);
        let budget = held.map(|held| crate::resource_bridge::ModelDispatchBudget {
            agent: held.key,
            account: account.clone(),
            offers: offers.clone(),
        });
        (ceiling, budget)
    }

    /// Whose identity a running app has, by its id.
    pub(crate) fn bridge_principal_did(&self, session_id: &str) -> Option<String> {
        self.bridge_principal_dids
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .get(session_id)
            .and_then(|who| who.principal_did.clone())
    }

    /// The ceiling and the launch content for one bridge call, looked up by
    /// that caller's own capsule id. Both hostcalls use this. The locks end
    /// here, before the call. `None` when this Home is ending.
    fn component_bridge_context(
        tables: &ComponentBridgeTables,
        capsule_id: &str,
        principal_id: Option<&str>,
    ) -> Option<crate::resource_bridge::BridgeContext> {
        let provider_registry = tables.registry.upgrade()?;
        let manifest_capabilities = tables
            .manifest_capabilities
            .read()
            .ok()
            .and_then(|guard| guard.get(capsule_id).cloned())
            .unwrap_or_default();
        let manifest_capabilities = tables.own_limits(capsule_id, manifest_capabilities);
        let principal_did = tables
            .principal_dids
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(capsule_id)
            .and_then(|who| who.principal_did.clone());
        // The content this caller was launched with, if it is the program of
        // a content launch: looked up by its own id, as its ceiling is, and
        // nobody else's. A poisoned lock still holds the table. The read
        // guard ends with this statement: it is not held across the call.
        let launch = tables
            .launch_contents
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(capsule_id)
            .cloned();
        let (model_token_ceiling, model_budget) = Self::model_dispatch_budget(
            capsule_id,
            &tables.model_token_ceilings,
            &tables.model_budget,
            &tables.model_offer_bounds,
        );
        let stop = tables
            .activation_stops
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(capsule_id)
            .map(|stop| stop.flag.clone());
        Some(crate::resource_bridge::BridgeContext {
            provider_registry,
            capability_manager: tables.capability_manager.clone(),
            pending_store: tables.pending_store.clone(),
            capsule_id: capsule_id.to_string(),
            // The provider minted this id for the one activation, so the
            // Runtime session is the activation, taken from the hostcall
            // and never from the Bus identity field the guest reads.
            session_id: capsule_id.to_string(),
            principal_id: principal_id.map(ToOwned::to_owned),
            principal_did,
            manifest_capabilities,
            data_dir: Some(tables.data_dir.clone()),
            launch,
            model_token_ceiling,
            model_budget,
            stop,
            host_state: tables.host_state.clone(),
            plan_book: Some(Arc::clone(&tables.plan_book)),
        })
    }

    /// Set the provider registry and capability manager for provider dispatch
    /// and real token minting.
    ///
    /// Also configures the component hostcall so component capsules can
    /// communicate with providers through Runtime-controlled authority.
    /// The plane's grants live in its memory store. An end does not write
    /// Home's pending revocation list. The plane's listener is Unix-only, so
    /// this setter is too.
    #[cfg(unix)]
    pub(crate) fn keep_revocations_in_memory(&self) {
        if let Some(authority) = self
            .instance_authority
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .as_mut()
        {
            authority.persist_revocations = false;
        }
    }

    /// The model answer from the registry this Runtime stored. `None` when
    /// this Runtime has no registry.
    #[cfg(all(test, unix))]
    pub(crate) async fn served_model_answer(
        &self,
        body: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        let registry = self.provider_registry.read().await.clone()?.upgrade()?;
        registry.send_raw("model", body).await.ok()
    }

    /// The caller keeps `registry` for as long as its apps may use it.
    pub async fn set_provider_registry(
        &self,
        registry: Arc<ProviderRegistry>,
        capability_manager: Arc<elastos_runtime::capability::CapabilityManager>,
        pending_store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
        data_dir: std::path::PathBuf,
    ) {
        let gate = crate::provider_access_gate(registry.clone(), data_dir.clone()).await;
        self.set_access_gate(gate).await;
        let registry = Arc::downgrade(&registry);
        wire_home_runtime(&data_dir, &self.plan_book);
        #[cfg(test)]
        self.set_plant_dir_for_test(&data_dir);
        let budget = self.model_budget.clone();
        let budget_home = data_dir.clone();
        if let Err(err) = tokio::task::spawn_blocking(move || budget.bind_home(budget_home)).await {
            tracing::error!(%err, "model budget Home binding worker failed");
            self.model_budget.mark_bind_failed();
        }
        // A detached activation's end settles through this pair, so it is held
        // from here rather than read again at the end.
        *self
            .instance_authority
            .write()
            .unwrap_or_else(|err| err.into_inner()) = Some(InstanceAuthority {
            pending_store: pending_store.clone(),
            capability_manager: capability_manager.clone(),
            data_dir: data_dir.clone(),
            persist_revocations: true,
        });
        if let Some(ref component) = self.component_provider {
            let tables = ComponentBridgeTables {
                registry: registry.clone(),
                capability_manager: capability_manager.clone(),
                pending_store: pending_store.clone(),
                data_dir: data_dir.clone(),
                bundle_apps: self.bundle_apps.clone(),
                manifest_capabilities: self.bridge_manifest_capabilities.clone(),
                principal_dids: self.bridge_principal_dids.clone(),
                model_token_ceilings: self.bridge_model_token_ceilings.clone(),
                model_budget: self.model_budget.clone(),
                model_offer_bounds: self.model_offer_bounds.clone(),
                activation_stops: self.activation_stops.clone(),
                launch_contents: self.launch_contents.clone(),
                host_state: Some(self.host_state()),
                plan_book: Arc::clone(&self.plan_book),
                shared_files: Arc::clone(&self.shared_files),
            };
            // The provider owns the hostcall. A weak reference lets it release the closure.
            let launch_provider = Arc::downgrade(component);
            let host_handle = tokio::runtime::Handle::current();
            let bridge_call: BridgeHostcallAsync =
                Arc::new(move |line, capsule_id, principal_id| {
                    let ctx = Self::component_bridge_context(&tables, capsule_id, principal_id);
                    let launch_provider = launch_provider.clone();
                    // Every call of an app passes here, so its addresses are
                    // led to its own folder before anything else reads them.
                    let signed = tables.app(capsule_id);
                    let line = match &signed {
                        Some(app) => app
                            .own_request(line)
                            .map(std::borrow::Cow::Owned)
                            .map_err(|message| crate::app_data::refusal(line, message)),
                        None => Ok(std::borrow::Cow::Borrowed(line)),
                    };
                    let shared_files = Arc::clone(&tables.shared_files);
                    let host_state = tables.host_state.clone();
                    let app = capsule_id.to_owned();
                    Box::pin(async move {
                        let line = match line {
                            Ok(line) => line,
                            Err(refusal) => return Ok(refusal),
                        };
                        let ctx = ctx.ok_or("this Home is ending")?;
                        let component = launch_provider.upgrade();
                        shared_files
                            .end_signed_out(&app, host_state.as_deref(), component.as_deref())
                            .await;
                        let component = component.as_deref();
                        let answer = crate::old_app_files::answer(&line, ctx, component, signed);
                        let response = answer.await.map_err(|err| err.to_string())?;
                        serde_json::to_string(&response).map_err(|err| err.to_string())
                    })
                });
            let (host, files) = (self.host_state(), Arc::clone(&self.shared_files));
            let guests = Arc::downgrade(component);
            component.set_end_let_go(Arc::new(move || {
                let (host, files, guests) = (host.clone(), files.clone(), guests.upgrade());
                Box::pin(async move { files.end_let_go(&host, guests.as_deref()).await })
            }));
            let bridge_for_v1 = bridge_call.clone();
            component.set_bus_hostcall_async(bridge_call);
            // v1 stays on the caller thread. The leg is Caller, so this does
            // not start a thread. v2 awaits `bridge_call` and never comes here.
            component.set_bus_hostcall(Arc::new(move |line, capsule_id, principal_id| {
                #[cfg(test)]
                if take_planted_host_panic() {
                    panic!("planted host panic");
                }
                Self::block_on_component_bridge(
                    &host_handle,
                    component_bridge_leg(),
                    bridge_for_v1(line, capsule_id, principal_id),
                )
            }));
            tracing::info!("Component resource bridge configured");
        }

        let mut guard = self.provider_registry.write().await;
        *guard = Some(registry);
    }

    /// Override the default local capsule carrier host-call handler.
    ///
    /// Used by attached-runtime execution to route guest calls
    /// through the already-running local runtime API.
    pub fn set_bridge_hostcall(&self, hostcall: BridgeHostcall) {
        if let Some(ref component) = self.component_provider {
            component.set_bus_hostcall(hostcall);
        }
    }

    /// The admitted ceiling held for a running capsule. An attached bridge
    /// uses this value so a folder selector cannot supply a different manifest.
    pub fn bridge_bounds_for_capsule(&self, id: &str) -> Option<Vec<AuthorityBound>> {
        self.bridge_manifest_capabilities
            .read()
            .ok()
            .and_then(|bounds| bounds.get(id).cloned())
    }

    /// Find a compute provider that supports the given capsule type
    fn get_provider(&self, capsule_type: &CapsuleType) -> Option<Arc<dyn ComputeProvider>> {
        self.compute_providers
            .iter()
            .find(|p| p.supports(capsule_type))
            .cloned()
    }

    fn get_provider_for_manifest(
        &self,
        manifest: &CapsuleManifest,
    ) -> Option<Arc<dyn ComputeProvider>> {
        if manifest.is_component_capsule() {
            return self
                .component_provider
                .as_ref()
                .map(|provider| provider.clone() as Arc<dyn ComputeProvider>);
        }
        if matches!(
            manifest.execution_type(),
            CapsuleType::Wasm
                | CapsuleType::WebProjection
                | CapsuleType::NativeProvider
                | elastos_common::CapsuleType::NativeHost
        ) {
            return None;
        }
        self.get_provider(&manifest.capsule_type)
    }

    /// Configure capsule admission for the Home at `data_dir`.
    ///
    /// An installed signed release always enforces signatures: its publisher
    /// DID and `trusted_keys` verify signed capsules, and an unsigned capsule
    /// is admitted only when setup installed it from that release by CID. Other
    /// Homes admit unsigned capsules only with `dev_mode = true`, which source
    /// and CI Homes set explicitly. `[[trusted_publishers]]` in that Home's
    /// `config.toml` is the other trust input: a bundle whose signature
    /// verifies under one of those fingerprints is accepted. Anything else
    /// keeps today's refusal.
    pub async fn configure_capsule_admission(
        &self,
        data_dir: &Path,
        trusted_keys: &[String],
        dev_mode: bool,
    ) -> Result<()> {
        self.configure_capsule_admission_at(data_dir, None, trusted_keys, dev_mode)
            .await
    }

    pub async fn configure_home_capsule_admission(
        &self,
        data_dir: &Path,
        trusted_keys: &[String],
        dev_mode: bool,
    ) -> Result<()> {
        #[cfg(unix)]
        let parent = crate::installed_release::verified_managed_home_capsule_parent(data_dir)
            .map_err(|e| ElastosError::InvalidManifest(e.to_string()))?;
        #[cfg(not(unix))]
        let parent: Option<PathBuf> = None;
        self.configure_capsule_admission_at(data_dir, parent.as_deref(), trusted_keys, dev_mode)
            .await
    }

    async fn configure_capsule_admission_at(
        &self,
        data_dir: &Path,
        verified_parent: Option<&Path>,
        trusted_keys: &[String],
        dev_mode: bool,
    ) -> Result<()> {
        let installed = crate::setup::installed_release_source(data_dir)
            .map_err(|e| ElastosError::InvalidManifest(e.to_string()))?;
        if verified_parent.is_some() && installed.is_none() {
            return Err(ElastosError::InvalidManifest(
                "managed Home child lost its projected release".into(),
            ));
        }
        let trust_dir = shared_home_bundle_and_trust_dir(data_dir);
        let mut base_keys = Vec::new();
        let mut check_verifier = SignatureVerifier::new();
        for key in trusted_keys {
            check_verifier.add_trusted_key_hex(key)?;
            let bytes: [u8; 32] = hex::decode(key.trim())
                .map_err(|e| ElastosError::InvalidManifest(format!("Invalid hex key: {e}")))?
                .try_into()
                .map_err(|_| ElastosError::InvalidManifest("Key must be 32 bytes".into()))?;
            let parsed = ed25519_dalek::VerifyingKey::from_bytes(&bytes)
                .map_err(|e| ElastosError::InvalidManifest(format!("Invalid public key: {e}")))?;
            if !base_keys.contains(&parsed) {
                base_keys.push(parsed);
            }
        }
        for did in installed.iter().flat_map(|source| &source.publisher_dids) {
            let key = crate::crypto::decode_did_key(did)
                .map_err(|e| ElastosError::InvalidManifest(e.to_string()))?;
            check_verifier.add_trusted_key(key)?;
            if !base_keys.contains(&key) {
                base_keys.push(key);
            }
        }
        let trusted_key_count = check_verifier.trusted_key_count();
        let unsigned = match (installed, dev_mode) {
            (Some(_), _) => UnsignedCapsules::InstalledRelease(
                verified_parent.unwrap_or(data_dir).to_path_buf(),
            ),
            (None, true) => UnsignedCapsules::Allowed(data_dir.to_path_buf()),
            (None, false) => UnsignedCapsules::Refused(Some(data_dir.to_path_buf())),
        };
        match &unsigned {
            UnsignedCapsules::Allowed(_) => tracing::warn!(
                "Capsule signature verification running in dev_mode=true; unsigned local capsules are allowed"
            ),
            UnsignedCapsules::InstalledRelease(_) => tracing::info!(
                "Capsule signatures enforced for the installed release with {} trusted key(s); unsigned capsules only from the signed release{}",
                trusted_key_count,
                if dev_mode { " (config.toml dev_mode does not apply)" } else { "" }
            ),
            UnsignedCapsules::Refused(_) => tracing::info!(
                "Capsule signatures enforced with {} trusted key(s)",
                trusted_key_count
            ),
        }
        let has_approved = {
            let mut guard = self.signature_verifier.write().await;
            let approved = read_trusted_publishers_bounded(&trust_dir);
            let has_approved = !approved.is_empty();
            *guard = rebuild_verifier(&base_keys, approved);
            let mut reload = self
                .trust_reload
                .write()
                .unwrap_or_else(|err| err.into_inner());
            let generation = reload
                .as_ref()
                .map_or(1, |prev| prev.generation.saturating_add(1));
            *reload = Some(TrustReload {
                generation,
                base_keys,
                trust_dir,
            });
            has_approved
        };
        if has_approved {
            tracing::info!("{}", crate::bundle_admission::TRUST_INPUT_LINE);
        }
        *self.unsigned_capsules.write().await = unsigned;
        Ok(())
    }

    /// Read the current signature verifier, refreshing `[[trusted_publishers]]`
    /// from `trust_dir/config.toml` only when the approved rows on disk changed.
    ///
    /// Returns a read guard held for the full check or closure walk, so trust
    /// cannot change mid-walk. Revoke boundary: revoking a publisher applies to
    /// every admission that starts after the atomic `config.toml` replace; an
    /// admission in flight with an earlier reading goes on, and the start asks
    /// again before the app runs. The revoke stops what runs already
    /// ([`Self::stop_revoked_bundles`]).
    async fn trust_now(&self) -> tokio::sync::RwLockReadGuard<'_, SignatureVerifier> {
        let reload = self
            .trust_reload
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        let Some(reload) = reload else {
            return self.signature_verifier.read().await;
        };
        let approved = read_trusted_publishers_bounded(&reload.trust_dir);
        let guard = self.signature_verifier.read().await;
        let same_generation = self
            .trust_reload
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .is_some_and(|current| current.generation == reload.generation);
        if same_generation && guard.approved_publishers() == approved.as_slice() {
            return guard;
        }
        drop(guard);
        let mut write = self.signature_verifier.write().await;
        let current = self
            .trust_reload
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        if let Some(current) = current {
            let approved = read_trusted_publishers_bounded(&current.trust_dir);
            if write.approved_publishers() != approved.as_slice() {
                *write = rebuild_verifier(&current.base_keys, approved);
            }
        }
        write.downgrade()
    }

    /// Keep one publisher trust view across the root and its dependencies.
    pub(crate) async fn signature_verifier(
        &self,
    ) -> tokio::sync::RwLockReadGuard<'_, SignatureVerifier> {
        self.trust_now().await
    }

    pub(crate) fn revocation_trust_dir(
        &self,
        data: Option<&Path>,
    ) -> std::result::Result<PathBuf, BundleRefusal> {
        let reload = self.trust_reload.read().unwrap_or_else(|e| e.into_inner());
        reload
            .as_ref()
            .map(|r| r.trust_dir.as_path())
            .or(data)
            .map(shared_home_bundle_and_trust_dir)
            .ok_or_else(|| BundleRefusal::Store("Home trust directory unavailable".into()))
    }

    /// Check a bundle's signature file against the keys this Home trusts:
    /// the same verifier, with the same keys, as every other admission here.
    pub async fn check_bundle_signature(
        &self,
        file: &Path,
        cid: &LabCid,
    ) -> std::result::Result<AcceptedSignature, BundleRefusal> {
        let verifier = self.trust_now().await;
        let accepted = bundle_admission::check_bundle_signature(file, cid, &verifier)?;
        let set = load_revocations(&self.revocation_trust_dir(None)?)?;
        bundle_admission::check_bundle_not_revoked(&set, cid, &accepted.signer_did)?;
        Ok(accepted)
    }

    /// Admit a folder against this Home's release or bundle trust, and return
    /// the admitted manifest bytes for the caller's dispatch.
    pub async fn admit_folder(
        &self,
        path: &Path,
        expected_cid: Option<&LabCid>,
    ) -> Result<Vec<u8>> {
        self.admit_folder_with_signer(path, expected_cid)
            .await
            .map(|admission| admission.manifest)
    }

    pub async fn admit_folder_with_signer(
        &self,
        path: &Path,
        expected_cid: Option<&LabCid>,
    ) -> Result<FolderAdmission<'_>> {
        let store = match &*self.unsigned_capsules.read().await {
            UnsignedCapsules::Allowed(data)
            | UnsignedCapsules::InstalledRelease(data)
            | UnsignedCapsules::Refused(Some(data)) => Some(data.clone()),
            UnsignedCapsules::Refused(None) => None,
        };
        #[cfg(unix)]
        if !cfg!(elastos_unsupported_os_check) {
            return self
                .admit_folder_on_unix(path, expected_cid, store.as_deref())
                .await;
        }
        let _ = (path, expected_cid, store);
        Err(ElastosError::InvalidManifest(
            "bundle_platform_unsupported: signed folder admission is unavailable on this platform"
                .into(),
        ))
    }

    #[cfg(unix)]
    async fn admit_folder_on_unix(
        &self,
        path: &Path,
        expected_cid: Option<&LabCid>,
        store: Option<&Path>,
    ) -> Result<FolderAdmission<'_>> {
        use crate::bundle_admission::{admit_capsule, AdmissionPolicy, CapsuleSource};

        let map_error = |error: BundleRefusal| ElastosError::InvalidManifest(error.to_string());
        if std::fs::symlink_metadata(path.join("capsule.json"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(map_error(BundleRefusal::Walk {
                code: "bundle_walk_no_manifest",
                detail: "folder has no capsule.json".into(),
            }));
        }
        let store = store.ok_or_else(|| map_error(BundleRefusal::Unsigned))?;
        // A two-process managed Home keeps detached signatures and pins in the
        // parent directory. The child Runtime's own directory is not that store.
        let bundle_store = shared_home_bundle_and_trust_dir(store);
        let pins = crate::setup::installed_launch_release_pins(&bundle_store)
            .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
        let installed = pins.is_some();
        let outside = || ElastosError::InvalidManifest("bundle_not_release_row".into());
        let walk = |by_cid| {
            bundle_admission::walk_folder(
                path,
                crate::stage_cmd::folder_walk_budget(bundle_admission::BUNDLE_WALK_BUDGET, by_cid),
            )
        };
        if let Some(pins) = pins.filter(|pins| pins.member(&bundle_store, path)) {
            let name = std::fs::canonicalize(path)?
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| ElastosError::InvalidManifest("Invalid release folder name".into()))?
                .to_owned();
            let row = pins
                .resolve(&name, false)
                .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
            let record = pins
                .record(&row)
                .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
            if let Some(asked) = expected_cid {
                if record.bundle_cid != asked.to_string() {
                    return Err(map_error(BundleRefusal::CidMismatch {
                        asked: asked.to_string(),
                        computed: record.bundle_cid.clone(),
                    }));
                }
            }
            // Only an archive-named component needs the launch verifier. The
            // disk manifest selects a path, never the bytes we admit below.
            let archive_named = record.bundle_cid == record.cid;
            let archive;
            let source = if archive_named
                && bundle_admission::ordinary_manifest(
                    &elastos_common::capsule_manifest_file::read(&path.join("capsule.json"))?,
                )
                .is_ok_and(|m| m.is_component_capsule())
            {
                match walk(false) {
                    Ok(walked) => CapsuleSource::HeldWalk(path, Box::new(walked)),
                    Err(refusal) if bundle_admission::archive_walk_limit(&refusal) => {
                        let data = bundle_store.clone();
                        let folder = path.to_owned();
                        let pins = pins.clone();
                        archive = tokio::task::spawn_blocking(move || {
                            crate::release_closure::installed_archive_component_with_pins(
                                &data, &folder, pins,
                            )
                        })
                        .await
                        .map_err(|error| ElastosError::Io(std::io::Error::other(error)))?
                        .map_err(|error| {
                            ElastosError::InvalidManifest(format!("{refusal}: {error:#}"))
                        })?;
                        CapsuleSource::HeldArchive(&archive)
                    }
                    Err(refusal) => return Err(map_error(refusal)),
                }
            } else {
                CapsuleSource::ReleaseFolder(path)
            };
            let artifact_only = archive_named && matches!(source, CapsuleSource::ReleaseFolder(_));
            let admitted = admit_capsule(
                &bundle_store,
                source,
                AdmissionPolicy::Release {
                    pins: &pins,
                    row: &row,
                },
                bundle_admission::BUNDLE_WALK_BUDGET,
                &bundle_store,
            )
            .await
            .map_err(map_error)?;
            if bundle_admission::ordinary_manifest(&admitted.manifest)
                .is_ok_and(|m| m.is_component_capsule() && (artifact_only || m.name != row.name()))
            {
                return Err(outside());
            }
            return Ok(FolderAdmission {
                runtime: self,
                cid: admitted.cid,
                manifest: admitted.manifest,
                signer: Signer::InstalledRelease,
                release_publisher: admitted.publisher,
                members: admitted.members,
            });
        }
        let walked = walk(expected_cid.is_some()).map_err(map_error)?;
        if installed
            && bundle_admission::read_manifest(&walked.bundle)
                .is_some_and(|m| m.is_component_capsule())
        {
            return Err(outside());
        }
        let trust = self.trust_now().await;
        let admitted = admit_capsule(
            &bundle_store,
            CapsuleSource::HeldWalk(path, Box::new(walked)),
            AdmissionPolicy::Trusted {
                trust: &trust,
                expected_cid,
            },
            bundle_admission::BUNDLE_WALK_BUDGET,
            &bundle_store,
        )
        .await
        .map_err(map_error)?;
        let did = admitted.publisher.ok_or_else(|| {
            ElastosError::InvalidManifest("Admitted bundle has no publisher".into())
        })?;
        Ok(FolderAdmission {
            runtime: self,
            cid: admitted.cid,
            manifest: admitted.manifest,
            signer: Signer::Key { did },
            release_publisher: None,
            members: admitted.members,
        })
    }

    /// Verify the root and its pinned dependencies with the same trusted keys.
    pub(crate) async fn admit_staged_bundle(
        &self,
        signature: &Path,
        bundle: &CheckedBundle,
        report: &elastos_bundle_identity::WalkReport,
        budget: Budget,
        store: &Path,
    ) -> std::result::Result<
        (AcceptedSignature, Option<bundle_admission::AdmittedBundle>),
        BundleRefusal,
    > {
        let trust = self.trust_now().await;
        self.admit_staged_under(&trust, signature, bundle, report, budget, store)
            .await
    }

    /// Whether staging would take `bundle` once the owner approves this key.
    /// The same admission and the same check of the store answer, under a copy
    /// of the trust with that approval. Nothing is stored, nobody is approved.
    pub(crate) async fn would_stage_once_approved(
        &self,
        publisher_did: &str,
        signature: &Path,
        bundle: &CheckedBundle,
        report: &elastos_bundle_identity::WalkReport,
        budget: Budget,
        store: &Path,
    ) -> bool {
        let Ok(key) = crate::crypto::decode_did_key(publisher_did) else {
            return false;
        };
        let mut approved = self
            .signature_verifier()
            .await
            .approved_publishers()
            .to_vec();
        approved.push(elastos_runtime::bootstrap::TrustedPublisher {
            did: publisher_did.to_owned(),
            fingerprint: crate::publisher_key::fingerprint(&key),
            approved_at: 1,
        });
        let base_keys = {
            let reload = self.trust_reload.read().unwrap_or_else(|e| e.into_inner());
            reload.as_ref().map(|reload| reload.base_keys.clone())
        };
        let trust = rebuild_verifier(&base_keys.unwrap_or_default(), approved);
        self.admit_staged_under(&trust, signature, bundle, report, budget, store)
            .await
            .is_ok()
            && crate::stage_cmd::stored_whole(store, &bundle.cid(), publisher_did).is_ok()
    }

    async fn admit_staged_under(
        &self,
        trust: &SignatureVerifier,
        signature: &Path,
        bundle: &CheckedBundle,
        report: &elastos_bundle_identity::WalkReport,
        budget: Budget,
        store: &Path,
    ) -> std::result::Result<
        (AcceptedSignature, Option<bundle_admission::AdmittedBundle>),
        BundleRefusal,
    > {
        let set = load_revocations(&self.revocation_trust_dir(Some(store))?)?;
        let trust = (trust, &set);
        let signed =
            bundle_admission::signed_bundle(signature, bundle, trust).map_err(|refusal| {
                match refusal {
                    // Refused either way. Name the part when one is the difference.
                    BundleRefusal::SignatureNamesAnotherCid { .. } => {
                        bundle_admission::changed_part(bundle).unwrap_or(refusal)
                    }
                    _ => refusal,
                }
            })?;
        let admitted =
            bundle_admission::close_staged_bundle(&signed, report, trust, budget, store).await?;
        Ok((signed.accepted().clone(), admitted.provider))
    }

    /// Load and run a capsule from a local directory
    pub async fn run_local(&self, path: &Path, args: Vec<String>) -> Result<CapsuleHandle> {
        self.run_local_with_principal(path, args, None).await
    }

    /// Start a non-Component from the CLI under the signed folder policy.
    pub async fn run_signed_folder(
        &self,
        path: &Path,
        args: Vec<String>,
        expected_cid: Option<&LabCid>,
    ) -> Result<CapsuleHandle> {
        self.run_signer(
            path,
            args,
            (
                None,
                None,
                None,
                FolderLaunchPolicy::RequireSigned { expected_cid },
            ),
            None,
            LaunchMode::bounded(),
            (|_| {}, |_| {}),
        )
        .await
        .map_err(ElastosError::from)
        .map(|(handle, _)| handle)
    }

    /// Start the exact WASM folder selected by the CLI admission decision.
    pub async fn run_admitted_wasm_folder(
        &self,
        path: &Path,
        admission: &FolderAdmission<'_>,
    ) -> Result<CapsuleHandle> {
        if !std::ptr::eq(self, admission.runtime) {
            return Err(ElastosError::InvalidManifest(
                "Signed WASM folder admission belongs to a different Runtime".into(),
            ));
        }
        self.run_signer(
            path,
            Vec::new(),
            (None, None, None, FolderLaunchPolicy::ServeWasm(admission)),
            None,
            LaunchMode::bounded(),
            (|_| {}, |_| {}),
        )
        .await
        .map_err(ElastosError::from)
        .map(|(handle, _)| handle)
    }

    /// Explicit unsigned Component start for a source or CI Home. An installed
    /// signed release never enters this mode, even if config.toml enables it.
    pub async fn run_unsigned_development_component(
        &self,
        path: &Path,
        args: Vec<String>,
    ) -> Result<CapsuleHandle> {
        if !matches!(
            *self.unsigned_capsules.read().await,
            UnsignedCapsules::Allowed(_)
        ) {
            return Err(ElastosError::InvalidManifest(
                "--dev-unsigned-component requires a source Home with dev_mode = true; installed releases refuse it".into(),
            ));
        }
        let manifest_bytes = tokio::fs::read(path.join("capsule.json"))
            .await
            .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
        let manifest: CapsuleManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
        manifest.validate().map_err(ElastosError::InvalidManifest)?;
        if !manifest.is_component_capsule() {
            return Err(ElastosError::InvalidManifest(
                "--dev-unsigned-component requires a Component manifest".into(),
            ));
        }
        if manifest.signature.is_some() {
            return Err(ElastosError::InvalidManifest(
                "--dev-unsigned-component accepts only unsigned Components; stage a signed bundle"
                    .into(),
            ));
        }
        self.run_local(path, args).await
    }

    /// Load and run a capsule from a local directory with an optional runtime
    /// principal for current-user storage alias resolution.
    pub async fn run_local_with_principal(
        &self,
        path: &Path,
        args: Vec<String>,
        principal_id: Option<crate::resource_bridge::BridgePrincipal>,
    ) -> Result<CapsuleHandle> {
        self.run_local_with_signer(path, args, principal_id)
            .await
            .map(|(handle, _signer)| handle)
    }

    /// Load and run a capsule, also returning the signer admission verified.
    /// An agent's own principal reaches no launch here: only an admitted
    /// launch may hand the bridge a stored agent's id.
    pub(crate) async fn run_local_with_signer(
        &self,
        path: &Path,
        args: Vec<String>,
        principal_id: Option<crate::resource_bridge::BridgePrincipal>,
    ) -> Result<(CapsuleHandle, Signer)> {
        self.run_signer(
            path,
            args,
            (principal_id, None, None, FolderLaunchPolicy::RuntimeDefault),
            None,
            LaunchMode::bounded(),
            (|_| {}, |_| {}),
        )
        .await
        .map_err(ElastosError::from)
    }

    /// [`Self::run_local_with_signer`] with the moments around the folder
    /// gate's one walk. Tests change the folder before the walk, as another
    /// process could, to show that the manifest the gate checks and the bytes
    /// that load are the ones that one walk read; and after the walk to show
    /// that nothing reads the folder again.
    #[cfg(test)]
    pub(crate) async fn run_local_with_signer_observed(
        &self,
        path: &Path,
        args: Vec<String>,
        before_folder_walk: impl FnOnce(&Path) + Send,
        after_folder_walk: impl FnOnce(&CheckedBundle) + Send,
    ) -> Result<(CapsuleHandle, Signer)> {
        self.run_signer(
            path,
            args,
            (None, None, None, FolderLaunchPolicy::RuntimeDefault),
            None,
            LaunchMode::bounded(),
            (before_folder_walk, after_folder_walk),
        )
        .await
        .map_err(ElastosError::from)
    }

    /// Start a capsule and return after admission, while its component worker
    /// starts. A component activation stays in the registry (session, status,
    /// cause) until it ends; a non-component start is still bounded and has
    /// nothing to register. This is the launch route's entry.
    pub(crate) async fn start_local_with_signer(
        &self,
        path: &Path,
        args: Vec<String>,
        principal_id: Option<crate::resource_bridge::BridgePrincipal>,
        grant_name: Option<&str>,
        input: Option<LaunchInput>,
    ) -> std::result::Result<(CapsuleHandle, Signer), LaunchError> {
        self.run_signer(
            path,
            args,
            (
                principal_id,
                grant_name,
                input,
                FolderLaunchPolicy::RuntimeDefault,
            ),
            None,
            LaunchMode::Detached,
            (|_| {}, |_| {}),
        )
        .await
    }

    /// The same start for a launch that admitted its principal. `actor` is the
    /// admission context's stored agent id, and it is the only way an agent's
    /// id reaches a bridge principal. The manifest and the entrypoint are the
    /// exact bytes admission walked; this reads neither back from `path`.
    /// The bounded admitted start: waits for the guest's `run` to end. Kept
    /// beside [`Self::start_local_admitted`] because it is the call the launch
    /// route's F-sync falsifier restores, and the agent rows that assert a
    /// whole run use it.
    #[cfg(all(test, unix))]
    pub(crate) async fn run_local_admitted(
        &self,
        path: &Path,
        args: Vec<String>,
        admission: crate::agent_admission::AdmissionContext,
    ) -> Result<(CapsuleHandle, Signer)> {
        self.run_local_admitted_mode(path, args, admission, LaunchMode::bounded(), None)
            .await
    }

    /// The launch route's admitted start: see [`Self::start_local_with_signer`].
    /// `live_run` is the token this start admitted. It moves into the activation.
    async fn start_local_admitted(
        &self,
        path: &Path,
        args: Vec<String>,
        admission: crate::agent_admission::AdmissionContext,
        live_run: Option<AgentLiveRun>,
    ) -> Result<(CapsuleHandle, Signer)> {
        self.run_local_admitted_mode(path, args, admission, LaunchMode::Detached, live_run)
            .await
    }

    fn finish_admitted_load(&self, agent_id: &str, token: u64) {
        let mut loads = self
            .admitted_loads
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(list) = loads.get_mut(agent_id) else {
            return;
        };
        list.retain(|load| load.token != token);
        if list.is_empty() {
            loads.remove(agent_id);
        }
    }

    pub(crate) fn admitted_load_in_flight(&self) -> bool {
        self.admitted_loads
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .any(|list| !list.is_empty())
    }

    /// The plane binds the Home gate before this runtime accepts a Start.
    #[cfg(unix)]
    pub(crate) fn bind_home_epoch(&mut self, epoch: Arc<tokio::sync::Mutex<StartEpoch>>) {
        self.start_epoch = epoch;
    }

    pub(crate) fn start_epoch_handle(&self) -> Arc<tokio::sync::Mutex<StartEpoch>> {
        Arc::clone(&self.start_epoch)
    }

    async fn open_start(&self, agent_id: &str, data_dir: &Path) -> Result<StartStamp> {
        let epoch = self.start_epoch.lock().await;
        #[cfg(unix)]
        if crate::home_key_custody::apps_locked(data_dir) {
            return Err(ElastosError::InvalidManifest("home_locked".into()));
        }
        let stamp = StartStamp {
            plane: epoch.plane,
            agent: epoch.agents.get(agent_id).copied().unwrap_or(0),
        };
        if let Some(reason) = crate::agents::refuse_start(data_dir, agent_id) {
            return Err(ElastosError::InvalidManifest(reason));
        }
        Ok(stamp)
    }

    fn admitted_stamp_held(&self, agent_id: &str, plane: u64, agent: u64) -> bool {
        self.admitted_loads
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(agent_id)
            .is_some_and(|list| {
                list.iter()
                    .any(|load| load.plane == plane && load.agent == agent)
            })
    }

    async fn claim_agent_register(
        &self,
        run: &AgentLiveRun,
        component: &ComponentProvider,
        handle: &CapsuleHandle,
    ) -> Result<tokio::sync::OwnedMutexGuard<StartEpoch>> {
        let epoch = Arc::clone(&self.start_epoch).lock_owned().await;
        let current = epoch.agents.get(&run.agent_id).copied().unwrap_or(0);
        let same = epoch.plane == run.plane && current == run.agent_epoch;
        let noted = self.admitted_stamp_held(&run.agent_id, run.plane, run.agent_epoch);
        let off = crate::agents::refuse_start(&run.data_dir, &run.agent_id);
        if same && noted && off.is_none() {
            return Ok(epoch);
        }
        drop(epoch);
        let _ = component.stop(handle).await;
        let reason = off.unwrap_or_else(|| {
            format!(
                "agent '{}' cannot start after it was turned off",
                run.agent_id
            )
        });
        Err(ElastosError::InvalidManifest(reason))
    }

    /// Consume the short grant once. One live run for this agent refuses
    /// another start. The run is admitted under `live_runs` before any await
    /// that follows, and that admission does not read the registry, so a
    /// registry writer cannot delay the model ceiling. The token travels with
    /// this call into the activation. This agent's turn is held until the
    /// session record is stored, so a Stop that sees the row can take the tuple.
    pub(crate) async fn start_agent_once(
        &self,
        path: &Path,
        admission: crate::agent_admission::AdmissionContext,
        facts: AgentStartFacts<'_>,
    ) -> Result<(CapsuleHandle, Signer)> {
        if crate::resource_bridge::plan_waits_block_another_start(facts.data_dir) {
            return Err(ElastosError::InvalidManifest(
                crate::resource_bridge::PLAN_WAIT_FULL.into(),
            ));
        }
        #[cfg(test)]
        self.live_run_await("before-epoch").await;
        let stamp = self.open_start(facts.agent_id, facts.data_dir).await?;
        let _admitted = AdmittedLoadGuard::begin(self, facts.agent_id, stamp);
        #[cfg(test)]
        self.live_run_await("admitted").await;
        let capsules = &self.running_capsules;
        let turn = self.launch_turn(facts.agent_id);
        let _turn = turn.lock().await;
        // Read the plan book before `agent_launches`. The plan lock is not
        // taken while that gate is held.
        let effect_landing = self.ended_flight_is_landing(facts.agent_id);
        let live_run = {
            let mut state = self.agent_launches.lock().await;
            if Self::refuse_start_for_stop(
                &self.stop_marks,
                capsules,
                facts.agent_id,
                effect_landing,
            ) {
                return Err(ElastosError::InvalidManifest(Self::AGENT_STOPPING.into()));
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            state.used.retain(|_, expiry| *expiry > now);
            if facts.expires_at <= now {
                return Err(ElastosError::InvalidManifest(
                    "agent launch grant expired".into(),
                ));
            }
            // A live agent answers "already running" before the used-grant
            // check, including when the second Start presents the same grant.
            // A refused second grant is not marked used.
            if self.live_run_held(facts.agent_id) {
                return Err(ElastosError::InvalidManifest(
                    Self::AGENT_ALREADY_RUNNING.into(),
                ));
            }
            if state.used.contains_key(facts.launch_id) {
                return Err(ElastosError::InvalidManifest(
                    "agent launch grant was already used".into(),
                ));
            }
            let Some(live_run) = self.admit_live_run(facts.agent_id, stamp, facts.data_dir) else {
                return Err(ElastosError::InvalidManifest(
                    Self::AGENT_ALREADY_RUNNING.into(),
                ));
            };
            state
                .used
                .insert(facts.launch_id.to_string(), facts.expires_at);
            #[cfg(test)]
            if self.take_refuse_after_live_admit() {
                return Err(ElastosError::InvalidManifest(
                    "refused after the live run was admitted".into(),
                ));
            }
            live_run
        };
        let started = self
            .start_local_admitted(path, vec![], admission, Some(live_run))
            .await?;
        let session_id = started.0.id.0.clone();
        let agent_id = facts.agent_id.to_string();
        // The plan instance was bound before the guest was spawned. Binding
        // again would reopen a session whose end already reaped it.
        #[cfg(all(test, unix))]
        self.yield_until_guest_opening_runs(facts.agent_id).await;
        let ended = self
            .get_capsule(&session_id)
            .await
            .is_some_and(|info| info.ended_at.is_some());
        if !ended {
            self.agent_launches.lock().await.sessions.insert(
                session_id.clone(),
                AgentSessionRecord {
                    agent_id,
                    owner: facts.owner.to_string(),
                    host_cid: facts.host_cid.to_string(),
                    launch_id: facts.launch_id.to_string(),
                    session_id,
                },
            );
        }
        Ok(started)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn plan_book(&self) -> Arc<StdMutex<PlanBook>> {
        Arc::clone(&self.plan_book)
    }

    /// The component hostcall this Runtime installed. The plan book in that
    /// closure is the one a launched guest dispatches against.
    #[cfg(all(test, unix))]
    pub(crate) fn call_component_hostcall_for_test(
        &self,
        line: &str,
        capsule_id: &str,
        principal_id: Option<&str>,
    ) -> std::result::Result<String, String> {
        self.component_provider
            .as_ref()
            .ok_or_else(|| "component bridge is not configured".to_string())?
            .call_bus_hostcall_for_test(line, capsule_id, principal_id)
    }

    /// Remember this running instance. A session already marked stopping is
    /// not reopened. An absent row is a new instance.
    pub(crate) fn bind_plan_instance(&self, session_id: &str, agent_id: &str) {
        let mut book = plan_book(&self.plan_book);
        drop_due_unknown(&mut book);
        // A session already marked stopping is not reopened. An absent row
        // is a new instance: the late bind that used to insert one after the
        // guest had ended is gone.
        if book
            .instances
            .get(session_id)
            .is_some_and(|inst| inst.stopping)
        {
            return;
        }
        book.instances.insert(
            session_id.to_string(),
            PlanInstance {
                agent_id: agent_id.to_string(),
                stopping: false,
                locked: false,
            },
        );
    }

    /// The end takes the plan lock first and marks the instance stopping.
    /// An effect either already holds its mark, or `try_enter` refuses.
    #[cfg(all(test, unix))]
    pub(crate) fn note_plan_instance_ended(&self, session_id: &str) {
        plan_book(&self.plan_book).mark_stopping(session_id);
    }

    pub(crate) fn plan_instance_is_open(
        book: &Arc<StdMutex<PlanBook>>,
        session_id: &str,
        agent_id: &str,
    ) -> bool {
        instance_open(&plan_book(book), session_id, agent_id)
    }

    /// Home was locked since this instance began, and may be open again. The
    /// book keeps an instance for as long as an effect of it is under way.
    pub(crate) fn plan_saw_a_lock(book: &Arc<StdMutex<PlanBook>>, session_id: &str) -> bool {
        let book = plan_book(book);
        book.instances
            .get(session_id)
            .is_some_and(|inst| inst.locked)
    }

    /// The bound row for `session_id`, or the keys present when it is absent.
    #[cfg(all(test, unix))]
    pub(crate) fn plan_book_view(book: &Arc<StdMutex<PlanBook>>, session_id: &str) -> String {
        let locked = plan_book(book);
        match locked.instances.get(session_id) {
            Some(inst) => format!("agent={} stopping={}", inst.agent_id, inst.stopping),
            None => {
                let keys: Vec<&String> = locked.instances.keys().collect();
                format!("absent keys={keys:?}")
            }
        }
    }

    /// Check and mark under one hold of the plan lock. Refuses when the
    /// instance is unbound, gone, or already stopping.
    pub(crate) fn try_enter_plan_effect(
        book: &Arc<StdMutex<PlanBook>>,
        session_id: &str,
        agent_id: &str,
        request_id: &str,
    ) -> std::result::Result<PlanEffectGuard, ()> {
        let mut locked = plan_book(book);
        drop_due_unknown(&mut locked);
        #[cfg(test)]
        if let Some(hook) = take_plan_decision_hook(session_id) {
            hook(&mut locked);
        }
        if !instance_open(&locked, session_id, agent_id) {
            return Err(());
        }
        let id = fresh_id(locked.next, |id| locked.inflight.contains_key(&id));
        locked.next = id.wrapping_add(1);
        locked.inflight.insert(
            id,
            PlanFlight {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
                request_id: request_id.to_string(),
            },
        );
        drop(locked);
        track_open_effect(request_id, book);
        Ok(PlanEffectGuard {
            book: Some(Arc::clone(book)),
            id,
            release: false,
        })
    }

    /// Steps whose record is unknown, for this agent. The book drops them.
    /// `only_session` keeps every other session's names in the book.
    pub(crate) fn take_unknown_plan_steps(
        &self,
        agent_id: &str,
        only_session: Option<&str>,
    ) -> Vec<NamedUnknownStep> {
        let mut book = plan_book(&self.plan_book);
        drop_due_unknown(&mut book);
        let mut taken = Vec::new();
        book.unknown.retain(|step| {
            if step.agent_id != agent_id {
                return true;
            }
            if only_session.is_some_and(|only| only != step.session_id) {
                return true;
            }
            taken.push(NamedUnknownStep {
                session_id: step.session_id.clone(),
                request_id: step.request_id.clone(),
            });
            false
        });
        taken
    }

    /// The same names as [`Self::take_unknown_plan_steps`], still in the book.
    pub(crate) fn copy_unknown_plan_steps(
        &self,
        agent_id: &str,
        only_session: Option<&str>,
    ) -> Vec<NamedUnknownStep> {
        let mut book = plan_book(&self.plan_book);
        drop_due_unknown(&mut book);
        book.unknown
            .iter()
            .filter(|step| {
                step.agent_id == agent_id && only_session.is_none_or(|only| only == step.session_id)
            })
            .map(|step| NamedUnknownStep {
                session_id: step.session_id.clone(),
                request_id: step.request_id.clone(),
            })
            .collect()
    }

    /// One hold of the plan lock. A live session, or an effect still landing,
    /// is `stopping` and the names are copied. An ended session with nothing
    /// in flight is not stopping, and this call removes its names.
    pub(crate) fn plan_stop_decision(&self, session_id: &str, ended: bool) -> PlanStopDecision {
        let mut book = plan_book(&self.plan_book);
        drop_due_unknown(&mut book);
        let effect_open = book
            .inflight
            .values()
            .any(|flight| flight.session_id == session_id);
        let stopping = !ended || effect_open;
        let mut unknown_steps = Vec::new();
        if stopping {
            for step in book
                .unknown
                .iter()
                .filter(|step| step.session_id == session_id)
            {
                unknown_steps.push(step.request_id.clone());
            }
        } else {
            book.unknown.retain(|step| {
                if step.session_id != session_id {
                    return true;
                }
                unknown_steps.push(step.request_id.clone());
                false
            });
        }
        PlanStopDecision {
            stopping,
            unknown_steps,
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn plan_book_is_empty(&self) -> bool {
        let mut book = plan_book(&self.plan_book);
        drop_due_unknown(&mut book);
        book.instances.is_empty()
            && book.inflight.is_empty()
            && book.unknown.is_empty()
            && book.held_runs.is_empty()
    }

    /// Instances, flights, and parked live-run tokens. Names are separate.
    #[cfg(all(test, unix))]
    pub(crate) fn plan_run_state_for_test(&self) -> (usize, usize, usize) {
        let book = plan_book(&self.plan_book);
        (
            book.instances.len(),
            book.inflight.len(),
            book.held_runs.len(),
        )
    }

    pub(crate) fn plan_effect_inflight(&self, session_id: &str) -> bool {
        plan_book(&self.plan_book)
            .inflight
            .values()
            .any(|flight| flight.session_id == session_id)
    }

    pub(crate) fn any_plan_effect_inflight(&self) -> bool {
        !plan_book(&self.plan_book).inflight.is_empty()
    }

    // A flight whose session has ended or is stopping. A live run's own
    // step is not this, so Start says already running. Routes, Start, and
    // the System list all ask this.
    fn ended_flight_is_landing(&self, agent_id: &str) -> bool {
        let book = plan_book(&self.plan_book);
        book.inflight.values().any(|flight| {
            flight.agent_id == agent_id && session_has_ended(&book, &flight.session_id)
        })
    }

    pub(crate) fn inflight_plan_sessions(&self, agent_id: &str) -> Vec<String> {
        let mut sessions: Vec<String> = plan_book(&self.plan_book)
            .inflight
            .values()
            .filter(|flight| flight.agent_id == agent_id)
            .map(|flight| flight.session_id.clone())
            .collect();
        sessions.sort();
        sessions.dedup();
        sessions
    }

    /// A dispatch test that has no running row still has to bind one. The
    /// book is the one on the bridge context, not a second product path.
    #[cfg(all(test, unix))]
    pub(crate) fn bind_detached_plan_for_test(
        ctx: &mut crate::resource_bridge::BridgeContext,
        session_id: &str,
        agent_id: &str,
    ) {
        if ctx.plan_book.is_none() {
            ctx.plan_book = Some(new_plan_book());
        }
        let book = ctx.plan_book.as_ref().expect("the test book was just set");
        plan_book(book).instances.insert(
            session_id.to_string(),
            PlanInstance {
                agent_id: agent_id.to_string(),
                stopping: false,
                locked: false,
            },
        );
    }

    fn launch_turn(&self, agent_id: &str) -> LaunchTurn {
        let mut turns = self
            .launch_turns
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let runs = self.live_runs.lock().unwrap_or_else(|err| err.into_inner());
        turns.retain(|id, turn| id == agent_id || Arc::strong_count(turn) > 1 || runs.holds(id));
        drop(runs);
        turns
            .entry(agent_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn live_run_held(&self, agent_id: &str) -> bool {
        self.live_runs
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .holds(agent_id)
    }

    /// `Some` is this start's token. `None` means this agent already has one.
    fn admit_live_run(
        &self,
        agent_id: &str,
        stamp: StartStamp,
        data_dir: &Path,
    ) -> Option<AgentLiveRun> {
        let mut runs = self.live_runs.lock().unwrap_or_else(|err| err.into_inner());
        if runs.holds(agent_id) {
            return None;
        }
        let token = runs.admit(agent_id);
        Some(AgentLiveRun {
            runs: Arc::clone(&self.live_runs),
            agent_id: agent_id.to_string(),
            token,
            plane: stamp.plane,
            agent_epoch: stamp.agent,
            data_dir: data_dir.to_path_buf(),
        })
    }

    /// Revoke this agent's grants on this Runtime's own store. The guest is
    /// still running after this returns; the caller that turns the agent off
    /// stops it next. `None` authority revokes nothing.
    pub(crate) async fn revoke_live_agent_grants(&self, agent_id: &str, cause: &str) {
        let sessions: Vec<String> = {
            let capsules = self.running_capsules.read().await;
            capsules
                .values()
                .filter(|info| {
                    info.ended_at.is_none() && info.principal.as_deref() == Some(agent_id)
                })
                .map(|info| info.id.clone())
                .collect()
        };
        let authority = self
            .instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        let Some(authority) = authority else {
            return;
        };
        let guests = self.component_guests();
        for session in sessions {
            let _ = crate::api::handlers::settle::settle_and_revoke_guests(
                &authority.pending_store,
                &authority.capability_manager,
                authority.revocation_dir(),
                &session,
                cause,
                Some(self.host_state.as_ref()),
                guests.as_deref(),
            )
            .await;
            crate::resource_bridge::revoke_plan_one_use_tokens(
                &authority.capability_manager,
                &authority.data_dir,
                &session,
            )
            .await;
        }
    }

    /// Live session ids whose principal is `agent_id`. The capsule name is
    /// not read: two rows that share a host name stay distinct, and a row
    /// with no principal is not this agent.
    pub(crate) async fn live_sessions_for_agent(&self, agent_id: &str) -> Vec<String> {
        #[cfg(test)]
        self.note_stop_mark_before_rows(agent_id);
        let capsules = self.running_capsules.read().await;
        let mut ids: Vec<String> = capsules
            .values()
            .filter(|info| info.ended_at.is_none() && info.principal.as_deref() == Some(agent_id))
            .map(|info| info.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// The ended sessions of this agent that may still have a model run going.
    /// It is asked again to end.
    pub(crate) async fn agent_runs_left(&self, agent_id: &str) -> Vec<String> {
        self.runs_left.of_agent(agent_id).await
    }

    pub(crate) const AGENT_STOPPING: &'static str = "this agent is stopping";

    pub(crate) const AGENT_ALREADY_RUNNING: &'static str = "this agent is already running";

    /// Marks the agent with this Stop's token. The guard clears that token
    /// when Stop returns or the future is dropped, including a panic.
    ///
    /// This token is not the end of a session. The end is decided per session,
    /// under the plan lock, in `end_instance` and in `stop_capsule_with_reason`
    /// when that call itself removes the row. A Stop that answers 409, 404, or
    /// 500, or whose request is dropped, has not decided the end, and the run
    /// can still dispatch.
    pub(crate) async fn begin_agent_stop(self: &Arc<Self>, agent_id: &str) -> AgentStopGuard {
        let turn = self.launch_turn(agent_id);
        let _turn = turn.lock().await;
        let token = {
            // A Start that already passed its check holds this agent's turn
            // until its session is registered.
            let _gate = self.agent_launches.lock().await;
            let mut marks = self
                .stop_marks
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let token = fresh_id(marks.next, |id| {
                marks
                    .tokens
                    .get(agent_id)
                    .is_some_and(|set| set.contains(&id))
            });
            marks.next = token.wrapping_add(1);
            let _ = marks
                .tokens
                .entry(agent_id.to_string())
                .or_default()
                .insert(token);
            token
        };
        AgentStopGuard {
            marks: Arc::clone(&self.stop_marks),
            agent_id: agent_id.to_string(),
            token,
        }
    }

    /// Records that Stop has asked this agent's live rows to end. The drop
    /// guard does not clear this. The mark is the synchronous one, so this
    /// does not take the launch gate.
    pub(crate) fn note_agent_stop_requested(&self, agent_id: &str) {
        self.stop_marks
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .requested
            .insert(agent_id.to_string());
    }

    /// `Some` when the registry could be read: true when a row for this agent
    /// has not ended. `None` when the registry is busy. This does not wait.
    fn live_row_in(
        capsules: &RwLock<HashMap<String, RunningCapsuleInfo>>,
        agent_id: &str,
    ) -> Option<bool> {
        let capsules = capsules.try_read().ok()?;
        Some(
            capsules
                .values()
                .any(|info| info.ended_at.is_none() && info.principal.as_deref() == Some(agent_id)),
        )
    }

    #[cfg(test)]
    fn stop_mark_held(marks: &StdMutex<AgentStopMarks>, agent_id: &str) -> bool {
        marks
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .holds(agent_id)
    }

    /// While any Stop token is set, or a flight of an ended or stopping
    /// session is still open, Start is refused and the mark is left set. The row
    /// test applies only to that mark once nothing is in flight. No signal
    /// does not read the registry. No live row, and no landing effect,
    /// clears the mark. Each Stop clears only its own token, in
    /// [`AgentStopGuard`]. The caller holds `agent_launches`.
    fn refuse_start_for_stop(
        marks: &StdMutex<AgentStopMarks>,
        capsules: &RwLock<HashMap<String, RunningCapsuleInfo>>,
        agent_id: &str,
        effect_landing: bool,
    ) -> bool {
        let mut marks = marks.lock().unwrap_or_else(|err| err.into_inner());
        if marks.holds(agent_id) || effect_landing {
            return true;
        }
        // Settled or unknown: `effect_landing` is false, and a later Start
        // is allowed once no live row remains.
        if !marks.requested.contains(agent_id) {
            return false;
        }
        match Self::live_row_in(capsules, agent_id) {
            Some(false) => {
                marks.requested.remove(agent_id);
                false
            }
            Some(true) | None => true,
        }
    }

    pub(crate) async fn agent_is_stopping(&self, agent_id: &str) -> bool {
        let effect_landing = self.ended_flight_is_landing(agent_id);
        let capsules = &self.running_capsules;
        // The launch gate first, then `stop_marks`, the same order as Start.
        let _gate = self.agent_launches.lock().await;
        Self::refuse_start_for_stop(&self.stop_marks, capsules, agent_id, effect_landing)
    }

    /// The start record for this session, if Start stored one and the
    /// session has not ended. Looking does not take the record: the session's
    /// one end removes it after `ended_at` is visible.
    pub(crate) async fn agent_session(&self, session_id: &str) -> Option<AgentSessionRecord> {
        self.agent_launches
            .lock()
            .await
            .sessions
            .get(session_id)
            .cloned()
    }

    /// Test only: plant a start record the launch route did not write.
    #[cfg(test)]
    pub(crate) async fn insert_agent_session_for_test(&self, record: AgentSessionRecord) {
        let session_id = record.session_id.clone();
        self.agent_launches
            .lock()
            .await
            .sessions
            .insert(session_id, record);
    }

    /// Test only: take away a planted start record.
    #[cfg(all(test, unix))]
    pub(crate) async fn forget_agent_session_for_test(&self, session_id: &str) {
        self.agent_launches.lock().await.sessions.remove(session_id);
    }

    #[cfg(test)]
    fn note_stop_mark_before_rows(&self, agent_id: &str) {
        let key = self.stop_rows_key();
        let marked = Self::stop_mark_held(&self.stop_marks, agent_id);
        let mut probes = STOP_MARK_BEFORE_ROWS
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(slot) = probes
            .iter_mut()
            .rev()
            .find(|(stored, id, seen)| *stored == key && id == agent_id && seen.is_none())
        {
            slot.2 = Some(marked);
        }
    }

    #[cfg(test)]
    pub(crate) async fn agent_stop_flag_is_set(&self, agent_id: &str) -> bool {
        Self::stop_mark_held(&self.stop_marks, agent_id)
    }

    #[cfg(test)]
    pub(crate) fn arm_stop_mark_probe(&self, agent_id: &str) {
        STOP_MARK_BEFORE_ROWS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((self.stop_rows_key(), agent_id.to_string(), None));
    }

    #[cfg(test)]
    pub(crate) fn stop_mark_seen_before_rows(&self, agent_id: &str) -> Option<bool> {
        let key = self.stop_rows_key();
        STOP_MARK_BEFORE_ROWS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .iter()
            .rev()
            .find(|(stored, id, _)| *stored == key && id == agent_id)
            .and_then(|(_, _, seen)| *seen)
    }

    /// This plant's data folder. The first call freezes it. A later set is ignored.
    #[cfg(test)]
    pub(crate) fn set_plant_dir_for_test(&self, dir: &Path) {
        let _ = self
            .plant_key
            .set(dir.to_path_buf().to_string_lossy().into_owned());
    }

    #[cfg(test)]
    fn plant_key(&self) -> String {
        self.plant_key
            .get_or_init(|| format!("rt:{}", Arc::as_ptr(&self.agent_launches) as usize))
            .clone()
    }

    #[cfg(test)]
    fn stop_rows_key(&self) -> String {
        self.plant_key()
    }

    #[cfg(test)]
    pub(crate) fn arm_stop_before_rows(&self, agent_id: &str) -> StopRowsPause {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        STOP_ROWS_GATES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((
                self.stop_rows_key(),
                agent_id.to_string(),
                StopRowsGate {
                    entered: Arc::clone(&entered),
                    release: Arc::clone(&release),
                },
            ));
        StopRowsPause { entered, release }
    }

    #[cfg(test)]
    pub(crate) async fn pause_before_stop_rows(&self, agent_id: &str) {
        let gate = {
            let key = self.stop_rows_key();
            let mut gates = STOP_ROWS_GATES
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let pos = gates
                .iter()
                .rposition(|(stored, id, _)| *stored == key && id == agent_id);
            pos.map(|pos| gates.swap_remove(pos).2)
        };
        if let Some(gate) = gate {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
    }

    #[cfg(test)]
    pub(crate) fn arm_stop_panic_after_mark(&self, agent_id: &str) {
        STOP_PANIC_AFTER_MARK
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((self.stop_rows_key(), agent_id.to_string()));
    }

    #[cfg(test)]
    pub(crate) fn take_stop_panic_after_mark(&self, agent_id: &str) -> bool {
        let key = self.stop_rows_key();
        let mut armed = STOP_PANIC_AFTER_MARK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(pos) = armed
            .iter()
            .rposition(|(stored, id)| *stored == key && id == agent_id)
        else {
            return false;
        };
        armed.swap_remove(pos);
        true
    }

    /// The next provider stop of this session is reported as a failure.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_failing_capsule_stop(&self, session_id: &str) {
        FAIL_CAPSULE_STOP
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((self.stop_rows_key(), session_id.to_string()));
    }

    #[cfg(test)]
    fn take_failing_capsule_stop(&self, session_id: &str) -> bool {
        let key = self.stop_rows_key();
        let mut armed = FAIL_CAPSULE_STOP
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(pos) = armed
            .iter()
            .rposition(|(stored, id)| *stored == key && id == session_id)
        else {
            return false;
        };
        armed.swap_remove(pos);
        true
    }

    /// Pauses the watcher at `point` until the test releases it.
    /// The pause matches this plant's data folder.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_watch_pause_for_test(&self, point: &'static str) -> WatchHold {
        arm_watch_pause(&self.plant_key(), point)
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn prepare_stop_target_for_test(&self, id: &str) {
        assert!(
            self.component_provider
                .as_ref()
                .unwrap()
                .prepare_stop_target_for_test(&elastos_common::CapsuleId(id.into()), false)
                .await
        );
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn wait_for_stop_ticket_for_test(&self, id: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !stop_ticket_wait_noted(id) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("watcher joins the uncommitted stop ticket");
    }

    /// Pauses this session's provider stop after the reason is staged.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_provider_stop_hold(&self, session_id: &str) -> ProviderStopPause {
        let hold = Arc::new(ProviderStopHold {
            entered: Arc::new(tokio::sync::Notify::new()),
            releases: StdMutex::new(Vec::new()),
            arrived: std::sync::atomic::AtomicUsize::new(0),
        });
        PROVIDER_STOP_HOLDS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((
                self.stop_rows_key(),
                session_id.to_string(),
                Arc::clone(&hold),
            ));
        ProviderStopPause {
            key: self.stop_rows_key(),
            session: session_id.to_string(),
            hold,
        }
    }

    #[cfg(all(test, unix))]
    async fn pause_during_provider_stop(&self, id: &str) {
        let hold = {
            let holds = PROVIDER_STOP_HOLDS
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let key = self.stop_rows_key();
            holds
                .iter()
                .rev()
                .find(|(stored, session, _)| *stored == key && session == id)
                .map(|(_, _, hold)| Arc::clone(hold))
        };
        let Some(hold) = hold else {
            return;
        };
        let release = Arc::new(tokio::sync::Notify::new());
        hold.releases
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(Arc::clone(&release));
        hold.arrived
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        hold.entered.notify_one();
        release.notified().await;
    }

    /// Pauses after the stop is committed, where the launch lock used to await.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_committed_stop_gate(&self, session_id: &str) -> CommittedStopPause {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        COMMITTED_STOP_GATES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(CommittedStopGate {
                key: self.stop_rows_key(),
                session: session_id.to_string(),
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            });
        CommittedStopPause { entered, release }
    }

    #[cfg(all(test, unix))]
    async fn pause_after_committed_stop(&self, id: &str) {
        let Some(gate) = ({
            let mut gates = COMMITTED_STOP_GATES
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let key = self.stop_rows_key();
            gates
                .iter()
                .rposition(|gate| gate.key == key && gate.session == id)
                .map(|pos| gates.swap_remove(pos))
        }) else {
            return;
        };
        gate.entered.notify_one();
        gate.release.notified().await;
    }

    /// Pauses after the provider's `Ok` and before the commit. Unarmed returns
    /// at once, so the product path in a test build still does not wait.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_pre_commit_stop_gate(&self, session_id: &str) -> CommittedStopPause {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        PRE_COMMIT_GATES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(CommittedStopGate {
                key: self.stop_rows_key(),
                session: session_id.to_string(),
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            });
        CommittedStopPause { entered, release }
    }

    #[cfg(all(test, unix))]
    async fn pause_before_stop_commit(&self, id: &str) {
        let Some(gate) = ({
            let mut gates = PRE_COMMIT_GATES
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let key = self.stop_rows_key();
            gates
                .iter()
                .rposition(|gate| gate.key == key && gate.session == id)
                .map(|pos| gates.swap_remove(pos))
        }) else {
            return;
        };
        gate.entered.notify_one();
        gate.release.notified().await;
    }

    /// Await points on an admitted Start, after the live run is set and before
    /// the guest is running. A test cancels at each one.
    #[cfg(test)]
    pub(crate) const LIVE_RUN_AWAIT_POINTS: &[&str] = &[
        "entrypoint",
        "providers",
        "signature",
        "load",
        "loaded",
        "principal",
        "register",
    ];

    #[cfg(test)]
    fn live_run_key(&self) -> String {
        self.plant_key()
    }

    #[cfg(test)]
    pub(crate) fn agent_live_run_held(&self, agent_id: &str) -> bool {
        self.live_run_held(agent_id)
    }

    #[cfg(test)]
    pub(crate) fn arm_live_run_await(&self, point: &'static str) -> LiveRunPause {
        self.arm_live_run_gate(point, false)
    }

    #[cfg(test)]
    pub(crate) fn arm_live_run_panic(&self, point: &'static str) -> LiveRunPause {
        self.arm_live_run_gate(point, true)
    }

    #[cfg(test)]
    fn arm_live_run_gate(&self, point: &'static str, panic: bool) -> LiveRunPause {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        LIVE_RUN_GATES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((
                self.live_run_key(),
                point,
                LiveRunGate {
                    entered: Arc::clone(&entered),
                    release: Arc::clone(&release),
                    panic,
                },
            ));
        LiveRunPause {
            entered,
            release,
            key: self.live_run_key(),
            point,
        }
    }

    /// Waits when a test armed this point. An unarmed point returns at once.
    #[cfg(test)]
    async fn live_run_await(&self, point: &'static str) {
        let key = self.live_run_key();
        await_live_run_gate(&key, point).await;
    }

    #[cfg(test)]
    pub(crate) fn arm_refuse_after_live_admit(&self) -> RefuseAfterAdmit {
        let key = self.live_run_key();
        REFUSE_AFTER_ADMIT
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(key.clone());
        RefuseAfterAdmit { key }
    }

    #[cfg(test)]
    fn take_refuse_after_live_admit(&self) -> bool {
        let key = self.live_run_key();
        let mut armed = REFUSE_AFTER_ADMIT
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(pos) = armed.iter().rposition(|stored| *stored == key) else {
            return false;
        };
        armed.swap_remove(pos);
        true
    }

    #[cfg(test)]
    pub(crate) async fn plant_open_agent_stop_for_test(&self, agent_id: &str, session_id: &str) {
        self.plant_open_agent_row_for_test(agent_id, session_id)
            .await;
        self.bind_plan_instance(session_id, agent_id);
        self.note_planted_live_run(agent_id, session_id);
    }

    /// A resident row that does not hold this agent's live-run token. A Start
    /// is still admitted. The settle-stop row uses this so the Start under
    /// test can launch beside an earlier row and the stop names only the
    /// session that Start made.
    #[cfg(test)]
    pub(crate) async fn plant_open_agent_row_for_test(&self, agent_id: &str, session_id: &str) {
        self.register_capsule(RunningCapsuleInfo {
            bundle_cid: None,
            id: session_id.to_string(),
            name: "planted".to_string(),
            status: CAPSULE_RUNNING.to_string(),
            capsule_type: CapsuleType::Wasm,
            handle: None,
            session_id: session_id.to_string(),
            principal: Some(agent_id.to_string()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
        self.insert_agent_session_for_test(AgentSessionRecord {
            agent_id: agent_id.to_string(),
            owner: "person:owner".to_string(),
            host_cid: "cid".to_string(),
            launch_id: format!("launch:{session_id}"),
            session_id: session_id.to_string(),
        })
        .await;
        self.activation_stops
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(
                session_id.to_string(),
                Arc::new(ActivationStop::new(
                    self.instance_authority
                        .read()
                        .unwrap_or_else(|err| err.into_inner())
                        .as_ref()
                        .map(|authority| authority.data_dir.clone()),
                )),
            );
    }

    /// The planted row and the live-run token are one fact. Ending the row
    /// removes the token this plant added, and no other.
    #[cfg(test)]
    fn note_planted_live_run(&self, agent_id: &str, session_id: &str) {
        let mut runs = self.live_runs.lock().unwrap_or_else(|err| err.into_inner());
        if let Some((old_agent, old_token)) = runs.planted.remove(session_id) {
            runs.clear(&old_agent, old_token);
        }
        let token = runs.admit(agent_id);
        runs.planted
            .insert(session_id.to_string(), (agent_id.to_string(), token));
    }

    #[cfg(test)]
    fn clear_planted_live_run(&self, session_id: &str) {
        let mut runs = self.live_runs.lock().unwrap_or_else(|err| err.into_inner());
        if let Some((agent_id, token)) = runs.planted.remove(session_id) {
            runs.clear(&agent_id, token);
        }
    }

    /// Ends a planted row so it is no longer live. The stopping mark is left
    /// as it is: a test can see whether Start still treats that mark as a refusal.
    #[cfg(test)]
    pub(crate) async fn end_planted_session_for_test(&self, session_id: &str) {
        let mut capsules = self.running_capsules.write().await;
        if let Some(info) = capsules.get_mut(session_id) {
            info.authority_settled = true;
            info.ended_at = Some(std::time::Instant::now());
            info.status = CAPSULE_STOPPED.to_string();
        }
        drop(capsules);
        self.clear_planted_live_run(session_id);
    }

    #[cfg(test)]
    pub(crate) fn limit_stop_wait_for_test(&self, bound: std::time::Duration) -> StopWaitLimit {
        let plant = self.plant_key();
        let token = NEXT_STOP_WAIT_TOKEN.fetch_add(1, Ordering::Relaxed);
        TEST_STOP_WAITS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push((plant.clone(), token, bound));
        self.stop_wait_token.store(token, Ordering::Release);
        StopWaitLimit { plant, token }
    }

    #[cfg(test)]
    fn test_stop_wait_bound(&self) -> std::time::Duration {
        let token = self.stop_wait_token.load(Ordering::Acquire);
        if token == 0 {
            return std::time::Duration::from_secs(40);
        }
        let plant = self.plant_key();
        TEST_STOP_WAITS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .iter()
            .rev()
            .find(|(stored_plant, stored, _)| stored_plant == &plant && *stored == token)
            .map(|(_, _, bound)| *bound)
            .unwrap_or(std::time::Duration::from_secs(40))
    }

    /// Both admitted entries derive the same actor and ceiling from the
    /// stored admission context before it is consumed.
    async fn run_local_admitted_mode(
        &self,
        path: &Path,
        args: Vec<String>,
        admission: crate::agent_admission::AdmissionContext,
        mode: LaunchMode,
        live_run: Option<AgentLiveRun>,
    ) -> Result<(CapsuleHandle, Signer)> {
        let ceiling = admission.model_token_ceiling();
        let model_admission = AgentModelCeiling {
            ceiling,
            key: AgentKey::from_admission(&admission),
        };
        let cid = admission.bundle_cid().to_string();
        let signer = admission.signer();
        let (manifest, entrypoint, files, manifest_bytes, members, admitted) =
            admission.into_parts();
        let actor = crate::resource_bridge::BridgePrincipal::from_admission(&admitted);
        if manifest.access.is_some() {
            return Err(ElastosError::InvalidManifest(PAID_AGENT_REFUSAL.into()));
        }
        if ceiling > 0 {
            let budget = self.model_budget.clone();
            let key = model_admission.key.clone();
            tokio::task::spawn_blocking(move || budget.open(&key, ceiling))
                .await
                .map_err(|_| {
                    ElastosError::InvalidManifest("model budget admission worker failed".into())
                })?
                .map_err(|refusal| {
                    ElastosError::InvalidManifest(format!(
                        "model budget admission refused: {refusal:?}"
                    ))
                })?;
        }
        self.run_signer(
            path,
            args,
            (Some(actor), None, None, FolderLaunchPolicy::RuntimeDefault),
            Some(AdmittedComponentStart {
                signer,
                members,
                manifest,
                entrypoint,
                files,
                manifest_bytes,
                model_admission,
                live_run,
                cid,
            }),
            mode,
            (|_| {}, |_| {}),
        )
        .await
        .map_err(ElastosError::from)
    }

    /// The keeper of the virtual machines that this Runtime's API starts. Their
    /// apps end with a Home lock too.
    pub(crate) fn set_machines(&self, machines: Arc<crate::supervisor::Supervisor>) {
        let _ = self.machines.set(machines);
    }

    /// The Home whose lock covers this Runtime's apps.
    fn apps_home(&self) -> Option<PathBuf> {
        self.instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|authority| shared_home_bundle_and_trust_dir(&authority.data_dir))
    }

    /// Every permission of this Home ended, so no app gets one back because the
    /// person said yes before.
    pub(crate) fn forget_kept_answers(&self) {
        let forgotten = self
            .apps_home()
            .map(|dir| crate::app_answers::forget_all(&dir));
        if let Some(Err(error)) = forgotten {
            tracing::error!(%error, "the kept answers to apps could not be ended");
        }
    }

    /// A Home with a passphrase for this Runtime, as a served one has it.
    #[cfg(all(test, unix, feature = "passphrase-unlock"))]
    pub(crate) fn serve_a_home_with_a_passphrase(&self, dir: &Path) {
        use elastos_runtime::capability::{
            pending::PendingRequestStore, CapabilityManager, CapabilityStore,
        };
        elastos_identity::load_or_create_did(dir).unwrap();
        crate::HomeKeyVault::unlock_for_test(dir).unwrap();
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let authority = InstanceAuthority {
            pending_store: Arc::new(PendingRequestStore::new(audit.clone())),
            capability_manager: Arc::new(CapabilityManager::new(
                Arc::new(CapabilityStore::new()),
                audit,
                Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
            )),
            data_dir: dir.to_path_buf(),
            persist_revocations: false,
        };
        *self.instance_authority.write().unwrap() = Some(authority);
    }

    /// Locks that Home as its gateway does: the vault, then the apps.
    #[cfg(all(test, unix, feature = "passphrase-unlock"))]
    pub(crate) async fn lock_home_for_test(&self) -> bool {
        crate::HomeKeyVault::lock(&self.apps_home().unwrap());
        assert!(self.home_is_locked());
        self.lock_active_home_state().await
    }

    /// Whether this Runtime's Home is locked, so that no app may start or be
    /// prepared. A Runtime without a Home has no lock.
    pub(crate) fn home_is_locked(&self) -> bool {
        (self.apps_home()).is_some_and(|home| crate::shared_files::home_is_locked(&home))
    }

    /// A start of an app by its CID: the same two checks as a start from a
    /// folder. A locked Home starts no app, whoever asks for it.
    fn refuse_locked_bundle(&self) -> std::result::Result<(), BundleRefusal> {
        if self.home_is_locked() {
            return Err(BundleRefusal::StartFailed("home_locked".into()));
        }
        Ok(())
    }

    /// The second check of a start. It follows the registration, so a Home lock
    /// either lists this app or stops it here.
    async fn unless_locked(
        &self,
        handle: CapsuleHandle,
    ) -> std::result::Result<CapsuleHandle, LaunchError> {
        if self.home_is_locked() {
            let row = self
                .stop_capsule_with_reason(&handle.id.0, "Home locked")
                .await?;
            if row.is_none() {
                self.stop(&handle).await?;
            }
            return Err(ElastosError::PermissionDenied("home_locked".into()).into());
        }
        Ok(handle)
    }

    /// Load one local start. `admitted` is the walked manifest and entrypoint
    /// when this start may hand the bridge a stored agent's id; nothing is read
    /// again for them. A start with no record reads the folder and refuses an
    /// agent's id.
    async fn run_signer(
        &self,
        path: &Path,
        args: Vec<String>,
        launch: (
            Option<BridgePrincipal>,
            Option<&str>,
            Option<LaunchInput>,
            FolderLaunchPolicy<'_>,
        ),
        mut admitted: Option<AdmittedComponentStart>,
        mode: LaunchMode,
        walk_hooks: (
            impl FnOnce(&Path) + Send,
            impl FnOnce(&CheckedBundle) + Send,
        ),
    ) -> std::result::Result<(CapsuleHandle, Signer), LaunchError> {
        if self.home_is_locked() {
            return Err(ElastosError::PermissionDenied("home_locked".into()).into());
        }
        let (principal_id, grant_name, input, folder_policy) = launch;
        let force_signed = matches!(folder_policy, FolderLaunchPolicy::RequireSigned { .. });
        let expected_cid = match folder_policy {
            FolderLaunchPolicy::RuntimeDefault => None,
            FolderLaunchPolicy::RequireSigned { expected_cid } => expected_cid,
            FolderLaunchPolicy::ServeWasm(_) => None,
        };
        let serve_wasm = match folder_policy {
            FolderLaunchPolicy::ServeWasm(admission) => Some(admission),
            _ => None,
        };
        let (before_folder_walk, after_folder_walk) = walk_hooks;
        let admitted_launch = admitted.is_some();
        let agent_signer = admitted.as_mut().and_then(|a| a.signer.take());
        let source_home = matches!(
            *self.unsigned_capsules.read().await,
            UnsignedCapsules::Allowed(_)
        );
        let launcher_id = principal_id.as_ref().map(BridgePrincipal::principal_str);
        if !admitted_launch {
            crate::agent_admission::refuse_unadmitted_agent_principal(launcher_id)
                .map_err(|err| ElastosError::InvalidManifest(err.to_string()))?;
        }
        // The app's part files, for a start that keeps no walk of the folder.
        let mut loose_files = Vec::new();
        // Standalone WASM folders close their pins only at admission. Keep
        // those signers for the last check after the component loads.
        let mut members = serve_wasm
            .map(|folder| folder.members.clone())
            .unwrap_or_default();
        let (manifest, walked, mut manifest_bytes, admitted_model, live_run, admitted_cid) =
            match admitted {
                Some(AdmittedComponentStart {
                    members: signed,
                    manifest,
                    entrypoint,
                    files,
                    manifest_bytes,
                    model_admission,
                    live_run,
                    cid,
                    ..
                }) => {
                    members = signed;
                    loose_files = files;
                    (
                        Some(manifest),
                        Some(entrypoint),
                        manifest_bytes,
                        Some(model_admission),
                        live_run,
                        Some(cid),
                    )
                }
                None => (None, None, Vec::new(), None, None, None),
            };
        let mut manifest: CapsuleManifest = match manifest {
            Some(manifest) => {
                manifest.validate().map_err(ElastosError::InvalidManifest)?;
                manifest
            }
            None => {
                let manifest_data = if let Some(admission) = serve_wasm {
                    admission.manifest.clone()
                } else {
                    let manifest_path = path.join("capsule.json");
                    tokio::task::spawn_blocking(move || {
                        elastos_common::capsule_manifest_file::read(&manifest_path)
                    })
                    .await
                    .map_err(|err| ElastosError::Io(std::io::Error::other(err)))?
                    .map_err(|e| {
                        if e.kind() == std::io::ErrorKind::NotFound {
                            ElastosError::InvalidManifest(format!(
                                "bundle_walk_no_manifest: capsule.json not found in {}",
                                path.display()
                            ))
                        } else {
                            ElastosError::Io(e)
                        }
                    })?
                };
                let manifest: CapsuleManifest = if source_home
                    && !force_signed
                    && serve_wasm.is_none()
                {
                    serde_json::from_slice(&manifest_data)
                } else {
                    bundle_admission::ordinary_manifest(&manifest_data)
                }
                .map_err(|e| {
                    ElastosError::InvalidManifest(format!("Failed to parse capsule.json: {}", e))
                })?;
                manifest.validate().map_err(ElastosError::InvalidManifest)?;
                if source_home
                    && !force_signed
                    && serve_wasm.is_none()
                    && manifest.has_pinned_requirements()
                {
                    return Err(ElastosError::InvalidManifest(
                        "pinned requirements need signed bundle admission".into(),
                    )
                    .into());
                }
                manifest_bytes = manifest_data;
                manifest
            }
        };

        // A component folder start outside dev mode makes one walk of the
        // folder here. The manifest the checks below, the gate and the load
        // use is the `capsule.json` that walk read, never a second read of
        // the file. The signed CLI start also requires this walk in dev mode.
        if force_signed && manifest.is_component_capsule() {
            return Err(ElastosError::InvalidManifest(
                "Component folders must use the staged Component start".into(),
            )
            .into());
        }
        if serve_wasm.is_some() && !manifest.is_component_capsule() {
            return Err(ElastosError::InvalidManifest(
                "WASM capsule must use runtime_abi=\"elastos.component/v1\"".into(),
            )
            .into());
        }
        if serve_wasm.is_some() && manifest.uses_bounded_bus() {
            return Err(ElastosError::InvalidManifest(BOUNDED_V2_REFUSAL.into()).into());
        }
        let folder_start = if manifest.is_component_capsule() && !admitted_launch {
            self.walk_folder_start(path, serve_wasm, before_folder_walk, after_folder_walk)
                .await?
        } else {
            None
        };
        if let Some(start) = &folder_start {
            if serve_wasm.is_some_and(|admission| {
                start.cid.cid_text() != admission.cid || start.manifest_bytes != admission.manifest
            }) {
                return Err(ElastosError::InvalidManifest(
                    "bundle_cid_mismatch: WASM folder changed after admission".into(),
                )
                .into());
            }
            manifest = start.manifest.clone();
            manifest_bytes = start.manifest_bytes.clone();
        }
        let mut open_run = None;
        let mut opened = None;
        let (document_uri, selector) = match input {
            None => (None, None),
            Some(LaunchInput::Document(uri)) => (Some(uri), None),
            Some(LaunchInput::Selector(selector)) if selector.opened().is_some() => {
                let takes = crate::game_launch::is_game_viewer(&manifest)
                    || (matches!(selector, LaunchSelector::File(_))
                        && crate::file_launch::takes_files(&manifest));
                if !takes || !selector.valid_for(&manifest.name) {
                    return Err(
                        ElastosError::InvalidManifest("invalid launch selector".into()).into(),
                    );
                }
                opened = selector.opened();
                (None, None)
            }
            Some(LaunchInput::Selector(selector)) => {
                let principal = launcher_id
                    .filter(|_| {
                        manifest.is_component_capsule()
                            && manifest.agent.is_none()
                            && manifest.uses_bounded_bus()
                            && selector.valid_for(&manifest.name)
                    })
                    .ok_or_else(|| {
                        ElastosError::InvalidManifest("invalid launch selector".into())
                    })?;
                let message = match selector {
                    LaunchSelector::Start(start) => start.to_string().into_bytes(),
                    LaunchSelector::OpenRun { run, start } => {
                        open_run = Some(run);
                        start.to_string().into_bytes()
                    }
                    selector => serde_json::to_vec(&selector).expect("string selector"),
                };
                (None, Some((principal, message)))
            }
        };
        if document_uri.is_some() && (manifest.name != "documents" || !manifest.uses_bounded_bus())
        {
            return Err(ElastosError::InvalidManifest(
                "document launch requires the Documents Bus v2 capsule".into(),
            )
            .into());
        }
        let no_document =
            document_uri.is_none() && manifest.name == "documents" && manifest.uses_bounded_bus();
        if no_document && launcher_id.is_none() {
            return Err(
                ElastosError::InvalidManifest(DOCUMENTS_LAUNCH_REQUIRES_DOCUMENT.into()).into(),
            );
        }
        if grant_name.is_some_and(|name| manifest.name != name) {
            return Err(ElastosError::InvalidManifest("launch grant mismatch".into()).into());
        }

        if let Some(model_admission) = &admitted_model {
            if manifest.resources.model_token_ceiling() != model_admission.ceiling {
                return Err(ElastosError::InvalidManifest(
                    "the model-token ceiling is the one admission recorded".into(),
                )
                .into());
            }
        }

        // Reject entrypoints that escape the capsule directory
        if manifest.entrypoint.contains("..")
            || std::path::Path::new(&manifest.entrypoint).is_absolute()
        {
            return Err(ElastosError::InvalidManifest(
                "Entrypoint must be a relative path within the capsule directory".into(),
            )
            .into());
        }
        let archive_verified = folder_start
            .as_ref()
            .is_some_and(|start| start.cid.archive_verified());
        // Archive and agent admission already checked and retained the entrypoint.
        #[cfg(test)]
        self.live_run_await("entrypoint").await;
        if !archive_verified && serve_wasm.is_none() && agent_signer.is_none() {
            check_entrypoint_file(path, &manifest.entrypoint).await?;
        }
        #[cfg(unix)]
        let machine_files = match manifest.execution_type() {
            CapsuleType::MicroVM => {
                elastos_crosvm::BootFiles::of_folder(path, Some(&manifest)).await
            }
            _ => Default::default(),
        };

        let folder_signer = if !admitted_launch
            && !manifest.is_component_capsule()
            && (!source_home || force_signed)
        {
            let admission = self.admit_folder_with_signer(path, expected_cid).await?;
            if admission.manifest != manifest_bytes {
                return Err(ElastosError::InvalidManifest(
                    "bundle_cid_mismatch: folder manifest changed before admission".into(),
                )
                .into());
            }
            Some(admission.signer)
        } else {
            serve_wasm
                .filter(|admission| {
                    manifest.signature.is_none()
                        && manifest.agent.is_none()
                        && (source_home
                            || matches!(
                                admission.signer,
                                Signer::Key { .. } | Signer::InstalledRelease
                            ))
                })
                .map(|admission| admission.signer.clone())
        };

        tracing::info!(
            "Loading capsule '{}' ({:?})",
            manifest.name,
            manifest.capsule_type
        );

        // Check provider dependencies
        #[cfg(test)]
        self.live_run_await("providers").await;
        self.check_provider_dependencies(&manifest).await?;

        // A component's entrypoint is one buffer. The signature check, the
        // import check and the compiler below all use these same bytes: the
        // walked ones for an admitted launch, and the ones the folder gate's
        // one walk read otherwise outside dev mode.
        #[cfg(unix)]
        // Archive parity uses the original limit. The held report charges the root once.
        let folder_budget = folder_start.as_ref().map(|start| start.budget);
        let (folder_cid, folder_data_dir, folder_entrypoint) = match folder_start {
            Some(start) => (Some(start.cid), start.data_dir, Some(start.entrypoint)),
            None => (None, None, None),
        };
        // `dev_unsigned` marks the one case with no walk: a dev mode folder
        // start. Its load is the dev-only one, not the checked one.
        let (admitted_bytes, dev_unsigned) = if manifest.is_component_capsule() {
            match (walked, folder_entrypoint) {
                (Some(bytes), _) => (Some(bytes), false),
                (None, Some(entrypoint)) => (Some(entrypoint), false),
                (None, None) => (
                    Some(crate::component::read_admitted_entrypoint(path, &manifest).await?),
                    true,
                ),
            }
        } else {
            if walked.is_some() {
                return Err(ElastosError::InvalidManifest(
                    crate::agent_admission::NOT_A_COMPONENT.to_string(),
                )
                .into());
            }
            (None, false)
        };

        // Defer unsigned release identity until the held root has passed.
        let signer = if let Some(signer) = agent_signer {
            #[cfg(test)]
            self.live_run_await("signature").await;
            Some(signer)
        } else if let Some(signer) = folder_signer {
            Some(signer)
        } else if folder_cid.is_some() && self.release_names_signer(&manifest).await {
            None
        } else {
            self.verify_capsule_signature(
                &manifest,
                path,
                admitted_bytes.as_deref(),
                Some(&manifest_bytes),
            )
            .await
            .map(Some)?
        };
        let cid_text = folder_cid.as_ref().map(FolderIdentity::cid_text);
        let bundle_cid = admitted_cid.or(cid_text);
        if let (Some(Signer::Key { did }), Some(cid)) = (&signer, &bundle_cid) {
            self.revocation_trust_dir(folder_data_dir.as_deref())
                .and_then(|dir| load_revocations(&dir))
                .and_then(|set| bundle_admission::check_bundle_not_revoked(&set, cid, did))
                .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
        }
        let served = serve_wasm.and_then(|a| a.release_publisher.clone());
        let check_install = match &folder_cid {
            Some(FolderIdentity::Walk { cid, .. }) if !source_home || serve_wasm.is_none() => {
                Some(*cid)
            }
            _ => None,
        };
        // Whose app a staged folder is follows from its slot, not from the
        // signature inside its manifest.
        let mut slot_signer = None;
        // The app's parts come from the walk or the archive that names it, and
        // from its publisher. An admission below hands them over.
        let refused = |refusal: BundleRefusal| ElastosError::InvalidManifest(refusal.to_string());
        let from_walk = folder_cid.is_some();
        let by = match &signer {
            Some(Signer::Key { did }) => Some(did.clone()),
            _ => served.clone(),
        };
        let mut parts = match (&folder_cid, by) {
            (Some(identity), Some(did)) if cfg!(not(unix)) || serve_wasm.is_some() => {
                identity.admit_parts(&did).map_err(refused)?
            }
            _ => None,
        };
        #[cfg(unix)]
        let (publisher, check_install) = if let (Some(data), Some(identity), Some(budget)) = (
            folder_data_dir.as_deref(),
            folder_cid.filter(|_| serve_wasm.is_none()),
            folder_budget,
        ) {
            let held = self
                .admit_held_folder(path, &manifest, identity, data, budget, signer.as_ref())
                .await?;
            members.extend(held.members);
            parts = held.parts;
            slot_signer = held.slot_signer;
            // Local admission consumed its proof. Release walks still need one.
            let check_install = check_install.filter(|_| held.publisher.is_some());
            (held.publisher, check_install)
        } else {
            (served, check_install)
        };
        #[cfg(not(unix))]
        let publisher = served;
        let closed_release = publisher.is_some();
        let signer = match signer {
            Some(Signer::Key { ref did }) if publisher.as_ref().is_some_and(|p| p != did) => {
                return Err(ElastosError::InvalidManifest(OTHER_PUBLISHER.into()).into())
            }
            Some(signer) => signer,
            #[cfg(unix)]
            None if closed_release => Signer::InstalledRelease,
            #[cfg(unix)]
            None => {
                return Err(ElastosError::InvalidManifest("bundle_not_release_row".into()).into())
            }
            // Held admission is Unix-only. An unsigned installed release
            // keeps the platform refusal from verify_installed_release_capsule.
            #[cfg(not(unix))]
            None => {
                return Err(ElastosError::InvalidManifest(
                    "Signed capsule launch verification is unavailable on this platform".into(),
                )
                .into())
            }
        };
        if let Some(text) = component_folder_requires_refusal(
            admitted_launch || closed_release || serve_wasm.is_some(),
            &manifest,
        ) {
            return Err(ElastosError::InvalidManifest(text).into());
        }
        if let Some(bytes) = &admitted_bytes {
            if manifest.access.is_none() {
                crate::component::validate_component_imports_for_manifest(bytes, &manifest)
                    .map_err(ElastosError::InvalidManifest)?;
            }
        }

        if let Some(cid) = check_install {
            let proof = self
                .accept_folder_start(path, &manifest, &cid, folder_data_dir.as_deref())
                .await?;
            slot_signer = proof_slot_signer(&proof);
        }
        if archive_verified && !closed_release {
            return Err(
                ElastosError::InvalidManifest("archive_launch_not_release_member".into()).into(),
            );
        }
        if !from_walk {
            if dev_unsigned {
                loose_files = bundle_admission::development_app_files(path).map_err(refused)?;
            }
            parts = match (&admitted_bytes, &signer) {
                (Some(bytes), Signer::Key { did }) => {
                    let makers = &manifest.part_makers;
                    bundle_admission::admit_loose_records(bytes, &loose_files, did, makers)
                        .map_err(refused)?
                }
                _ => {
                    let paths = loose_files.iter().map(|(path, _)| path.as_str());
                    if let Some(refusal) = bundle_admission::refuse_unsigned_parts(paths) {
                        return Err(refused(refusal).into());
                    }
                    None
                }
            };
        }

        // A manifest that declares an agent runs only through a launch that
        // admitted it. A start with no admission context has no launcher,
        // whichever entrance it came from: the attach route and a launch
        // without an agent both stop here.
        if !admitted_launch && manifest.agent.is_some() {
            return Err(ElastosError::InvalidManifest(
                crate::agent_admission::NO_LAUNCHER.to_string(),
            )
            .into());
        }

        if admitted_launch && manifest.access.is_some() {
            return Err(ElastosError::InvalidManifest(PAID_AGENT_REFUSAL.into()).into());
        }
        let paid = self
            .enforce_capsule_access_gate(&manifest, principal_id.as_ref())
            .await
            .map_err(LaunchError::Access)?;
        if manifest.access.is_some() {
            if let Some(bytes) = &admitted_bytes {
                crate::component::validate_component_imports_for_manifest(bytes, &manifest)
                    .map_err(ElastosError::InvalidManifest)?;
            }
        }

        // Find a compute provider that supports this capsule type
        let provider = self.get_provider_for_manifest(&manifest).ok_or_else(|| {
            if manifest.is_component_capsule() {
                ElastosError::Compute("No component compute provider is configured".to_string())
            } else {
                ElastosError::Compute(format!(
                    "No compute provider supports capsule type: {:?}",
                    manifest.capsule_type
                ))
            }
        })?;

        // The files came from a staged bundle: this is its publisher's app, held
        // to its own folder and to the installed list like any other start. The
        // list decides before a running copy is looked for.
        let (mut listed, mut bundle_app) = (None, None);
        if let (Some(publisher), Some(cid), None) = (&slot_signer, &bundle_cid, &admitted_model) {
            if let Some(dir) = &folder_data_dir {
                let shared = shared_home_bundle_and_trust_dir(dir);
                let number = listed_installation(&shared, publisher, &manifest.name, cid, &members)
                    .map_err(|refusal| ElastosError::InvalidManifest(refusal.to_string()))?;
                listed = Some(number);
            }
            let app = crate::app_data::AppData::new(publisher, &manifest.name);
            bundle_app = Some((app, cid.clone()));
        }

        let foreign = crate::enclave::bridge::current().is_some();
        if foreign && !manifest.is_component_capsule() {
            return Err(ElastosError::InvalidManifest(
                say!("server.guest_storage_requires_a_component_capsule").into(),
            )
            .into());
        }
        // Only the checked manifest can select reuse. Hold the turn through
        // registration so simultaneous first opens cannot both start a guest.
        let _single_turn;
        if let Some(launcher) = principal_id.as_ref().filter(|_| {
            matches!(mode, LaunchMode::Detached)
                && document_uri.is_none()
                && (one_for_a_person(&manifest) || open_run.is_some())
        }) {
            let turn = self.resident_turn_for_principal(launcher.turn_key());
            _single_turn = turn.lock_owned().await;
            // Guest storage belongs to one start of an app, so a guest's earlier
            // start is not reused. It ends below, once this one is ready.
            let reused = match foreign {
                true => None,
                false => {
                    let (name, app) = (&manifest.name, bundle_app.as_ref());
                    let reuse = open_run.as_deref().map_or(Reuse::OneWindow, Reuse::Run);
                    self.reuse_resident(name, app, launcher, reuse).await?
                }
            };
            if let Some(info) = reused {
                // Joined before a selector is delivered, so that one press
                // never reaches two apps.
                let joined = info.handle.clone().filter(|_| self.join_opening(&info.id));
                if let Some(handle) = joined {
                    let open_fresh = if let Some((principal, message)) = selector.as_ref() {
                        let component = self.component_guests().ok_or_else(|| {
                            ElastosError::Compute("missing component provider".into())
                        })?;
                        gets_a_start(&info.id, launcher);
                        match component
                            .deliver_launch_selector(&handle.id, principal, message.clone())
                            .await
                        {
                            Ok(()) => false,
                            Err(err) if selector_delivery_can_reopen(&err) => {
                                self.stop_capsule_with_reason(&info.id, "replaced").await?;
                                true
                            }
                            Err(err) => return Err(err.into()),
                        }
                    } else {
                        false
                    };
                    if !open_fresh {
                        let handle = self.unless_locked(handle).await?;
                        return Ok((handle, Signer::Reused(info.status)));
                    }
                }
            }
        }

        // Load capsule
        // A component is always compiled from the bytes checked above. The
        // provider's own `load(path)` reads the file itself and checks nothing,
        // so it is for capsules that are not components.
        let mut handle = match (admitted_bytes, &self.component_provider) {
            (Some(bytes), Some(component)) if dev_unsigned => {
                self.load_dev_unsigned_component(component, bytes, manifest)
                    .await?
            }
            (Some(bytes), Some(component)) => {
                #[cfg(test)]
                self.live_run_await("load").await;
                component.load_admitted(bytes, manifest).await?
            }
            (Some(_), None) => {
                return Err(ElastosError::Compute(
                    "No component compute provider is configured".to_string(),
                )
                .into())
            }
            (None, _) => {
                let loaded = provider.load(path, manifest).await?;
                #[cfg(unix)]
                let loaded = machine_files.admit(provider.as_ref(), loaded).await?;
                loaded
            }
        };
        let component = self.component_provider.clone().filter(|_| foreign);
        let mut prepared = PreparedStart(component.map(|c| (c, handle.id.clone())));
        let mut unstarted = Unstarted::new(self.component_provider.as_ref(), &handle);
        #[cfg(test)]
        self.live_run_await("loaded").await;
        if let (Some(parts), Some(component)) = (parts, &self.component_provider) {
            component.set_module_bundle(&handle.id, parts).await?;
        }
        let resident = handle.manifest.uses_bounded_bus();
        let detached = handle.manifest.is_component_capsule()
            && (resident || !matches!(mode, LaunchMode::Bounded(..)));
        if let (Signer::Key { did }, Some(cid)) = (&signer, &bundle_cid) {
            if !members
                .iter()
                .any(|(id, signer)| id == cid && signer == did)
            {
                members.insert(0, (cid.clone(), did.clone()));
            }
        }
        if let (Some(slot_signer), Some(cid)) = (slot_signer, bundle_cid.as_ref()) {
            let member = (cid.clone(), slot_signer);
            members.retain(|other| *other != member);
            members.insert(0, member);
        }
        if resident {
            let dir = folder_data_dir.as_deref();
            self.bind_component_context(&handle, bundle_cid, dir, principal_id.as_ref())
                .await?;
            if let (Some(uri), Some(component)) = (document_uri, &self.component_provider) {
                component.set_launch_document(&handle.id, uri).await?;
            } else if let (Some((principal, message)), Some(component)) =
                (selector, &self.component_provider)
            {
                component
                    .deliver_launch_selector(&handle.id, principal, message)
                    .await?;
            } else if let (true, Some(person), Some(component)) =
                (no_document, launcher_id, &self.component_provider)
            {
                // An empty message says that no file was chosen.
                component
                    .deliver_launch_selector(&handle.id, person, Vec::new())
                    .await?;
            }
        }
        let mode = if members.is_empty() || !handle.manifest.is_component_capsule() {
            mode
        } else if detached {
            LaunchMode::DetachedBundle(members.into(), folder_data_dir, listed)
        } else {
            LaunchMode::Bounded(members.into(), folder_data_dir)
        };
        if let Some(guest) = principal_id.as_ref().filter(|_| foreign) {
            #[cfg(test)]
            note_guest_step("prepared");
            if let Err(error) = self.end_earlier_start(&handle.manifest, guest).await {
                if let Some(done) = prepared.give_back() {
                    let _ = done.await;
                }
                return Err(error.into());
            }
        }
        // From here the start itself owns its end.
        prepared.0 = None;
        if let Some((app, _)) = &bundle_app {
            self.hold_bundle_app(&handle, &app.publisher_did);
        }
        self.bind_paid_launch(&handle, paid).await;
        // Where games are kept is Home's own knowledge, and Library opens files
        // with apps of the release, so only its programs get either.
        if bundle_app.is_none() {
            // On the heap, as the start below: Library's part of it is large.
            Box::pin(self.bind_viewer(&handle, principal_id.as_ref(), opened)).await?;
        } else if opened.is_some() {
            return Err(ElastosError::InvalidManifest("invalid launch selector".into()).into());
        }
        let mut identity = match principal_id {
            Some(principal) => LaunchIdentity::from(principal),
            None => LaunchIdentity::from(None),
        };
        if let Signer::Key { did } = &signer {
            identity.running.publisher_did = Some(did.clone());
        }
        // On the heap: a start inside other work must fit a worker's stack.
        Box::pin(self.start_loaded(
            provider,
            &mut handle,
            args,
            identity,
            admitted_model.map(|ceiling| (ceiling, live_run)),
            mode,
        ))
        .await
        .inspect_err(|_| forget_bundle_app(&self.bundle_apps, &handle.id))
        .map_err(ElastosError::from)?;
        unstarted.0 = None;

        let handle = self.unless_locked(handle).await?;
        Ok((handle, signer))
    }

    /// A press has shown its grant for the app of this name, which is checked
    /// next. A worker for it is made ready beside that, unless the app runs
    /// already and will only be shown again. Hold what this returns until the
    /// checks have ended.
    pub(crate) async fn expect_app(&self, name: Option<&str>) -> Option<Box<dyn Send + Sync>> {
        let component = self.component_provider.as_ref()?;
        let running = self.running_capsules.read().await;
        let shown_again = running.values().any(|app| {
            let single = |app: &CapsuleHandle| single_v2_app(&app.manifest);
            app.ended_at.is_none()
                && Some(app.name.as_str()) == name
                && app.handle.as_ref().is_some_and(single)
        });
        drop(running);
        if shown_again {
            return None;
        }
        component.expect_app()
    }

    /// Compiles these folders' apps ahead of a press, in this order and one at
    /// a time, while no launch needs the compiler. Programs of other folders
    /// are dropped at once, and so is one whose app is removed or withdrawn
    /// later. A program gives an app no right: a launch checks the app as ever,
    /// and only then looks for a program made from the bytes it checked.
    pub(crate) fn prepare_apps(self: &Arc<Self>, folders: Vec<PathBuf>) {
        let Some(component) = self.component_provider.clone() else {
            return;
        };
        component.keep_prepared(&|folder| {
            folder.is_none_or(|folder| folders.iter().any(|listed| listed == folder))
        });
        let runtime = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            let mut ready = Vec::new();
            for folder in folders {
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                match runtime.prepare_app(&component, &folder).await {
                    Ok(Some((cid, data))) => ready.push((folder, cid, data)),
                    Ok(None) => {}
                    Err(why) => tracing::debug!(folder = %folder.display(), %why, "not prepared"),
                }
            }
            let listed = |ready: &[(PathBuf, String, PathBuf)], folder: &Path| {
                ready.iter().any(|(kept, ..)| kept == folder)
            };
            // Of the programs that early presses left, only listed apps' stay.
            component.keep_prepared(&|folder| folder.is_some_and(|folder| listed(&ready, folder)));
            while runtime.strong_count() > 0 && !ready.is_empty() {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                ready.retain(|(folder, cid, data)| {
                    folder.join("capsule.json").is_file() && !withdrawn(data, cid)
                });
                component
                    .keep_prepared(&|folder| folder.is_none_or(|folder| listed(&ready, folder)));
            }
        });
        let before = (self.preparing.lock().expect("preparing")).replace(task.abort_handle());
        if let Some(before) = before {
            before.abort();
        }
    }

    /// Home was locked: the preparing stops, and the programs it made go. An
    /// open Home asks for them again.
    fn forget_prepared_apps(&self) {
        if let Some(task) = self.preparing.lock().expect("preparing").take() {
            task.abort();
        }
        if let Some(component) = &self.component_provider {
            component.keep_prepared(&|_| false);
        }
    }

    /// Whether the signed release has to name who signed this manifest: it
    /// carries no signature of its own in a Home that has a release.
    async fn release_names_signer(&self, manifest: &CapsuleManifest) -> bool {
        manifest.signature.is_none()
            && manifest.agent.is_none()
            && matches!(
                *self.unsigned_capsules.read().await,
                UnsignedCapsules::InstalledRelease(_)
            )
    }

    /// The one admission check of a component folder, for the bytes that its
    /// one walk or its signed archive holds. A start and a preparation both ask
    /// it, before anything is compiled.
    #[cfg(unix)]
    async fn admit_held_folder(
        &self,
        path: &Path,
        manifest: &CapsuleManifest,
        identity: FolderIdentity,
        data: &Path,
        budget: Budget,
        signer: Option<&Signer>,
    ) -> Result<HeldFolder> {
        use bundle_admission::{admit_capsule, AdmissionPolicy, CapsuleSource};
        let invalid = |e: BundleRefusal| ElastosError::InvalidManifest(e.to_string());
        let mut slot_signer = None;
        let (pins, row, archive);
        let (source, policy) = match identity {
            FolderIdentity::Walk { cid, walked } => {
                pins = crate::setup::installed_launch_release_pins(data)
                    .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
                let policy = if let Some(pins) = &pins {
                    row = pins
                        .resolve_installed_path(data, path)
                        .filter(|row| row.name() == manifest.name)
                        .ok_or_else(|| {
                            ElastosError::InvalidManifest("bundle_not_release_row".into())
                        })?;
                    AdmissionPolicy::Release { pins, row: &row }
                } else {
                    let Some(Signer::Key { did }) = signer else {
                        return Err(invalid(BundleRefusal::Unsigned));
                    };
                    // Refused either way. Name the part when one is the difference.
                    let proof = self
                        .accept_folder_start(path, manifest, &cid, Some(data))
                        .await
                        .map_err(|refusal| {
                            bundle_admission::changed_part(&walked.bundle).map_or(refusal, invalid)
                        })?;
                    slot_signer = proof_slot_signer(&proof);
                    AdmissionPolicy::Local(did, proof)
                };
                (CapsuleSource::HeldWalk(path, walked), policy)
            }
            FolderIdentity::Archive(held) => {
                archive = held;
                let row = &archive.row;
                let pins = row
                    .pins
                    .as_deref()
                    .ok_or_else(|| invalid(BundleRefusal::Unsigned))?;
                (
                    CapsuleSource::HeldArchive(&archive),
                    AdmissionPolicy::Release { pins, row },
                )
            }
        };
        let release = matches!(policy, AdmissionPolicy::Release { .. });
        let admitted = admit_capsule(data, source, policy, budget, data)
            .await
            .map_err(invalid)?;
        Ok(HeldFolder {
            publisher: admitted.publisher.filter(|_| release),
            members: admitted.members,
            parts: admitted.parts,
            slot_signer,
        })
    }

    /// Prepares one installed app. `None` for a folder that has no app with a
    /// program of this kind, or that this Home reads only when it is opened.
    pub(crate) async fn prepare_app(
        &self,
        component: &ComponentProvider,
        folder: &Path,
    ) -> Result<Option<(String, PathBuf)>> {
        if self.home_is_locked() {
            return Err(ElastosError::PermissionDenied("home_locked".into()));
        }
        let start = self.walk_folder_start(folder, None, |_| {}, |_| {}).await?;
        let Some(start) = start else {
            return Ok(None);
        };
        let (cid, Some(data)) = (start.cid.cid_text(), start.data_dir) else {
            return Ok(None);
        };
        // A paid app is compiled only after a launch has checked its person,
        // and an agent only after its launch was admitted.
        let manifest = start.manifest;
        if manifest.access.is_some() || manifest.agent.is_some() {
            return Ok(None);
        }
        if !manifest.is_component_capsule() || withdrawn(&data, &cid) {
            return Ok(None);
        }
        // No worker runs on another system.
        #[cfg(not(unix))]
        return Ok(None);
        #[cfg(unix)]
        {
            let invalid = |text: String| ElastosError::InvalidManifest(text);
            let refused = |refusal: BundleRefusal| invalid(refusal.to_string());
            // The check of a launch, on the bytes of the one walk. Only what it
            // admitted is compiled.
            let walk = match &start.cid {
                FolderIdentity::Walk { cid, .. } => Some(*cid),
                FolderIdentity::Archive(_) => None,
            };
            let signer = match self.release_names_signer(&manifest).await {
                true => None,
                false => Some(
                    self.verify_capsule_signature(
                        &manifest,
                        folder,
                        Some(&start.entrypoint),
                        Some(&start.manifest_bytes),
                    )
                    .await?,
                ),
            };
            let held = self
                .admit_held_folder(
                    folder,
                    &manifest,
                    start.cid,
                    &data,
                    start.budget,
                    signer.as_ref(),
                )
                .await?;
            let owner = held.publisher.as_deref();
            match signer {
                Some(Signer::Key { did }) if owner.is_some_and(|owner| owner != did) => {
                    return Err(invalid(OTHER_PUBLISHER.into()));
                }
                None if owner.is_none() => {
                    return Err(invalid("bundle_not_release_row".into()));
                }
                _ => {}
            }
            if let Some(text) = component_folder_requires_refusal(owner.is_some(), &manifest) {
                return Err(invalid(text));
            }
            if let (Some(cid), Some(_)) = (&walk, owner) {
                self.accept_folder_start(folder, &manifest, cid, Some(&data))
                    .await?;
            }
            if let Some(publisher) = &held.slot_signer {
                let shared = shared_home_bundle_and_trust_dir(&data);
                listed_installation(&shared, publisher, &manifest.name, &cid, &held.members)
                    .map_err(refused)?;
            }
            crate::component::validate_component_imports_for_manifest(&start.entrypoint, &manifest)
                .map_err(invalid)?;
            let parts: Vec<_> = held.parts.iter().flat_map(ModuleBundle::parts).collect();
            let made = component.compile_ahead(folder, &start.entrypoint, &parts, manifest);
            made.await.map_err(ElastosError::Compute)?;
            if self.home_is_locked() {
                self.forget_prepared_apps();
                return Err(ElastosError::PermissionDenied("home_locked".into()));
            }
            Ok(Some((cid, data)))
        }
    }

    /// The dev-only component load: no CID, no closure, maybe no signature.
    /// It runs only while this Home admits unsigned capsules, which takes the
    /// owner's `dev_mode = true` on a Home with no installed signed release.
    async fn load_dev_unsigned_component(
        &self,
        component: &ComponentProvider,
        bytes: Vec<u8>,
        manifest: CapsuleManifest,
    ) -> Result<CapsuleHandle> {
        if !matches!(
            *self.unsigned_capsules.read().await,
            UnsignedCapsules::Allowed(_)
        ) {
            return Err(ElastosError::InvalidManifest(format!(
                "dev_unsigned_component_refused: '{}' starts unchecked only with dev_mode = true",
                manifest.name
            )));
        }
        component.load_admitted(bytes, manifest).await
    }

    /// The one walk a component folder start outside dev mode makes. In dev
    /// mode it returns `None`, and the caller reads the entrypoint as before.
    /// The walk is the staging walk under the staging budget; the manifest it
    /// read from `capsule.json` and the entrypoint bytes it read are what the
    /// caller checks and loads, so nothing reads the folder again.
    async fn walk_folder_start(
        &self,
        path: &Path,
        serve_wasm: Option<&FolderAdmission<'_>>,
        before_walk: impl FnOnce(&Path),
        after_walk: impl FnOnce(&CheckedBundle),
    ) -> Result<Option<FolderStart>> {
        let expected_cid = serve_wasm.map(FolderAdmission::cid);
        let signed_cli = expected_cid.is_some();
        // Only a published folder can carry an extra transport manifest.
        // Release starts must reach archive verification at the same limit
        // that selected the archive CID during admission.
        let by_cid = serve_wasm.is_some_and(|a| matches!(a.signer, Signer::Key { .. }));
        let data_dir = {
            let admission = self.unsigned_capsules.read().await;
            match &*admission {
                UnsignedCapsules::Allowed(_) if !signed_cli => return Ok(None),
                UnsignedCapsules::Allowed(dir) | UnsignedCapsules::InstalledRelease(dir) => {
                    Some(dir.clone())
                }
                UnsignedCapsules::Refused(dir) => dir.clone(),
            }
        };
        before_walk(path);
        let mut walked = match bundle_admission::walk_folder(
            path,
            crate::stage_cmd::folder_walk_budget(bundle_admission::BUNDLE_WALK_BUDGET, by_cid),
        ) {
            Ok(walked) => walked,
            #[cfg(unix)]
            Err(refusal) if bundle_admission::archive_walk_limit(&refusal) => {
                let folder = path.to_owned();
                let data = data_dir.clone();
                let archive = tokio::task::spawn_blocking(move || {
                    crate::release_closure::installed_archive_component(data.as_deref(), &folder)
                })
                .await
                .map_err(|error| ElastosError::Io(std::io::Error::other(error)))?
                .map_err(|error| ElastosError::InvalidManifest(format!("{refusal}: {error:#}")))?;
                return Ok(Some(FolderStart {
                    manifest: archive.manifest.clone(),
                    manifest_bytes: archive.manifest_bytes.clone(),
                    budget: bundle_admission::BUNDLE_WALK_BUDGET,
                    entrypoint: archive.entrypoint.clone(),
                    cid: FolderIdentity::Archive(Box::new(archive)),
                    data_dir,
                }));
            }
            Err(refusal) => {
                return Err(ElastosError::InvalidManifest(format!(
                    "Folder {} is not a bundle a folder start accepts: {}",
                    path.display(),
                    refusal
                )));
            }
        };
        let cid = match expected_cid {
            Some(expected) => walked
                .admitted_cid(expected)
                .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?,
            None => walked.bundle.cid(),
        };
        let bundle = &walked.bundle;
        after_walk(bundle);
        let manifest_bytes = bundle.entry("capsule.json").ok_or_else(|| {
            ElastosError::InvalidManifest(format!("capsule.json not found in {}", path.display()))
        })?;
        let manifest = bundle_admission::ordinary_manifest(manifest_bytes).map_err(|e| {
            ElastosError::InvalidManifest(format!("Failed to parse capsule.json: {}", e))
        })?;
        manifest.validate().map_err(ElastosError::InvalidManifest)?;
        if !manifest.is_component_capsule() {
            return Err(ElastosError::InvalidManifest(format!(
                "Capsule '{}' changed while its folder was walked: its manifest is no longer a component manifest",
                manifest.name
            )));
        }
        let entrypoint = bundle.entry(&manifest.entrypoint).ok_or_else(|| {
            ElastosError::InvalidManifest(format!(
                "Capsule '{}' entrypoint '{}' is not a file of its bundle",
                manifest.name, manifest.entrypoint
            ))
        })?;
        Ok(Some(FolderStart {
            manifest,
            manifest_bytes: manifest_bytes.to_vec(),
            #[cfg(unix)]
            budget: bundle_admission::BUNDLE_WALK_BUDGET,
            entrypoint: entrypoint.to_vec(),
            cid: FolderIdentity::Walk {
                cid,
                walked: Box::new(walked),
            },
            data_dir,
        }))
    }

    /// The slot signer when a by-CID slot admitted this folder walk, or
    /// `None` when this Home's install record already holds the walk CID.
    /// A folder that neither record accepts is refused.
    async fn accept_folder_start(
        &self,
        path: &Path,
        manifest: &CapsuleManifest,
        cid: &LabCid,
        data_dir: Option<&Path>,
    ) -> Result<FolderProof> {
        let recorded = data_dir
            .and_then(|data_dir| crate::setup::recorded_install_cid(data_dir, path))
            .is_some_and(|recorded| recorded == cid.to_string());
        let accepted = match data_dir {
            _ if recorded => None,
            Some(data_dir) => self
                .by_cid_slot_accepts(data_dir, cid)
                .await
                .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?,
            None => None,
        };
        if accepted.is_none() && !recorded {
            return Err(ElastosError::InvalidManifest(format!(
                "Capsule '{}' is not installed: its folder walk CID {} is not a by-CID bundle this Home accepted and no install recorded it",
                manifest.name, cid
            )));
        }
        #[cfg(unix)]
        {
            Ok(match accepted {
                Some(signer) => FolderProof::SignedSlot(*cid, signer),
                None => FolderProof::Recorded(*cid),
            })
        }
        #[cfg(not(unix))]
        Ok(accepted)
    }

    /// The signer of the by-CID slot for `cid`, when the Home at `data_dir`
    /// holds that slot, its bytes recompute to `cid`, and its signature
    /// passes this Home's check.
    async fn by_cid_slot_accepts(
        &self,
        data_dir: &Path,
        cid: &LabCid,
    ) -> std::result::Result<Option<String>, BundleRefusal> {
        let store_dir = shared_home_bundle_and_trust_dir(data_dir);
        let slot = bundle_admission::bundle_slot(&store_dir, cid);
        let Ok(bundle) = checked_bundle_within(&slot, bundle_admission::BUNDLE_WALK_BUDGET) else {
            return Ok(None);
        };
        if bundle.cid() != *cid {
            return Ok(None);
        }
        let verifier = self.trust_now().await;
        let Ok(accepted) = bundle_admission::check_bundle_signature(
            &bundle_admission::bundle_signature_path(&store_dir, cid),
            cid,
            &verifier,
        ) else {
            return Ok(None);
        };
        let set = load_revocations(&self.revocation_trust_dir(Some(data_dir))?)?;
        bundle_admission::check_bundle_not_revoked(&set, cid, &accepted.signer_did)?;
        // The slot and the capsule can have different trusted signers.
        bundle_admission::admit_module_record(&bundle, &accepted.signer_did)?;
        Ok(Some(accepted.signer_did))
    }

    /// Start the bundle that the Home at `data_dir` holds under the name
    /// `cid`, and return who signed it.
    ///
    /// The bundle is a program, and it is what starts; or it is content, and
    /// then what starts is the one program of the page that content pins:
    /// content pins exactly its viewer, a page, and a page pins exactly its
    /// program, the core. While the core runs, the content's files, as this
    /// start's walk read them, are its to read under the launch name
    /// (`elastos://launch/content/`), if its manifest asks for that name;
    /// the bridge answers those reads itself and the store is not read
    /// again. What it writes for the launch, under `elastos://launch/output/`,
    /// is kept in the launch's memory and goes with it. The content and the
    /// page get no instance, and the
    /// handle returned is the core's. A page is not started by its own CID.
    /// Under a program only programs may be pinned.
    ///
    /// Nothing in the store is trusted. The slot is walked again under the
    /// staging limits and must recompute to `cid`; the signature file that is
    /// beside it now must pass the one signature check again, and its signer
    /// is the one returned; the manifest must be one a start by CID takes;
    /// and the component that is compiled is the bytes the walk of its
    /// bundle read, never a second read of the file. A missing slot is a
    /// refusal: nothing is fetched.
    ///
    /// What starts may ask for no more than its own signed manifest asks
    /// for. Its ceiling is filled like every capsule's, from the one bounds
    /// function, and for a manifest this start admits that is its `asks`
    /// and nothing else. A manifest without asks gives an empty ceiling,
    /// and that capsule is also loaded sealed: the component provider
    /// refuses its every call to the bridge before any handler sees it. A
    /// manifest with asks is loaded unsealed, so that it can ask; the asks
    /// grant nothing, and the bridge refuses whatever is beyond them.
    ///
    /// A manifest's requirements must each pin a bundle by CID, and every
    /// pinned bundle, and every bundle those pin, must be in the store and
    /// pass the same checks, under its own signature and inside the one
    /// walk budget they all share, before anything starts. A pinned bundle
    /// is checked and nothing more, the core under content aside: it is not
    /// started, and the capsule that starts gets no way to reach it or its
    /// bytes. A bundle that two pins
    /// reach is checked and counted once. Who is trusted is read once for
    /// the whole start.
    pub async fn run_by_bundle(
        &self,
        data_dir: &Path,
        cid: &str,
        args: Vec<String>,
        principal_id: Option<String>,
    ) -> std::result::Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
        let budget = bundle_admission::BUNDLE_WALK_BUDGET;
        self.run_by_bundle_observed(data_dir, cid, args, principal_id, budget, |_| {})
            .await
    }

    /// [`Runtime::run_by_bundle`] under `budget`, telling `after_walk` each
    /// time the one walk of a bundle's slot is done, with that bundle's CID.
    /// Tests change the slot at that moment, as another process could, and
    /// give a budget small enough to reach.
    pub(crate) async fn run_by_bundle_observed(
        &self,
        data_dir: &Path,
        cid: &str,
        args: Vec<String>,
        principal_id: Option<String>,
        budget: Budget,
        after_walk: impl FnMut(&LabCid),
    ) -> std::result::Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
        let started = self.start_by_bundle(data_dir, cid, args, principal_id, budget, after_walk);
        started
            .await
            .map(|started| (started.handle, started.accepted))
    }

    /// Admit an installed app without starting it. Its component must match the
    /// contract a start needs, so an update cannot replace a working app with
    /// one that never opens.
    pub(crate) async fn admit_app_install(
        &self,
        data_dir: &Path,
        cid: &str,
    ) -> std::result::Result<AdmittedApp, BundleRefusal> {
        let budget = bundle_admission::BUNDLE_WALK_BUDGET;
        let root = self
            .admit_bundle_closure(data_dir, cid, budget, false, |_| {})
            .await?;
        if !root.starts.manifest().uses_bounded_bus() {
            return Err(BundleRefusal::NotAComponent(
                "App installation requires Bus v2".into(),
            ));
        }
        let mut starts = root.starts;
        let parts = starts.take_parts();
        let (manifest, bytes) = starts.into_component();
        self.check_admitted_app(&root.accepted.signer_did, bytes, &manifest, parts, false)
            .await?;
        Ok(AdmittedApp {
            members: root.members,
            manifest,
            signatures: root.signatures,
        })
    }

    /// The same admission for an app that is not on this Home yet, before any
    /// of it is stored. Buy checks the bundle with `unbought`. Install repeats
    /// those checks and verifies the pass before trying the app in a worker.
    pub(crate) async fn admit_app_offer(
        &self,
        data_dir: &Path,
        signature: &Path,
        bundle: &CheckedBundle,
        report: &elastos_bundle_identity::WalkReport,
        unbought: bool,
    ) -> std::result::Result<(), BundleRefusal> {
        let budget = crate::stage_cmd::STAGING_BUNDLE_WALK_BUDGET;
        let (accepted, _) = self
            .admit_staged_bundle(signature, bundle, report, budget, data_dir)
            .await?;
        let app = bundle_admission::admit_bundle_manifest(bundle)?;
        let parts = bundle_admission::admit_module_record(bundle, &accepted.signer_did)?;
        let (did, manifest) = (&accepted.signer_did, &app.manifest);
        self.check_admitted_app(did, app.component, manifest, parts, unbought)
            .await
    }

    /// What an app still has to show once it and all it pins are admitted, for
    /// every way in. The last of it opens the app once in a worker, together
    /// with its parts as a launch does, so nothing is compiled before the rest
    /// has passed.
    async fn check_admitted_app(
        &self,
        signer_did: &str,
        bytes: Vec<u8>,
        manifest: &CapsuleManifest,
        parts: Option<ModuleBundle>,
        unbought: bool,
    ) -> std::result::Result<(), BundleRefusal> {
        match self.installer.get() {
            _ if unbought => {}
            Some(person) => {
                let held = self.check_pass(manifest, Some(person.as_str())).await;
                held.map_err(bundle_access_refusal)?;
            }
            None => crate::app_install::refuse_paid(manifest)?,
        }
        crate::app_data::check_asks(signer_did, manifest)?;
        crate::component::validate_component_imports_for_manifest(&bytes, manifest)
            .map_err(BundleRefusal::NotAComponent)?;
        let component = self.component_provider.clone().ok_or_else(|| {
            BundleRefusal::StartFailed("No component compute provider is configured".into())
        })?;
        if unbought {
            return Ok(());
        }
        component
            .check_startable(bytes, manifest.clone(), parts)
            .await
            .map_err(|error| match &error {
                ElastosError::Unavailable(_) => BundleRefusal::NotTried(error.to_string()),
                _ if start_ended_by_stop(&error) => BundleRefusal::NotTried(error.to_string()),
                _ => BundleRefusal::StartFailed(error.to_string()),
            })
    }

    /// Walk and admit `cid` and every bundle it pins, under one reading of
    /// trust and one shared walk budget. When `allow_content` is false, only a
    /// `BundleKind::Program` root is admitted.
    async fn admit_bundle_closure(
        &self,
        data_dir: &Path,
        cid: &str,
        budget: Budget,
        allow_content: bool,
        mut after_walk: impl FnMut(&LabCid),
    ) -> std::result::Result<AdmittedClosure, BundleRefusal> {
        let asked: LabCid = cid
            .parse()
            .map_err(|_| BundleRefusal::CidFormInvalid(cid.to_string()))?;
        let store_dir = shared_home_bundle_and_trust_dir(data_dir);
        let data_dir = store_dir.as_path();
        #[cfg(unix)]
        let release = crate::setup::installed_launch_release_pins(data_dir)
            .map_err(bundle_admission::stage_release_refusal)?;
        #[cfg(not(unix))]
        let release: Option<Arc<ReleasePins>> = {
            // This host cannot check a release, so a Home that has one refuses.
            bundle_admission::non_unix_installed_release_blocks_stage(data_dir)?;
            None
        };
        // One start spends one budget over its whole closure. Every listed
        // entry, a file or a folder, and the file bytes come off what the
        // next bundle may take.
        let mut left = budget;
        // Who is trusted is read once, here. That one reading judges the
        // bundle asked for and every bundle pinned below it, and it is held
        // until the last of them is judged: trust cannot change between two
        // bundles of one start. It is let go before anything is loaded.
        // Revoke boundary: revoking a publisher applies to every admission
        // that starts after the atomic `config.toml` replace; a start that
        // already took its reading here asks again before its app runs. The
        // revoke stops what runs already.
        let trust = self.trust_now().await;
        let revocations = load_revocations(&self.revocation_trust_dir(Some(data_dir))?)?;
        let view = (&*trust, &revocations);
        let ctx = (view, release.as_deref());
        let mut walk = (&mut left, &mut after_walk);
        let (mut admitted, accepted) =
            self.admit_closure_member(data_dir, &asked, None, ctx, &mut walk)?;
        let accepted = accepted.ok_or(BundleRefusal::SignatureNotAccepted)?;
        // What may sit below the bundle asked for follows from what it is. A
        // program pins programs. Content pins exactly one bundle, its
        // viewer, which must be a page. A page is reached through the
        // content that pins it and is not started by its own CID.
        let below_root = match (admitted.kind(), admitted.pins().len()) {
            (BundleKind::Program, _) => BundleKind::Program,
            (BundleKind::Content, 1) if allow_content => BundleKind::Page,
            (BundleKind::Content, pins) if allow_content => {
                return Err(BundleRefusal::ContentRequiresInvalid(pins))
            }
            (BundleKind::Content, _) => {
                return Err(bundle_admission::misplaced(BundleKind::Content, None))
            }
            (BundleKind::Provider, _) => {
                return Err(bundle_admission::misplaced(BundleKind::Provider, None))
            }
            (BundleKind::CarrierLibrary, _) => {
                return Err(bundle_admission::misplaced(
                    BundleKind::CarrierLibrary,
                    None,
                ))
            }
            (BundleKind::Page, _) => {
                return Err(bundle_admission::misplaced(BundleKind::Page, None))
            }
        };
        // What the root answers to, everything it pins answers to.
        #[cfg(unix)]
        let ctx = {
            let (signer, name) = (&accepted.signer_did, &admitted.manifest().name);
            let release = bundle_admission::release_for_app(ctx.1, view.0, signer, name);
            (view, release)
        };
        // For content, what its program may read while it runs: the files
        // this walk has just read, held for the launch. A content whose
        // listing would be too long to serve is refused here, before
        // anything it pins is read.
        let launch = match admitted.kind() {
            BundleKind::Content => {
                let content = LaunchContent::new(admitted.take_files());
                Some(Arc::new(
                    content.map_err(BundleRefusal::ContentListingTooLong)?,
                ))
            }
            BundleKind::Program
            | BundleKind::Page
            | BundleKind::Provider
            | BundleKind::CarrierLibrary => None,
        };
        let content_name = launch.as_ref().map(|_| admitted.manifest().name.clone());
        let root_pin = admitted.cid().to_string();
        let mut members = vec![(root_pin.clone(), accepted.signer_did.clone())];
        let mut signatures = vec![(root_pin.clone(), accepted.clone())];
        let root_name = admitted.manifest().name.clone();
        let pins = admitted.take_pins();
        let child = (below_root, false);
        let root_pins = pins
            .into_iter()
            .map(|(name, pin)| (name, pin, child))
            .collect();
        // The page a content pins, by its name: the one the launch is for.
        let mut kept_page = None;
        // What starts: the program asked for or, under content, the core.
        let mut starts = (admitted.kind() == BundleKind::Program).then_some(admitted);
        // Depth, cycles and the member cap are the install's judge. This
        // start only admits each pin and holds it to the kind its place allows.
        let mut admit_pin = |_, name: &str, pin: &str, (expected, core): (BundleKind, bool)| {
            let pinned = pin
                .parse::<LabCid>()
                .map_err(|_| BundleRefusal::CidFormInvalid(pin.to_string()))?;
            let (mut member, signature) =
                self.admit_closure_member(data_dir, &pinned, Some(name), ctx, &mut walk)?;
            members.push((pinned.to_string(), member.signer().to_owned()));
            // A child the release names has a signed record and no signature file.
            signatures.extend(signature.map(|signature| (pinned.to_string(), signature)));
            if member.manifest().name != name {
                return Err(BundleRefusal::RequirementMismatch(
                    member.manifest().name.clone(),
                ));
            }
            if member.kind() != expected {
                let found = member.kind();
                return Err(match core {
                    true => BundleRefusal::ViewerCoreInvalid(format!(
                        "the viewer pins {}, not a program",
                        bundle_admission::kind_word(found)
                    )),
                    false => bundle_admission::misplaced(found, Some(expected)),
                });
            }
            let pins = member.take_pins();
            let page = member.kind() == BundleKind::Page;
            if page {
                kept_page = Some(crate::page_launch::Page {
                    name: member.manifest().name.clone(),
                    entrypoint: member.manifest().entrypoint.clone(),
                    files: member.take_files(),
                });
            }
            if page && pins.len() != 1 {
                return Err(BundleRefusal::ViewerCoreInvalid(format!(
                    "the viewer pins {} bundles, not its one program",
                    pins.len()
                )));
            }
            let next = (BundleKind::Program, page);
            if core {
                starts = Some(member);
            } else {
                // Only the program that starts reaches the launch gate.
                member.check_paid_dependency()?;
            }
            Ok(pins
                .into_iter()
                .map(|(name, pin)| (name, pin, next))
                .collect())
        };
        bundle_admission::judge_closure(
            &root_pin,
            &root_name,
            root_pins,
            (BundleKind::Program, false),
            &mut admit_pin,
        )?;
        drop(trust);

        let Some(starts) = starts else {
            return Err(BundleRefusal::ViewerCoreInvalid(
                "no program was found under the viewer".to_string(),
            ));
        };
        Ok(AdmittedClosure {
            members: members.into(),
            signatures,
            starts,
            accepted,
            launch,
            page: kept_page,
            content_name,
        })
    }

    /// The start by CID itself. Besides what [`Runtime::run_by_bundle_observed`]
    /// returns, a start of content gives back its launch (the content's files,
    /// their listing and what the program wrote) and the name of the page the
    /// content pins, for a caller that keeps the launch for that page.
    pub(crate) async fn start_by_bundle(
        &self,
        data_dir: &Path,
        cid: &str,
        args: Vec<String>,
        principal_id: Option<String>,
        budget: Budget,
        after_walk: impl FnMut(&LabCid),
    ) -> std::result::Result<crate::page_launch::Started, BundleRefusal> {
        // A start by CID names no stored agent, so an agent's own principal
        // is refused here before the walk begins.
        crate::agent_admission::refuse_unadmitted_agent_principal(principal_id.as_deref())
            .map_err(|err| BundleRefusal::StartFailed(err.to_string()))?;
        self.refuse_locked_bundle()?;
        let AdmittedClosure {
            starts,
            accepted,
            launch,
            page: kept_page,
            content_name,
            members,
            ..
        } = self
            .admit_bundle_closure(data_dir, cid, budget, true, after_walk)
            .await?;

        let failed = |error: ElastosError| BundleRefusal::StartFailed(error.to_string());
        let Some(component) = self.component_provider.clone() else {
            return Err(BundleRefusal::StartFailed(
                "No component compute provider is configured".to_string(),
            ));
        };
        // Whose app this is follows from who signed the program that runs. Under
        // content that is not who signed the content, which only names it.
        let program = starts.cid().to_string();
        let signed = members.iter().find(|(cid, _)| *cid == program);
        let program_signer = match signed {
            Some((_, signer)) => signer.clone(),
            None => {
                return Err(BundleRefusal::StartFailed(
                    "the program was not admitted".to_string(),
                ))
            }
        };
        // The seal follows the asks. A capsule whose manifest asks for
        // nothing is loaded sealed: the provider refuses its calls to the
        // bridge itself, so no handler sees one, whoever installed it. One
        // with asks is loaded unsealed, because it must be able to ask. Its
        // ceiling is filled where every capsule's is, by the shared end
        // below from the one bounds function; for a manifest this start
        // admits that is the asks and nothing else, because `asks` is the
        // one field on the key list that function reads.
        // A v2 component is a Home resident: it stays up after its start
        // returns, and a bounded start by CID gives a resident no lifecycle.
        // So it is refused here, by name, before anything is loaded: asked for
        // by its own CID or as the core under a page alike.
        let resident = |it: &VerifiedBundle| it.manifest().uses_bounded_bus();
        // A paid app is always such a resident, so this refuses it too.
        if resident(&starts) {
            return Err(BundleRefusal::StartFailed(BOUNDED_V2_REFUSAL.to_string()));
        }
        let (manifest, bytes) = starts.into_component();
        let loaded = match manifest.asks.is_empty() {
            true => component.load_admitted_sealed(bytes, manifest).await,
            false => component.load_admitted(bytes, manifest).await,
        };
        let mut handle = loaded.map_err(failed)?;
        // The launch's content is the program's to read from before it
        // starts until the start is over, kept under the program's own
        // capsule id. "Over" is when the start returns, and also when it is
        // cancelled: the program may run on in its own thread after that,
        // and from then on it reads nothing of the content.
        let held = launch
            .clone()
            .map(|launch| LaunchHeld::new(&self.launch_contents, &handle.id.0, launch));
        self.hold_bundle_app(&handle, &program_signer);
        let started = Box::pin(self.start_loaded(
            component,
            &mut handle,
            args,
            principal_id,
            None,
            LaunchMode::Bounded(members, Some(data_dir.to_path_buf())),
        ));
        let started = started.await;
        forget_bundle_app(&self.bundle_apps, &handle.id);
        drop(held);
        started?;
        // What the app wrote stays here when Home locked while it ran.
        self.refuse_locked_bundle()?;
        Ok(crate::page_launch::Started {
            handle,
            accepted,
            launch,
            page: kept_page,
            content_name,
        })
    }

    /// Start a staged Bus v2 resident program by its CID for a verified human
    /// principal.
    ///
    /// Admits only a signed `BundleKind::Program` that names its interface
    /// packages, checks its full pinned closure under one reading of
    /// trust and the shared walk budget, refuses names reserved by the Home's
    /// first-party and installed components, and loads it unsealed so `ui::present`
    /// works while `hold_launch_context` enforces `manifest.asks`, and runs it
    /// detached.
    pub async fn start_resident_by_bundle(
        &self,
        data_dir: &Path,
        cid: &str,
        principal: Option<BridgePrincipal>,
    ) -> std::result::Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
        self.start_home_app(data_dir, cid, principal, None).await
    }

    pub(crate) async fn start_home_app(
        &self,
        data_dir: &Path,
        cid: &str,
        principal: Option<BridgePrincipal>,
        selector: Option<LaunchSelector>,
    ) -> std::result::Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
        let principal = BundleLaunch {
            principal,
            selector,
        };
        let budget = bundle_admission::BUNDLE_WALK_BUDGET;
        self.start_resident_by_bundle_observed(data_dir, cid, principal, budget, |_| {})
            .await
    }

    pub(crate) async fn start_resident_by_bundle_observed(
        &self,
        data_dir: &Path,
        cid: &str,
        principal: impl Into<BundleLaunch>,
        budget: Budget,
        after_walk: impl FnMut(&LabCid),
    ) -> std::result::Result<(CapsuleHandle, AcceptedSignature), BundleRefusal> {
        let BundleLaunch {
            principal,
            selector,
        } = principal.into();
        let Some(principal) = principal else {
            return Err(BundleRefusal::StartFailed(
                "a resident bundle start requires a verified human principal".to_string(),
            ));
        };
        let principal_id = principal.principal_str();
        if crate::auth::validate_agent_id(principal_id).is_ok() {
            return Err(BundleRefusal::StartFailed(format!(
                "{}: {principal_id}",
                crate::agent_admission::UNADMITTED_AGENT_PRINCIPAL
            )));
        }
        if !is_human_principal_id(principal_id) {
            return Err(BundleRefusal::StartFailed(
                "a resident bundle start requires a verified human principal".to_string(),
            ));
        }
        self.refuse_locked_bundle()?;
        let AdmittedClosure {
            mut starts,
            accepted,
            members,
            ..
        } = self
            .admit_bundle_closure(data_dir, cid, budget, false, after_walk)
            .await?;
        // Judge the same admitted manifest that will be loaded, after the
        // closure has spent its one shared walk budget and passed trust.
        let shared_dir = shared_home_bundle_and_trust_dir(data_dir);
        let installed =
            crate::api::capsule_inventory::installed_external_component_names(&shared_dir)
                .ok_or_else(|| {
                    BundleRefusal::StartFailed("installed component inventory unavailable".into())
                })?;
        let name = &starts.manifest().name;
        if installed.iter().any(|part| part.eq_ignore_ascii_case(name)) {
            return Err(BundleRefusal::ResidentNameReserved);
        }
        if reserved_resident_name(name) || installed.contains(name) {
            return Err(BundleRefusal::ResidentNameReserved);
        }
        // Every start of a bundle passes here. An installed app opens only in
        // its active version, so an update the owner declined or has not
        // approved, or an older version, stays closed. A bundle that was
        // staged and never installed is the developer path, and it still opens.
        let active = crate::app_install::active_app(&shared_dir, &accepted.signer_did, name)
            .map_err(|error| {
                tracing::warn!(%error, "Could not read the installed apps");
                BundleRefusal::StartFailed("installed app list unavailable".into())
            })?;
        let listed = active.as_ref().map(|(_, number)| *number);
        let cid = starts.cid().to_string();
        refuse_anothers_files(&shared_dir, &members)?;
        if active.is_some_and(|(active, _)| active != cid) {
            return Err(BundleRefusal::NotActiveVersion);
        }
        let bus_contract = starts.bus_contract();
        if !starts.manifest().uses_bounded_bus() {
            return Err(BundleRefusal::NotAComponent(format!(
                "a resident bundle start needs the interfaces of the app in wit_interfaces, got bus_contract {bus_contract:?}"
            )));
        }
        // A catalogue app has one run per person. Both a new window and
        // a return to that run give the app just the start object.
        let message = match selector {
            None => None,
            Some(LaunchSelector::Start(start) | LaunchSelector::OpenRun { start, .. })
                if listed.is_some() && crate::app_screens::is_start_value(&start) =>
            {
                Some(start.to_string().into_bytes())
            }
            Some(_) => return Err(BundleRefusal::StartFailed("invalid launch selector".into())),
        };
        let failed = |error: ElastosError| BundleRefusal::StartFailed(error.to_string());
        let Some(component) = self.component_provider.clone() else {
            return Err(BundleRefusal::StartFailed(
                "No component compute provider is configured".to_string(),
            ));
        };
        let capsule_cid = starts.cid().to_string();
        let paid = self
            .enforce_capsule_access_gate(starts.manifest(), Some(&principal))
            .await
            .map_err(bundle_access_refusal)?;
        // An installed app that is opened again is the copy that runs, whatever
        // windows it declares: Home shows one copy of it. The turn is held
        // through registration, so two first openings cannot both start one.
        let _turn;
        if listed.is_some() {
            let turn = self.resident_turn_for_principal(principal.turn_key());
            _turn = turn.lock_owned().await;
            let app = crate::app_data::AppData::new(&accepted.signer_did, name);
            let app = Some((app, capsule_cid.clone()));
            let running =
                Box::pin(self.reuse_resident(name, app.as_ref(), &principal, Reuse::AnyWindows))
                    .await
                    .map_err(failed)?;
            let joined = running.filter(|info| self.join_opening(&info.id));
            if let Some(handle) = joined.and_then(|info| info.handle) {
                // Waiting for the turn took time. An update in between decides.
                self.recheck_active_app(&handle, &members, Some(data_dir), Some(listed))?;
                let delivery = match &message {
                    Some(message) => {
                        gets_a_start(&handle.id.0, &principal);
                        component
                            .deliver_launch_selector(&handle.id, principal_id, message.clone())
                            .await
                    }
                    None => Ok(()),
                };
                match delivery {
                    Ok(()) => {
                        let handle = self.unless_locked(handle).await;
                        return Ok((handle.map_err(|error| failed(error.into()))?, accepted));
                    }
                    Err(err) if selector_delivery_can_reopen(&err) => {
                        self.stop_capsule_with_reason(&handle.id.0, "replaced")
                            .await
                            .map_err(failed)?;
                    }
                    Err(err) => return Err(failed(err)),
                }
            }
        }
        let parts = starts.take_parts();
        let (manifest, bytes) = starts.into_component();
        if manifest.access.is_some() {
            crate::component::validate_component_imports_for_manifest(&bytes, &manifest)
                .map_err(BundleRefusal::NotAComponent)?;
        }
        let loaded = component.load_admitted(bytes, manifest).await;
        let mut handle = loaded.map_err(failed)?;
        let mut unstarted = Unstarted::new(Some(&component), &handle);
        if let Some(parts) = parts {
            let attached = component.set_module_bundle(&handle.id, parts).await;
            attached.map_err(failed)?;
        }
        self.bind_component_context(&handle, Some(capsule_cid), Some(data_dir), Some(&principal))
            .await
            .map_err(failed)?;
        if let Some(message) = message {
            component
                .deliver_launch_selector(&handle.id, principal_id, message)
                .await
                .map_err(failed)?;
        }
        self.hold_bundle_app(&handle, &accepted.signer_did);
        self.bind_paid_launch(&handle, paid).await;
        let mut principal = LaunchIdentity::from(principal);
        principal.running.publisher_did = Some(accepted.signer_did.clone());
        let started = Box::pin(self.start_loaded(
            component,
            &mut handle,
            Vec::new(),
            principal,
            None,
            LaunchMode::DetachedBundle(members, Some(data_dir.to_path_buf()), Some(listed)),
        ));
        if let Err(failure) = started.await {
            forget_bundle_app(&self.bundle_apps, &handle.id);
            return Err(failure.into());
        }
        unstarted.0 = None;
        if let Err(refusal) = self.refuse_locked_bundle() {
            self.stop_capsule_with_reason(&handle.id.0, "Home locked")
                .await
                .map_err(failed)?;
            return Err(refusal);
        }
        Ok((handle, accepted))
    }

    /// Writes the revocation for an ended activation whose first settle did
    /// not save, or for a selected id whose row is already gone. The
    /// activation stop is removed only after that write succeeds.
    async fn persist_unsettled_revocation(&self, id: &str, reason: &str) -> anyhow::Result<()> {
        let unlisted = {
            let stops = self
                .activation_stops
                .read()
                .unwrap_or_else(|err| err.into_inner());
            stops
                .get(id)
                .map(|stop| {
                    stop.unlisted
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .clone()
                })
                .unwrap_or_default()
        };
        let authority = self
            .instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        let guests = self.component_provider.as_ref();
        if unlisted.is_empty() {
            // No token was left off the list. A second settle that finds no
            // grant has nothing left to write.
            settle_instance_authority(
                authority.as_ref(),
                id,
                reason,
                guests.map(Arc::as_ref),
                None,
            )
            .await
            .map_err(|miss| anyhow::anyhow!(miss.detail))?;
        } else {
            // The request is already denied, so settle would find no grant and
            // report success without writing these ids. Write them, or stay
            // unsettled.
            let dir = authority
                .as_ref()
                .and_then(InstanceAuthority::revocation_dir)
                .ok_or_else(|| {
                    anyhow::anyhow!("revocation not saved: no pending list for the unlisted tokens")
                })?;
            crate::api::handlers::settle::save_unlisted_revocations(dir, &unlisted)
                .map_err(|error| anyhow::anyhow!("revocation not saved: {error}"))?;
        }
        let ended_at = {
            let mut capsules = self.running_capsules.write().await;
            capsules.get_mut(id).and_then(|info| {
                if info.ended_at.is_some() && !info.authority_settled {
                    info.authority_settled = true;
                    info.ended_at
                } else {
                    None
                }
            })
        };
        self.activation_stops
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(id);
        let Some(ended_at) = ended_at else {
            return Ok(());
        };
        RETENTION_SWEEPER.schedule(
            &self.running_capsules,
            id,
            ended_at,
            ended_at + ENDED_CAPSULE_RETENTION,
            &self.plan_book,
        );
        Ok(())
    }

    /// Stop each instance that holds a withdrawn bundle, or one of a publisher
    /// whom this Home does not trust any more, including any still waiting for
    /// its worker.
    /// An id selected while its revocation was unsaved is an error when the
    /// row has gone, until a later call saves that revocation.
    pub async fn stop_revoked_bundles(&self, data_dir: &Path) -> anyhow::Result<Vec<String>> {
        let dir = self.revocation_trust_dir(Some(data_dir))?;
        let set = load_revocations(&dir)?;
        // Trust is read before the list of what runs, so an app that comes on
        // the list meanwhile is judged as well.
        let trust = self.signature_verifier().await;
        let stands = |members: &BundleMembers| {
            check_members(members, &set).is_ok() && members_stand(&trust, &dir, members)
        };
        let mut ids = {
            let capsules = self.running_capsules.read().await;
            let stops = self
                .activation_stops
                .read()
                .unwrap_or_else(|err| err.into_inner());
            let mut ids = Vec::new();
            for row in capsules.values() {
                let Some(stop) = stops.get(&row.id) else {
                    continue;
                };
                if stands(&stop.members) {
                    continue;
                }
                let live = row.ended_at.is_none()
                    && matches!(row.status.as_str(), CAPSULE_STARTING | CAPSULE_RUNNING);
                if live || (row.ended_at.is_some() && !row.authority_settled) {
                    ids.push(row.id.clone());
                }
            }
            for (id, stop) in stops.iter() {
                if capsules.contains_key(id) {
                    continue;
                }
                if !stop.flag.requested.load(Ordering::Acquire) {
                    continue;
                }
                if stands(&stop.members) {
                    continue;
                }
                ids.push(id.clone());
            }
            ids
        };
        let mut unlisted: Vec<_> = self.unlisted_apps().values().cloned().collect();
        unlisted.retain(|(_, _, members)| !stands(members));
        drop(trust);
        ids.sort();
        // Each of them is asked to stop, whatever comes of the others.
        let without_row = self.stop_unlisted(unlisted).await;
        let stopped = self.stop_and_settle(ids, "revoked").await?;
        anyhow::ensure!(without_row, "an app of a revoked publisher did not stop");
        Ok(stopped)
    }

    /// Stop every running copy of one installation of a publisher's app, for
    /// every person, and end the rights each one held. Copies from before it
    /// stop too, also those opened by CID while the app was not installed. A
    /// copy of a later installation goes on running.
    pub async fn stop_installed_app(
        &self,
        publisher_did: &str,
        app_name: &str,
        install_number: u64,
    ) -> anyhow::Result<Vec<String>> {
        let mut ids: Vec<_> = {
            let capsules = self.running_capsules.read().await;
            let stops = self
                .activation_stops
                .read()
                .unwrap_or_else(|err| err.into_inner());
            capsules
                .values()
                .filter(|row| row.name == app_name)
                .filter(|row| row.ended_at.is_none() || !row.authority_settled)
                .filter(|row| {
                    stops.get(&row.id).is_some_and(|stop| {
                        let from = stop.install_number.get();
                        stop.members
                            .first()
                            .is_some_and(|(_, signer)| signer == publisher_did)
                            && from.is_none_or(|from| *from <= install_number)
                    })
                })
                .map(|row| row.id.clone())
                .collect()
        };
        ids.sort();
        self.stop_and_settle(ids, "removed").await
    }

    async fn stop_and_settle(&self, ids: Vec<String>, reason: &str) -> anyhow::Result<Vec<String>> {
        // Issue every stop before waiting out a slow worker. A failure on
        // one activation must still let the others finish their cleanup.
        let results = futures_util::future::join_all(
            ids.iter()
                .map(|id| self.stop_capsule_with_reason(id, reason)),
        )
        .await;
        let mut failure = None;
        for (id, result) in ids.iter().zip(results) {
            let persisted = match result {
                Ok(Some(row)) if row.ended_at.is_some() && row.authority_settled => Ok(()),
                Ok(Some(row)) if row.ended_at.is_some() => {
                    self.persist_unsettled_revocation(&row.id, reason).await
                }
                Ok(Some(_)) => Err(anyhow::anyhow!("{reason} capsule did not stop cleanly")),
                Ok(None) => self.persist_unsettled_revocation(id, reason).await,
                Err(error) => Err(error.into()),
            };
            if let Err(error) = persisted {
                if failure.is_none() {
                    failure = Some(error);
                }
            }
        }
        cap_orphan_stops(&self.running_capsules, &self.activation_stops).await;
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(ids)
    }

    /// The checks every bundle of a start by CID passes, the one asked for
    /// and each pinned one alike: locate the slot or release child for
    /// `cid`; one walk of it, inside what is `left` of the closure's budget;
    /// and then [`VerifiedBundle::check`], which builds the value this start
    /// keeps. That function requires the files to recompute to `cid`, accepts
    /// archive custody or the slot signature under `trust` (the start's one reading
    /// of who is trusted), and only then judges the manifest and a program's
    /// imports. Its fields are private to the module that defines the struct.
    /// Every listed entry and the file bytes come off `left`.
    ///
    /// The walk is not blind to the manifest: to name a bundle it parses
    /// and validates `capsule.json` with the Runtime's reader, before the
    /// CID and the signature are known to be right, and refuses what that
    /// reader refuses. It keeps the name, the role and the type from it and
    /// decides nothing else by it. The manifest that can start, and the
    /// pins that are followed, come from the judgement after the signature.
    fn admit_closure_member(
        &self,
        data_dir: &Path,
        asked: &LabCid,
        edge_name: Option<&str>,
        ctx: ClosureTrust<'_>,
        (left, after_walk): &mut (&mut Budget, &mut impl FnMut(&LabCid)),
    ) -> std::result::Result<(VerifiedBundle, Option<AcceptedSignature>), BundleRefusal> {
        use bundle_admission::verify_release_child;
        use futures_lite::future::block_on;
        let (view, pins) = ctx;
        let budget = **left;
        let child = match pins.zip(edge_name) {
            Some((p, name)) => Some(block_on(verify_release_child(p, name, budget, data_dir))?),
            None => None,
        };
        let slot_walk;
        let walked = if let Some(child) = &child {
            child.walked()
        } else {
            let slot = bundle_admission::locate_bundle_slot(data_dir, asked)?;
            slot_walk = bundle_admission::verify_bundle_closure(
                &slot,
                view.0,
                **left,
                None,
                bundle_admission::RequirementRelease::UnpinnedRefused,
            )?;
            &slot_walk
        };
        let report = &walked.report;
        after_walk(asked);
        let bytes = report.bytes;
        left.max_entries = left.max_entries.saturating_sub(report.entries);
        left.max_total_bytes = left.max_total_bytes.saturating_sub(bytes);
        let bundle = &walked.bundle;
        let child = child.as_ref();
        block_on(VerifiedBundle::check(
            bundle, asked, data_dir, ctx, child, budget,
        ))
    }

    /// Test only: whether who is trusted could be replaced at this moment.
    /// It cannot while a start by CID holds its one reading.
    #[cfg(test)]
    pub(crate) fn trust_can_change_now(&self) -> bool {
        self.signature_verifier.try_write().is_ok()
    }

    /// Test only: the paths of the content the capsule `id` may read right
    /// now as the program of a content launch.
    #[cfg(test)]
    pub(crate) fn launch_paths_of(&self, id: &str) -> Option<Vec<String>> {
        let launches = self.launch_contents.read().unwrap();
        launches.get(id).map(|launch| launch.paths())
    }

    /// Test only: the model-token ceilings the bridge holds right now, one
    /// entry per admitted instance. A missing id is not an admitted agent.
    #[cfg(test)]
    pub(crate) fn model_token_ceilings_held(&self) -> Vec<(String, u64)> {
        let ceilings = self
            .bridge_model_token_ceilings
            .read()
            .unwrap_or_else(|err| err.into_inner());
        let mut held: Vec<_> = ceilings
            .iter()
            .map(|(id, admission)| (id.clone(), admission.ceiling))
            .collect();
        held.sort();
        held
    }

    /// Whose app the bridge takes the capsule `id` for right now.
    pub(crate) fn bundle_app_of(&self, id: &str) -> Option<crate::app_data::AppData> {
        let apps = self.bundle_apps.read();
        apps.unwrap_or_else(|err| err.into_inner()).get(id).cloned()
    }

    /// Test only: the ceiling the bridge holds the capsule `id` to right now,
    /// each entry as it prints.
    #[cfg(test)]
    pub(crate) fn ceiling_of(&self, id: &str) -> Option<Vec<String>> {
        let ceilings = self.bridge_manifest_capabilities.read().unwrap();
        let ceiling = ceilings.get(id);
        ceiling.map(|ceiling| ceiling.iter().map(ToString::to_string).collect())
    }

    /// Test only: what an end left in this Runtime's own tables, by the name
    /// of each that still holds the instance's id. Empty is A12-R's "nothing
    /// remains": no manifest ceiling, model-token ceiling, launch content, stop
    /// request or app. The compute provider's activation entry and principal
    /// are its tables: `provider_entry_for_test` reads the entry, and the
    /// provider's own row proves `forget_instance` takes the principal away.
    #[cfg(test)]
    pub(crate) async fn context_left_for_test(&self, id: &str) -> Vec<&'static str> {
        let mut left = Vec::new();
        if table_holds(&self.bridge_manifest_capabilities, id) {
            left.push("manifest ceiling");
        }
        if table_holds(&self.bridge_model_token_ceilings, id) {
            left.push("model-token ceiling");
        }
        if table_holds(&self.launch_contents, id) {
            left.push("launch content");
        }
        if table_holds(&self.activation_stops, id) {
            left.push("stop request");
        }
        if self.bundle_app_of(id).is_some() {
            left.push("app");
        }
        left
    }

    /// Test only: whether the compute provider still holds an activation
    /// entry for this handle. `status` is the provider's own answer: an entry
    /// is a status, a forgotten one is not found.
    #[cfg(test)]
    pub(crate) async fn provider_entry_for_test(&self, handle: &CapsuleHandle) -> bool {
        match &self.component_provider {
            Some(component) => component.status(handle).await.is_ok(),
            None => false,
        }
    }

    /// Test only: the principal the compute provider holds for this handle's
    /// activation; `Some(None)` for an activation bound to no principal, `None`
    /// when it holds no binding.
    #[cfg(test)]
    pub(crate) async fn provider_principal_for_test(
        &self,
        handle: &CapsuleHandle,
    ) -> Option<Option<String>> {
        match &self.component_provider {
            Some(component) => component.bridge_principal(&handle.id).await,
            None => None,
        }
    }

    /// Test only: the manifest ceilings, so a planted session can copy the
    /// live run's ceiling. The copy itself lives with the storage rows.
    #[cfg(test)]
    pub(crate) fn manifest_ceilings_for_test(
        &self,
    ) -> Arc<StdRwLock<HashMap<String, Vec<AuthorityBound>>>> {
        Arc::clone(&self.bridge_manifest_capabilities)
    }

    /// Test only: the tables the installed bridge host call reads for a call
    /// from `id`, as it reads them: the manifest ceiling, the launch content,
    /// the model-token ceiling and the stop request. A row builds the context
    /// from these, so a late call is judged by exactly what the end left.
    #[cfg(test)]
    pub(crate) fn bridge_tables_for_test(&self, id: &str) -> BridgeTables {
        let manifest_capabilities = self
            .manifest_ceilings_for_test()
            .read()
            .ok()
            .and_then(|guard| guard.get(id).cloned())
            .unwrap_or_default();
        let launch = self
            .launch_contents
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(id)
            .cloned();
        let model_token_ceiling = self
            .bridge_model_token_ceilings
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(id)
            .map(|admission| admission.ceiling);
        let stop = self
            .activation_stops
            .read()
            .unwrap_or_else(|it| it.into_inner())
            .get(id)
            .map(|stop| stop.flag.clone());
        BridgeTables {
            principal_did: self.bridge_principal_did(id),
            manifest_capabilities,
            launch,
            model_token_ceiling,
            stop,
        }
    }

    /// Tells the app this computer's identity and, once allowed, the person's.
    /// A Runtime that Home started has a key of its own; it answers with the
    /// identity Home gave it. A launch creates no identity.
    async fn bind_component_context(
        &self,
        handle: &CapsuleHandle,
        cid: Option<String>,
        data_dir: Option<&Path>,
        principal: Option<&BridgePrincipal>,
    ) -> Result<()> {
        let home = self
            .instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|authority| authority.data_dir.clone());
        let homes = crate::api::gateway::identity_home_gave();
        #[cfg(unix)]
        let device = match data_dir.or(home.as_deref()) {
            _ if homes.is_some() => Ok(homes),
            Some(data_dir) => {
                // A paid guest verifies the proof against this same Home identity.
                let data_dir = if handle.manifest.access.is_some() {
                    shared_home_bundle_and_trust_dir(data_dir)
                } else {
                    data_dir.to_path_buf()
                };
                tokio::task::spawn_blocking(move || {
                    elastos_identity::store::load_optional_existing_did(&data_dir)
                })
                .await
                .map_err(|err| ElastosError::Compute(err.to_string()))
                .and_then(|result| result.map_err(|err| ElastosError::Compute(err.to_string())))
            }
            None => Ok(None),
        };
        #[cfg(not(unix))]
        let device = {
            let _ = (data_dir, home);
            Ok::<Option<String>, ElastosError>(homes)
        };
        if let Some(component) = &self.component_provider {
            let did = principal.and_then(BridgePrincipal::public_did);
            let agent = principal
                .is_some_and(|who| crate::auth::validate_agent_id(who.principal_str()).is_ok());
            let id = &handle.id;
            if let Err(err) = match device {
                Ok(device) => {
                    component
                        .set_launch_context(id, cid, device, did, agent)
                        .await
                }
                Err(err) => Err(err),
            } {
                component.stop(handle).await?;
                return Err(err);
            }
        }
        Ok(())
    }

    async fn live_documents(&self, principal: &str) -> Vec<RunningCapsuleInfo> {
        self.live_residents_matching("documents", |id| id == principal)
            .await
    }

    async fn live_residents_matching<F>(
        &self,
        name: &str,
        matches_principal: F,
    ) -> Vec<RunningCapsuleInfo>
    where
        F: Fn(&str) -> bool,
    {
        self.list_capsules()
            .await
            .into_iter()
            .filter(|capsule| {
                capsule.name == name
                    && capsule.principal.as_deref().is_some_and(&matches_principal)
                    && capsule.ended_at.is_none()
                    && matches!(capsule.status.as_str(), "starting" | "running")
            })
            .collect()
    }

    async fn stop_documents_residents(&self, principal: &str) -> Result<()> {
        let live = self.live_documents(principal).await;
        for info in live {
            self.stop_capsule_with_reason(&info.id, "replaced").await?;
        }
        Ok(())
    }

    /// The turn this person's resident opens share. A turn that only the map
    /// still holds is dropped, except the principal being asked for.
    fn resident_turn_for_principal(&self, key: [u8; 32]) -> LaunchTurn {
        let mut turns = self
            .resident_turns
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        turns.retain(|id, turn| *id == key || Arc::strong_count(turn) > 1);
        turns
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// The turn for this person's Documents opens, when this start is one.
    /// Other capsules do not take it. The caller holds it across replacement
    /// and registration, then drops it. A start without a file holds this turn
    /// already, from before it looked for a running one.
    fn documents_resident_turn(
        &self,
        handle: &CapsuleHandle,
        principal: Option<&str>,
    ) -> Option<LaunchTurn> {
        if handle.manifest.name != "documents" || !handle.manifest.uses_bounded_bus() {
            return None;
        }
        let principal = principal?;
        Some(self.resident_turn_for_principal(BridgePrincipal::turn_key_for_id(principal)))
    }

    /// A document open replaces every live Documents resident for this person.
    /// The activation being started is not registered yet, so it is not stopped.
    async fn replace_documents_resident(
        &self,
        handle: &CapsuleHandle,
        principal: Option<&str>,
    ) -> Result<()> {
        if handle.manifest.name != "documents" || !handle.manifest.uses_bounded_bus() {
            return Ok(());
        }
        let Some(component) = &self.component_provider else {
            return Ok(());
        };
        if component.launch_document(&handle.id).await.is_none() {
            return Ok(());
        }
        let Some(principal) = principal else {
            return Ok(());
        };
        self.stop_documents_residents(principal).await
    }

    /// The turn one person's opens of one signed app share. Two versions of an
    /// app write the same saved data, so only one of them may run.
    fn app_version_turn(
        &self,
        handle: &CapsuleHandle,
        principal: Option<&str>,
        members: &[(String, String)],
    ) -> Option<LaunchTurn> {
        let (_, signer) = members.first()?;
        let app = serde_json::json!(["app-version", principal?, signer, handle.manifest.name]);
        Some(self.resident_turn_for_principal(BridgePrincipal::turn_key_for_id(&app.to_string())))
    }

    /// Stop another version of this app before this one starts, so a stale copy
    /// cannot save over newer data. The caller holds the app's turn. The start
    /// is refused while the other version has not ended.
    async fn replace_other_app_version(
        &self,
        handle: &CapsuleHandle,
        principal: Option<&str>,
        members: &[(String, String)],
    ) -> Result<()> {
        let (Some((cid, signer)), Some(principal)) = (members.first(), principal) else {
            return Ok(());
        };
        let live = self
            .live_residents_matching(&handle.manifest.name, |id| id == principal)
            .await;
        for info in live {
            let other = self
                .activation_stops
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .get(&info.id)
                .and_then(|stop| stop.members.first().cloned())
                .is_some_and(|(old, publisher)| publisher == *signer && old != *cid);
            if !other {
                continue;
            }
            let ended = self.stop_capsule_with_reason(&info.id, "replaced").await?;
            if ended.is_some_and(|row| row.ended_at.is_none()) {
                return Err(ElastosError::Compute(
                    say!("server.the_other_version_of_this_app_is_still").into(),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn activation_is_stopping(&self, id: &str) -> bool {
        self.activation_stops
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .get(id)
            .is_some_and(|stop| stop.is_stopping())
    }

    /// A resident that is still starting or running, and whose stop is neither
    /// open nor committed. An ended row stays listed for retention, so a
    /// launch must not treat that row as live.
    async fn live_unstopping_capsule(&self, id: &str) -> Option<RunningCapsuleInfo> {
        if let Some(component) = &self.component_provider {
            component.reap_joined_residents().await;
        }
        let (info, removed, stopping) = {
            let mut capsules = self.running_capsules.write().await;
            let removed = prune_ended(&mut capsules, std::time::Instant::now());
            let info = capsules.get(id).cloned();
            let stopping = self
                .activation_stops
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .get(id)
                .is_some_and(|stop| stop.is_stopping());
            (info, removed, stopping)
        };
        self.purge_unknown_sessions(&removed);
        info.filter(|info| {
            info.ended_at.is_none()
                && matches!(info.status.as_str(), CAPSULE_STARTING | CAPSULE_RUNNING)
                && !stopping
        })
    }

    /// Dock and Launcher share the turn a file open holds across replacement.
    pub(crate) async fn reuse_documents_resident(
        &self,
        principal: &crate::resource_bridge::BridgePrincipal,
    ) -> Result<Option<RunningCapsuleInfo>> {
        let turn = self.resident_turn_for_principal(principal.turn_key());
        let _guard = turn.lock().await;
        let live = self
            .reuse_resident("documents", None, principal, Reuse::OneWindow)
            .await?;
        Ok(live.filter(|info| self.join_opening(&info.id)))
    }

    /// Under the caller's launch turn, end this guest's earlier start of a
    /// one-window app. A wipe that failed, now or before, is tried again until
    /// the files are gone or the visit is over. Until then nothing new starts.
    async fn end_earlier_start(
        &self,
        app: &CapsuleManifest,
        guest: &BridgePrincipal,
    ) -> Result<()> {
        let refused = || ElastosError::Compute(EARLIER_FILES_LEFT.into());
        if one_for_a_person(app) {
            let same = |id: &str| guest.same_id(id);
            for earlier in self.live_residents_matching(&app.name, same).await {
                let ended = self
                    .stop_capsule_with_reason(&earlier.id, "replaced")
                    .await?;
                if ended.is_none_or(|info| info.ended_at.is_none()) {
                    return Err(refused());
                }
            }
        }
        let unwiped = || {
            self.unwiped_guests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        };
        unwiped().retain(|(_, left)| left.is_unwiped());
        let left: Vec<_> = unwiped()
            .iter()
            .filter(|(name, left)| *name == app.name && left.is_for(guest))
            .map(|(_, left)| left.clone())
            .collect();
        for left in left {
            if !left.wipe_settled().await {
                return Err(refused());
            }
            unwiped().retain(|(_, other)| !Arc::ptr_eq(other, &left));
        }
        Ok(())
    }

    /// Under the caller's launch turn, keep the live resident with a visible frame.
    /// A name alone does not say which app runs: `app` is the publisher's app and
    /// the files a start from a signed bundle asks for, and only a copy of those
    /// counts. Without it only a program that did not come as a bundle counts.
    /// An app of more windows has a run for each of them: only `Reuse::Run`
    /// counts, the one that the person's window shows. The panel of an installed
    /// app shows its one copy, whatever windows it declares: `Reuse::AnyWindows`.
    async fn reuse_resident(
        &self,
        name: &str,
        app: Option<&(crate::app_data::AppData, String)>,
        principal: &BridgePrincipal,
        reuse: Reuse<'_>,
    ) -> Result<Option<RunningCapsuleInfo>> {
        let is_the_same = |info: &RunningCapsuleInfo| {
            let apps = self.bundle_apps.read();
            let apps = apps.unwrap_or_else(|err| err.into_inner());
            match (apps.get(&info.id), app) {
                (Some(runs), Some((app, cid))) => {
                    runs == app && info.bundle_cid.as_ref() == Some(cid)
                }
                (runs, app) => runs.is_none() && app.is_none(),
            }
        };
        let live = self
            .live_residents_matching(name, |id| principal.same_id(id))
            .await;
        let running: Vec<_> = live
            .into_iter()
            .filter(|info| {
                name == "documents"
                    || matches!(reuse, Reuse::AnyWindows)
                    || matches!(reuse, Reuse::Run(run) if run == info.id)
                    || info
                        .handle
                        .as_ref()
                        .is_some_and(|h| single_v2_app(&h.manifest))
            })
            .filter(|info| !self.activation_is_stopping(&info.id))
            .filter(|info| !self.opening_is_ending(&info.id))
            .filter(is_the_same)
            .collect();
        if running.is_empty() {
            return Ok(None);
        }
        let mut keep = running[running.len() - 1].clone();
        if let Some(component) = &self.component_provider {
            for info in running.iter().rev() {
                if component
                    .read_v2_frame(info.principal.as_deref(), &info.id)
                    .await
                    .is_some()
                {
                    keep = info.clone();
                    break;
                }
            }
        }
        for info in &running {
            if info.id != keep.id {
                self.stop_capsule_with_reason(&info.id, "replaced").await?;
            }
        }
        if let Some(sign_in) = principal.sign_in() {
            let stops = self.activation_stops.read();
            let stops = stops.unwrap_or_else(|err| err.into_inner());
            if let Some(openers) = stops.get(&keep.id).and_then(|stop| stop.openers.get()) {
                openers.join(sign_in);
            }
        }
        Ok(self.live_unstopping_capsule(&keep.id).await)
    }

    /// The end of every start, and the one place in this file that fills a
    /// capsule's ceiling: from the one bounds function, for a start from a
    /// folder and for a start by CID alike. While the activation runs, that
    /// ceiling is what the bridge holds it to and, for a component,
    /// `principal_id` is who it runs for; `args` go on its handle first.
    ///
    /// Bounded: this returns when the start has ended, well or badly, and the
    /// ceiling and principal go with it. Detached: a component returns after
    /// admission with `starting`; the worker's `started` changes the entry to
    /// `running`, and the ending watcher takes the ceiling
    /// and principal away and records the status and cause when the guest
    /// ends. The entry stays listed for [`ENDED_CAPSULE_RETENTION`].
    async fn start_loaded(
        &self,
        provider: Arc<dyn ComputeProvider>,
        handle: &mut CapsuleHandle,
        args: Vec<String>,
        identity: impl Into<LaunchIdentity>,
        model_admission: Option<(AgentModelCeiling, Option<AgentLiveRun>)>,
        mode: LaunchMode,
    ) -> std::result::Result<(), StartFailure> {
        let LaunchIdentity {
            principal_id,
            running,
            sign_in,
        } = identity.into();
        let (model_admission, mut live_run) = match model_admission {
            Some((ceiling, live_run)) => (Some(ceiling), live_run),
            None => (None, None),
        };
        if live_run.is_some() && !handle.manifest.is_component_capsule() {
            return Err(ElastosError::InvalidManifest(
                crate::agent_admission::NOT_A_COMPONENT.to_string(),
            )
            .into());
        }
        // A v2 component stays up. A folder start uses this detached path,
        // with the same admission, grants, and limits as a v1 start.
        let v2_resident = handle.manifest.uses_bounded_bus();
        let detached_component = if (!matches!(mode, LaunchMode::Bounded(..)) || v2_resident)
            && handle.manifest.is_component_capsule()
        {
            Some(self.component_provider.clone().ok_or_else(|| {
                ElastosError::Compute("No component compute provider is configured".to_string())
            })?)
        } else {
            None
        };
        let mut carried = if model_admission.is_some() {
            live_run.take()
        } else {
            None
        };
        let register_hold = match (detached_component.as_ref(), carried.as_ref()) {
            (Some(component), Some(run)) => {
                Some(self.claim_agent_register(run, component, handle).await?)
            }
            _ => None,
        };
        // The agent id, copied before the token moves into the watcher.
        // The instance is bound before that watcher is spawned.
        let plan_agent = carried.as_ref().map(|run| run.agent_id.clone());
        let (members, data_dir, listed) = match mode {
            LaunchMode::DetachedBundle(members, dir, listed) => (members, dir, listed),
            LaunchMode::Bounded(members, dir) => (members, dir, None),
            LaunchMode::Detached => (Arc::default(), None, None),
        };
        let bundle_cid = members.first().map(|(cid, _)| cid.clone());
        let held = detached_component.as_ref().map(|component| {
            ActivationContextHeld::new(
                self,
                handle,
                component.clone(),
                carried.take(),
                Arc::clone(&members),
            )
        });
        if let Some(held) = held.as_ref().filter(|h| h.stop.flag.guest.is_some()) {
            held.leave_file_names_out(true);
        }
        if let (Some(held), Some(person), Some(sign_in), Some(home)) =
            (&held, &principal_id, sign_in, self.apps_home())
        {
            let auth = crate::api::gateway::home_launch_auth_data_dir(&home);
            let openers = Openers::new(auth, person.clone(), sign_in);
            let _ = held.stop.openers.set(Arc::new(openers));
            self.make_room(person).await;
        }
        // Published before revalidation: detach either sees this slot or won already.
        if let Some(guest) = held.as_ref().and_then(|h| h.stop.flag.guest.as_ref()) {
            if !guest.attached().await {
                return Err(ElastosError::InvalidManifest(
                    say!("server.guest_session_ended").into(),
                )
                .into());
            }
        }
        drop(live_run);
        drop(carried);
        self.hold_launch_context(handle, principal_id.clone(), running, model_admission)
            .await;

        // Set args on handle before starting
        handle.args = args;

        if let Some(component) = detached_component {
            let documents_turn = match component.launch_document(&handle.id).await {
                Some(_) => self.documents_resident_turn(handle, principal_id.as_deref()),
                None => None,
            };
            let _documents_guard = match documents_turn.as_ref() {
                Some(turn) => Some(turn.lock().await),
                None => None,
            };
            self.replace_documents_resident(handle, principal_id.as_deref())
                .await?;
            let version_turn = match v2_resident {
                true => self.app_version_turn(handle, principal_id.as_deref(), &members),
                false => None,
            };
            let _version_guard = match version_turn.as_ref() {
                Some(turn) => {
                    let guard = turn.lock().await;
                    // Loading took time. An update or a removal in between
                    // decides, so an old version cannot close the new one.
                    let number = self
                        .recheck_active_app(handle, &members, data_dir.as_deref(), listed)
                        .map_err(StartFailure::Bundle)?;
                    if let (Some(held), Some(number)) = (held.as_ref(), number) {
                        let _ = held.stop.install_number.set(number);
                    }
                    self.replace_other_app_version(handle, principal_id.as_deref(), &members)
                        .await?;
                    Some(guard)
                }
                None => None,
            };
            // The concurrent-open test yields here. The person's turn is still
            // held, so the other open cannot pass the resident check yet.
            #[cfg(test)]
            if tests::documents_register_should_yield() {
                tokio::task::yield_now().await;
            }
            let id = handle.id.clone();
            self.register_capsule(RunningCapsuleInfo {
                bundle_cid,
                id: id.0.clone(),
                name: handle.manifest.name.clone(),
                status: CAPSULE_STARTING.to_string(),
                capsule_type: handle.manifest.capsule_type.clone(),
                handle: Some(handle.clone()),
                session_id: id.0.clone(),
                principal: principal_id,
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
            let held = held.expect("detached context");
            // A sweep now sees this row. Check the held identities for any
            // withdrawal that landed before registration, before spawning.
            if !held.stop.members.is_empty() {
                let dir = held
                    .live_run
                    .as_ref()
                    .map(|run| run.data_dir.as_path())
                    .or(data_dir.as_deref());
                let checked = self
                    .recheck_launch_members(&held.stop.members, dir)
                    .await
                    .and_then(|()| {
                        // A removal stops what it can see. One that ran before
                        // this row was there has already emptied the list.
                        let listed = listed.map(|_| held.stop.install_number.get().copied());
                        self.recheck_active_app(handle, &held.stop.members, dir, listed)
                    });
                if let Ok(Some(number)) = checked {
                    let _ = held.stop.install_number.set(number);
                }
                if let Err(refusal) = checked {
                    drop(register_hold);
                    let cause = match &refusal {
                        BundleRefusal::Revoked { .. } => "revoked",
                        BundleRefusal::NotActiveVersion => "not the active version",
                        BundleRefusal::PublisherChanged(_) => "publisher changed",
                        BundleRefusal::SignatureNotAccepted => "publisher not approved",
                        BundleRefusal::StartFailed(_) => "installed app list unavailable",
                        _ => "revocation store unreadable",
                    };
                    held.finish_instance(CAPSULE_STOPPED, cause, true).await;
                    if !self
                        .get_capsule(&id.0)
                        .await
                        .is_some_and(|row| row.ended_at.is_some() && row.authority_settled)
                    {
                        return Err(ElastosError::Compute(
                            "revoked capsule did not stop cleanly".into(),
                        )
                        .into());
                    }
                    return Err(StartFailure::Bundle(refusal));
                }
            }
            // Bound before the guest task exists, so a guest that dispatches
            // or exits at once cannot miss the instance or reopen it later.
            if let Some(agent_id) = plan_agent {
                self.bind_plan_instance(&id.0, &agent_id);
            }
            drop(register_hold);
            let (opened, answer) = tokio::sync::watch::channel(None);
            if component.compiles_at_start() {
                let listed = self.running_capsules.read().await;
                let mut openings = self.openings.lock().expect("openings");
                openings.retain(|id, opening| opening.waiting > 0 || listed.contains_key(id));
                let opening = Opening {
                    answer,
                    waiting: 1,
                    shown: false,
                    joins: 0,
                    ending: false,
                };
                openings.insert(id.0.clone(), opening);
                drop(openings);
                self.hold_opening(&id.0, false);
            }
            self.watch_activation(id, handle.clone(), component, held, opened);
            drop(_documents_guard);
            return Ok(());
        }

        // Bounded components have no registry row. A Home lock and a revoke find
        // this list, or they came before the app stood there, and then the app
        // does not start. Installed apps are residents and never come here.
        let mut unlisted = Unlisted::new(&self.unlisted, &provider, handle, &members);
        // Close the admission window after compilation and context binding.
        if !members.is_empty() {
            let checked = self.recheck_launch_members(&members, data_dir.as_deref());
            if let Err(refusal) = checked.await {
                let stopped = provider.stop(handle).await;
                self.release_launch_context(&handle.id).await;
                stopped?;
                return Err(StartFailure::Bundle(refusal));
            }
        }
        let locked = || ElastosError::PermissionDenied("home_locked".into());
        if self.home_is_locked() {
            let stopped = provider.stop(handle).await;
            self.release_launch_context(&handle.id).await;
            stopped?;
            return Err(locked().into());
        }
        let start = provider.start(handle).await;
        unlisted.stays = start.is_ok() && !handle.manifest.is_component_capsule();
        self.release_launch_context(&handle.id).await;
        if !members.is_empty() && !self.home_is_locked() {
            // A stopped guest ends like one that is done. A revoke says so.
            let checked = self.recheck_launch_members(&members, data_dir.as_deref());
            checked.await.map_err(StartFailure::Bundle)?;
        }
        start.map_err(|error| match self.home_is_locked() {
            true => locked().into(),
            false => error.into(),
        })
    }

    /// The installed list, read again after the load. `listed` is what it said
    /// at admission: an app that was on it and is gone, or was installed again,
    /// was removed since. Returns the installation this copy runs from.
    fn recheck_active_app(
        &self,
        handle: &CapsuleHandle,
        members: &[(String, String)],
        data_dir: Option<&Path>,
        listed: Option<Option<u64>>,
    ) -> std::result::Result<Option<u64>, BundleRefusal> {
        let (Some(listed), Some(dir), Some((cid, signer))) = (listed, data_dir, members.first())
        else {
            return Ok(None);
        };
        refuse_anothers_files(dir, members)?;
        match crate::app_install::active_app(dir, signer, &handle.manifest.name) {
            Ok(Some((active, number)))
                if active == *cid && listed.is_none_or(|listed| listed == number) =>
            {
                Ok(Some(number))
            }
            Ok(None) if listed.is_none() => Ok(None),
            Ok(_) => Err(BundleRefusal::NotActiveVersion),
            Err(error) => {
                tracing::warn!(%error, "Could not read the installed apps");
                Err(BundleRefusal::StartFailed(
                    "installed app list unavailable".into(),
                ))
            }
        }
    }

    /// The name and publisher of a running app, and in plain words the place it
    /// asks for if that is in its own folder.
    pub(crate) async fn asking_app(&self, session_id: &str, resource: &str) -> AskingApp {
        let folder = self.persons_folder(session_id).await.unwrap_or_default();
        let app = self
            .bundle_apps
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .get(session_id)
            .cloned();
        match app {
            Some(app) => AskingApp {
                publisher_did: app.publisher_did.clone(),
                place: app.place_of(resource),
                app: app.name,
                folder,
            },
            // Any other app of a signed folder is named by its row and its signer.
            None => {
                let publisher_did = self
                    .bridge_principal_dids
                    .read()
                    .unwrap_or_else(|err| err.into_inner())
                    .get(session_id)
                    .and_then(|who| who.publisher_did.clone())
                    .unwrap_or_default();
                AskingApp {
                    app: self
                        .get_capsule(session_id)
                        .await
                        .map(|row| row.name)
                        .unwrap_or_default(),
                    publisher_did,
                    place: String::new(),
                    folder,
                }
            }
        }
    }

    async fn persons_folder(&self, session_id: &str) -> Option<String> {
        let id = elastos_common::CapsuleId(session_id.to_string());
        let person = self.component_provider.as_ref()?.bridge_principal(&id);
        crate::principal_did::folder_of(self.apps_home().as_deref(), &person.await??)
    }

    /// Hold an app's turn, so a test can change the list under a waiting start.
    #[cfg(test)]
    pub(crate) fn app_turn_for_test(
        &self,
        handle: &CapsuleHandle,
        principal: &str,
        signer: &str,
    ) -> LaunchTurn {
        self.app_version_turn(handle, Some(principal), &[(String::new(), signer.into())])
            .expect("a signed app has a turn")
    }

    /// What was withdrawn, or whose publisher was revoked, while this start
    /// was under way. A sweep that ran before the start had a row missed it.
    async fn recheck_launch_members(
        &self,
        members: &BundleMembers,
        data_dir: Option<&Path>,
    ) -> std::result::Result<(), BundleRefusal> {
        let dir = self.revocation_trust_dir(data_dir)?;
        check_members(members, &load_revocations(&dir)?)?;
        let trust = self.signature_verifier().await;
        match members_stand(&trust, &dir, members) {
            true => Ok(()),
            false => Err(BundleRefusal::SignatureNotAccepted),
        }
    }

    /// The name of an app that came with Home's own release: a name kept for
    /// Home, on files that are nobody's published bundle.
    fn release_app_of(&self, handle: &CapsuleHandle) -> Option<String> {
        let published = self
            .bundle_apps
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .contains_key(&handle.id.0);
        let manifest = &handle.manifest;
        (!published && manifest.agent.is_none() && reserved_resident_name(&manifest.name))
            .then(|| manifest.name.clone())
    }

    /// From here on this activation is the app of this publisher.
    fn hold_bundle_app(&self, handle: &CapsuleHandle, publisher_did: &str) {
        let app = crate::app_data::AppData::new(publisher_did, &handle.manifest.name);
        let apps = self.bundle_apps.write();
        apps.unwrap_or_else(|err| err.into_inner())
            .insert(handle.id.0.clone(), app);
    }

    /// The ceiling and, for a component, the principal the bridge holds this
    /// activation to while it runs. `Some` is the ceiling admission recorded;
    /// a start that was not admitted gets no token entry.
    async fn hold_launch_context(
        &self,
        handle: &CapsuleHandle,
        principal_id: Option<String>,
        running: RunningIdentity,
        model_admission: Option<AgentModelCeiling>,
    ) {
        let mut ceiling = handle.manifest.resource_authority_bounds();
        // An app that somebody else signed is not Home's Wallet, whatever it
        // is called and asks for.
        let own = running.publisher_did.is_none();
        crate::principal_did::wallet_only_own(&mut ceiling, &handle.manifest.name, own);
        if let Some(component) = &self.component_provider {
            if let Some(uri) = component.launch_document(&handle.id).await {
                // The verified launch owns exactly one read, independently of
                // the package ceiling. It grants neither siblings nor writes.
                ceiling.push(AuthorityBound {
                    resource: uri,
                    actions: Some(vec![elastos_common::AskAction::Read]),
                });
            }
        }
        if let Ok(mut bounds) = self.bridge_manifest_capabilities.write() {
            bounds.insert(handle.id.0.clone(), ceiling);
        }
        self.bridge_principal_dids
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(handle.id.0.clone(), running);
        if let Some(admission) = model_admission {
            self.bridge_model_token_ceilings
                .write()
                .unwrap_or_else(|err| err.into_inner())
                .insert(handle.id.0.clone(), admission);
        }
        if handle.manifest.is_component_capsule() {
            if let Some(component) = &self.component_provider {
                #[cfg(test)]
                self.live_run_await("principal").await;
                component
                    .set_bridge_principal(&handle.id, principal_id)
                    .await;
            }
        }
    }

    /// Takes away what [`Self::hold_launch_context`] put in place, at the end
    /// of the activation however it ended.
    async fn release_launch_context(&self, id: &elastos_common::CapsuleId) {
        if let Some(component) = &self.component_provider {
            component.clear_bridge_principal(id).await;
        }
        forget_bundle_app(&self.bundle_apps, id);
        crate::app_answers::run_ended(&id.0);
        if let Ok(mut bounds) = self.bridge_manifest_capabilities.write() {
            bounds.remove(&id.0);
        }
        self.bridge_principal_dids
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&id.0);
        self.bridge_model_token_ceilings
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&id.0);
    }

    /// Remove a loaded component before the watcher can start its guest. This
    /// exercises the real provider's pre-start error through the registry.
    #[cfg(test)]
    pub(crate) async fn remove_loaded_component_for_test(&self, id: &str) {
        let handle = self
            .get_capsule(id)
            .await
            .and_then(|entry| entry.handle)
            .expect("the admitted component has a handle");
        let component = self
            .component_provider
            .as_ref()
            .expect("component provider");
        component
            .stop(&handle)
            .await
            .expect("remove the loaded component");
    }

    /// Hold registration so a route can be cancelled after it has installed
    /// its admission context and before its watcher owns that context.
    #[cfg(test)]
    pub(crate) async fn hold_capsule_registry_for_test(
        &self,
    ) -> tokio::sync::RwLockWriteGuard<'_, HashMap<String, RunningCapsuleInfo>> {
        self.running_capsules.write().await
    }

    /// The compute provider's own status of a registered component: it is
    /// `Running` from the moment its start runs guest code.
    #[cfg(test)]
    pub(crate) async fn component_status_for_test(
        &self,
        id: &str,
    ) -> Option<elastos_common::CapsuleStatus> {
        let handle = self.get_capsule(id).await?.handle?;
        let component = self.component_provider.as_ref()?;
        component.status(&handle).await.ok()
    }

    /// The cause a stop of `id` has recorded so far, read from its stop
    /// request.
    #[cfg(test)]
    pub(crate) fn requested_stop_for_test(&self, id: &str) -> Option<String> {
        let stops = self
            .activation_stops
            .read()
            .unwrap_or_else(|err| err.into_inner());
        stops.get(id)?.cause()
    }

    /// A committed stop or the end of the instance raised the flag.
    #[cfg(all(test, unix))]
    pub(crate) fn activation_stop_requested_for_test(&self, id: &str) -> bool {
        self.activation_stops
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .get(id)
            .is_some_and(|stop| stop.flag.requested.load(Ordering::Acquire))
    }

    /// The flag the bridge's capability poll reads.
    #[cfg(all(test, unix))]
    pub(crate) fn activation_stop_flag_for_test(
        &self,
        id: &str,
    ) -> Option<Arc<crate::resource_bridge::ActivationStopFlag>> {
        self.activation_stops
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .get(id)
            .map(|stop| Arc::clone(&stop.flag))
    }

    /// Gives this session a stop request, so a later stop takes the watcher path.
    #[cfg(all(test, unix))]
    pub(crate) fn plant_activation_stop_for_test(&self, id: &str) {
        self.activation_stops
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(
                id.to_string(),
                Arc::new(ActivationStop::new(
                    self.instance_authority
                        .read()
                        .unwrap_or_else(|err| err.into_inner())
                        .as_ref()
                        .map(|authority| authority.data_dir.clone()),
                )),
            );
    }

    #[cfg(test)]
    fn note_provider_stop_call(&self) {
        PROVIDER_STOP_CALLS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(self.stop_rows_key());
    }

    #[cfg(all(test, unix))]
    pub(crate) fn provider_stop_count_for_test(&self) -> usize {
        let key = self.stop_rows_key();
        PROVIDER_STOP_CALLS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .iter()
            .filter(|stored| **stored == key)
            .count()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn remember_unknown_for_test(
        &self,
        session_id: &str,
        agent_id: &str,
        request_id: &str,
    ) {
        push_unknown(
            &mut plan_book(&self.plan_book),
            UnknownPlanStep {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
                request_id: request_id.to_string(),
                purge_at: None,
            },
        );
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_plan_clock_for_test(&self, now: Option<std::time::Instant>) {
        plan_book(&self.plan_book).clock = now;
    }

    /// Names still stored, including ones whose purge time has passed.
    #[cfg(all(test, unix))]
    pub(crate) fn unknown_ids_for_test(&self, agent_id: &str) -> Vec<String> {
        plan_book(&self.plan_book)
            .unknown
            .iter()
            .filter(|step| step.agent_id == agent_id)
            .map(|step| step.request_id.clone())
            .collect()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn unknown_count_for_test(&self, agent_id: &str) -> usize {
        let mut book = plan_book(&self.plan_book);
        drop_due_unknown(&mut book);
        book.unknown
            .iter()
            .filter(|step| step.agent_id == agent_id)
            .count()
    }

    /// Ages this row past retention and prunes it, which drops its unknown names.
    #[cfg(all(test, unix))]
    pub(crate) async fn evict_ended_session_for_test(&self, id: &str) {
        {
            let mut capsules = self.running_capsules.write().await;
            if let Some(info) = capsules.get_mut(id) {
                // A planted row is not an unsaved revocation, so retention can
                // remove it.
                info.authority_settled = true;
                info.ended_at = Some(
                    std::time::Instant::now()
                        .checked_sub(ENDED_CAPSULE_RETENTION + std::time::Duration::from_secs(1))
                        .unwrap_or_else(std::time::Instant::now),
                );
            }
        }
        let _ = self.get_capsule(id).await;
    }

    #[cfg(all(test, unix))]
    pub(crate) fn stop_requested_for_test(&self, agent_id: &str) -> bool {
        self.stop_marks
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .requested
            .contains(agent_id)
    }

    /// Lets the guest task run its opening while this start still holds the
    /// launch turn. The opening is taken by that task.
    #[cfg(all(test, unix))]
    async fn yield_until_guest_opening_runs(&self, agent_id: &str) {
        let _ = self;
        if !guest_opening_is_armed(agent_id) {
            return;
        }
        for _ in 0..200 {
            if !guest_opening_is_armed(agent_id) {
                break;
            }
            tokio::task::yield_now().await;
        }
    }

    /// Starts this activation and waits for its worker to publish its outcome, then ends it
    /// through [`ActivationContextHeld::end_instance`]: the entry is `stopped`
    /// with cause `completed` on a natural return, or `failed` with the
    /// trap's cause, and it keeps its `ended_at` for
    /// [`ENDED_CAPSULE_RETENTION`]. A stop requested before the outcome ends
    /// the activation as `stopped` with the reason it was requested with when
    /// the worker's ending is that stop's doing: a return or a `stopped`
    /// after the request, a Runtime limit racing the stop flag, a trap after
    /// the bridge left the guest's call for it, or a start the stop took away
    /// or interrupted.
    fn watch_activation(
        &self,
        id: elastos_common::CapsuleId,
        handle: CapsuleHandle,
        component: Arc<ComponentProvider>,
        held: ActivationContextHeld,
        opened: tokio::sync::watch::Sender<Option<std::result::Result<(), String>>>,
    ) {
        use elastos_compute::providers::ActivationOutcome;

        let registry = self.running_capsules.clone();
        tokio::spawn(async move {
            // A stop that arrived while the activation was still starting: the
            // guest is not run at all, and the stop is its whole end.
            #[cfg(all(test, unix))]
            pause_watch(&held.plant_key, "sees-stop").await;
            if let Some(cause) = held.requested_stop() {
                held.end_instance(CAPSULE_STOPPED, &cause).await;
                opened.send_replace(Some(Err(cause)));
                return;
            }
            #[cfg(all(test, unix))]
            if let Some(agent_id) = held.live_run.as_ref().map(|run| run.agent_id.clone()) {
                if let Some(opening) = take_guest_opening(&agent_id) {
                    match opening {
                        GuestOpening::Exit => {
                            held.end_instance(CAPSULE_STOPPED, CAUSE_COMPLETED).await;
                            return;
                        }
                        GuestOpening::Dispatch(sender) => {
                            let open = Runtime::plan_instance_is_open(
                                &held.plan_book,
                                &held.id.0,
                                &agent_id,
                            );
                            let _ = sender.send(open);
                        }
                    }
                }
            }
            component
                .set_activation_order(&handle.id, Arc::clone(&held.stop.order))
                .await;
            let component: &dyn ResidentLifecycle = component.as_ref();
            #[cfg(test)]
            if held.stop.flag.guest.is_some() {
                note_guest_step("started");
            }
            let outcome = match component.start_resident(&handle).await {
                Ok(mut activation) => {
                    // Only the compute worker's `started` moves the entry from
                    // admission's `starting` to `running`.
                    if let Some(info) = registry.write().await.get_mut(&id.0) {
                        info.status = CAPSULE_RUNNING.to_string();
                    }
                    opened.send_replace(Some(Ok(())));
                    #[cfg(all(test, unix))]
                    pause_watch(&held.plant_key, "outcome").await;
                    if let Some(guest) = &held.stop.flag.guest {
                        tokio::select! {
                            outcome = activation.ended() => Ok(outcome),
                            () = guest.wait_for_session_end() => {
                                let ticket = OpenStop::stage(&held.stop, say!("server.guest_session_ended"));
                                if held.component.stop(&handle).await.is_ok() {
                                    ticket.commit();
                                }
                                Ok(activation.ended().await)
                            }
                        }
                    } else {
                        let gone = async {
                            match held.stop.openers.get() {
                                Some(openers) => openers.clone().gone().await,
                                None => std::future::pending().await,
                            }
                        };
                        tokio::select! {
                            outcome = activation.ended() => Ok(outcome),
                            why = gone => {
                                let ticket = OpenStop::stage(&held.stop, why);
                                if held.component.stop(&handle).await.is_ok() {
                                    ticket.commit();
                                }
                                Ok(activation.ended().await)
                            }
                        }
                    }
                }
                Err(err) => Err(err),
            };
            held.stop.order.observe_exit();
            #[cfg(all(test, unix))]
            pause_watch(&held.plant_key, "outcome-ready").await;
            let limit_ending = held.stop.order.ended_by_runtime_limit();
            let stop_related = limit_ending
                || matches!(
                    &outcome,
                    Ok(ActivationOutcome::Stopped | ActivationOutcome::InterruptedAtStopDeadline)
                )
                || outcome.as_ref().is_err_and(start_ended_by_stop);
            held.wait_for_open_stops(stop_related).await;
            let (status, cause) = match outcome {
                Ok(ActivationOutcome::Returned) => match held.requested_stop() {
                    Some(cause) => (CAPSULE_STOPPED, cause),
                    None => (CAPSULE_STOPPED, CAUSE_COMPLETED.to_string()),
                },
                // A Runtime limit can win the worker's race with its stop
                // flag. An accepted stop owns that ending as well as a
                // bridge cancellation; a guest error keeps its own cause.
                Ok(ActivationOutcome::Trapped(message) | ActivationOutcome::Limited(message)) => {
                    match held.requested_stop() {
                        Some(cause) if held.stop_cancelled_guest() || limit_ending => {
                            (CAPSULE_STOPPED, cause)
                        }
                        _ => (CAPSULE_FAILED, message),
                    }
                }
                // The worker is gone without a checked end, stop or no stop.
                Ok(ActivationOutcome::Driver(cause)) => (CAPSULE_FAILED, cause.to_string()),
                Ok(ActivationOutcome::Stopped) => (
                    CAPSULE_STOPPED,
                    held.requested_stop()
                        .unwrap_or_else(|| "stopped by request".to_string()),
                ),
                Ok(ending @ ActivationOutcome::InterruptedAtStopDeadline) => (
                    CAPSULE_STOPPED,
                    held.requested_stop().unwrap_or_else(|| ending.to_string()),
                ),
                Err(err) => match held.requested_stop() {
                    Some(cause) if start_ended_by_stop(&err) || limit_ending => {
                        (CAPSULE_STOPPED, cause)
                    }
                    _ => (CAPSULE_FAILED, err.to_string()),
                },
            };
            held.end_instance(status, &cause).await;
            // Said once: an activation that ran has its answer already.
            opened.send_if_modified(|answer| {
                let first = answer.is_none();
                answer.get_or_insert(Err(cause));
                first
            });
        });
    }

    /// Gives a counted app to the launch that runs this start.
    fn hold_opening(&self, id: &str, joined: bool) {
        let now = (id.to_owned(), joined);
        let held = HELD.try_with(|held| held.lock().expect("held app").replace(now));
        if let Ok(Some((before, _))) = held {
            // It joined an app that had to be replaced.
            self.leave_opening(&before);
        }
    }

    /// Takes one launch off an app. True when that decides that the app ends.
    fn leave_opening(&self, id: &str) -> bool {
        let mut openings = self.openings.lock().expect("openings");
        let Some(opening) = openings.get_mut(id) else {
            return false;
        };
        opening.waiting = opening.waiting.saturating_sub(1);
        let ends = opening.waiting == 0 && !opening.shown && !opening.ending;
        opening.ending |= ends;
        ends
    }

    /// How many launches joined this app until now.
    pub(crate) fn opening_joins(&self, id: &str) -> u64 {
        let openings = self.openings.lock().expect("openings");
        openings.get(id).map_or(0, |opening| opening.joins)
    }

    /// The person closed this app after so many launches had joined it. From
    /// here on it is ending. If they opened it again since, it goes on, and the
    /// answer is how many have joined it now.
    pub(crate) fn close_opening(&self, id: &str, joins: u64) -> std::result::Result<(), u64> {
        let mut openings = self.openings.lock().expect("openings");
        let Some(opening) = openings.get_mut(id) else {
            return Ok(());
        };
        if !opening.ending && opening.joins != joins {
            return Err(opening.joins);
        }
        opening.ending = true;
        Ok(())
    }

    /// Marks an app as shown to a person. False when it is ending.
    pub(crate) fn show_opening(&self, id: &str) -> bool {
        let mut openings = self.openings.lock().expect("openings");
        let Some(opening) = openings.get_mut(id) else {
            return true;
        };
        opening.shown |= !opening.ending;
        !opening.ending
    }

    /// A page of the person asks for what this app shows.
    pub(crate) fn look_now(&self, id: &str) {
        self.with_openers(id, |openers| openers.look_now());
        if let Some(component) = &self.component_provider {
            component.looked_at(id);
        }
    }

    fn with_openers(&self, id: &str, tell: impl FnOnce(&Openers)) {
        let stops = self.activation_stops.read();
        let stops = stops.unwrap_or_else(|err| err.into_inner());
        if let Some(openers) = stops.get(id).and_then(|stop| stop.openers.get()) {
            tell(openers);
        }
    }

    /// A person opens one more app. Others rest for it, and nothing of them is
    /// lost. Only when this person has as many open as this Home keeps for one,
    /// the one that nobody has looked at for the longest ends as for a lock: it
    /// is told first and may save. Without such an app the start is refused.
    async fn make_room(&self, person: &str) {
        let Some(component) = &self.component_provider else {
            return;
        };
        if !component.is_full(person).await {
            return;
        }
        let left = {
            let now = std::time::Instant::now();
            let running = self.running_capsules.read().await;
            let stops = self.activation_stops.read();
            let stops = stops.unwrap_or_else(|err| err.into_inner());
            let live = running.values().filter(|info| info.ended_at.is_none());
            live.filter_map(|info| {
                let stop = stops.get(&info.id).filter(|stop| !stop.is_stopping())?;
                let since = stop.openers.get()?.makes_room(person, now)?;
                Some((since, info.id.clone()))
            })
            .min()
        };
        if let Some((_, id)) = left {
            if let Err(error) = self.stop_capsule_with_reason(&id, MADE_ROOM).await {
                tracing::warn!(%error, %id, "an app that nobody looks at did not make room");
            }
        }
    }

    /// As many small apps of this person rest in this Home.
    #[cfg(all(test, not(elastos_unsupported_os_check)))]
    pub(crate) fn rest_for_test(&self, person: &str, count: usize) {
        let component = self.component_provider.as_ref().expect("apps run here");
        component.rest_for_test(person, count);
    }

    #[cfg(all(test, unix, not(elastos_unsupported_os_check)))]
    pub(crate) fn left_alone_for_test(&self, id: &str, person: &str, ago: std::time::Duration) {
        if let Some(stop) = self.activation_stops.read().unwrap().get(id) {
            let new = || Arc::new(Openers::for_test(person.into()));
            let _ = stop.openers.get_or_init(new);
        }
        let at = std::time::Instant::now().checked_sub(ago).unwrap();
        self.with_openers(id, |openers| openers.looked_at(at));
    }

    #[cfg(all(test, unix, not(elastos_unsupported_os_check)))]
    pub(crate) fn makes_room_for_test(&self, id: &str, person: &str) -> bool {
        let stops = self.activation_stops.read().unwrap();
        let openers = stops[id].openers.get().unwrap();
        openers
            .makes_room(person, std::time::Instant::now())
            .is_some()
    }

    pub(crate) fn opening_is_ending(&self, id: &str) -> bool {
        let openings = self.openings.lock().expect("openings");
        openings.get(id).is_some_and(|opening| opening.ending)
    }

    /// Counts one more launch of a live app. False when the app is ending or
    /// has failed: that launch starts a fresh one.
    fn join_opening(&self, id: &str) -> bool {
        let compiled_before = |component: &Arc<ComponentProvider>| !component.compiles_at_start();
        let mut openings = self.openings.lock().expect("openings");
        let Some(opening) = openings.get_mut(id) else {
            return (self.component_provider.as_ref()).is_none_or(compiled_before);
        };
        if opening.ending || matches!(&*opening.answer.borrow(), Some(Err(_))) {
            return false;
        }
        opening.waiting += 1;
        opening.joins += 1;
        drop(openings);
        self.hold_opening(id, true);
        true
    }

    /// Check that all providers required by a capsule are registered
    async fn check_provider_dependencies(&self, manifest: &CapsuleManifest) -> Result<()> {
        if let Some(ref providers) = manifest.providers {
            let registry = self.provider_registry.read().await.clone();
            if let Some(registry) = registry {
                let ending = || ElastosError::Compute("this Home is ending".into());
                let registry = registry.upgrade().ok_or_else(ending)?;
                for scheme in providers.keys() {
                    if !registry.has_provider(scheme).await {
                        return Err(ElastosError::Compute(format!(
                            "Capsule '{}' requires provider for scheme '{}' which is not registered",
                            manifest.name, scheme
                        )));
                    }
                }
            }
            // If no registry is set, skip check (CLI mode without server)
        }
        Ok(())
    }

    async fn publisher_keys(&self) -> Vec<ed25519_dalek::VerifyingKey> {
        let data_dir = {
            let unsigned = self.unsigned_capsules.read().await;
            match &*unsigned {
                UnsignedCapsules::InstalledRelease(dir) => Some(dir.clone()),
                _ => None,
            }
        };
        let Some(data_dir) = data_dir else {
            return Vec::new();
        };
        let Ok(Some(source)) = crate::setup::installed_release_source(&data_dir) else {
            return Vec::new();
        };
        let Ok(binary) = std::fs::canonicalize(&source.install_path) else {
            return Vec::new();
        };
        let Ok((release, _)) =
            crate::installed_release::read_signed_release(&data_dir, &binary, &source, false, true)
        else {
            return Vec::new();
        };
        let Ok(release) = serde_json::from_slice::<serde_json::Value>(&release) else {
            return Vec::new();
        };
        release["signer_did"]
            .as_str()
            .and_then(|did| crate::crypto::decode_did_key(did).ok())
            .into_iter()
            .collect()
    }

    /// Verify capsule signature if verification is enabled
    async fn verify_capsule_signature(
        &self,
        manifest: &CapsuleManifest,
        path: &Path,
        admitted: Option<&[u8]>,
        manifest_bytes: Option<&[u8]>,
    ) -> Result<Signer> {
        if manifest.signature.is_none() {
            return match &*self.unsigned_capsules.read().await {
                UnsignedCapsules::Allowed(_) => {
                    tracing::warn!(
                        "Unsigned capsule '{}' allowed because dev_mode=true",
                        manifest.name
                    );
                    Ok(Signer::UnsignedDev)
                }
                // An agent is named by the key that signed it. The installed
                // release has no signer DID yet,
                // so an agent declared there is refused, failing closed.
                UnsignedCapsules::InstalledRelease(_) if manifest.agent.is_some() => {
                    Err(ElastosError::InvalidManifest(format!(
                        "Capsule '{}' declares an agent but no trusted key signed it",
                        manifest.name
                    )))
                }
                UnsignedCapsules::InstalledRelease(data_dir) => {
                    crate::setup::verify_installed_release_capsule(data_dir, &manifest.name, path)
                        .map_err(|e| {
                            ElastosError::InvalidManifest(format!(
                                "Capsule '{}' is unsigned and not from the installed signed release: {e:#}",
                                manifest.name
                            ))
                        })
                        .map(|()| Signer::InstalledRelease)
                }
                UnsignedCapsules::Refused(_) => Err(ElastosError::InvalidManifest(format!(
                    "Capsule '{}' is unsigned; only a source or development Home with dev_mode = true runs unsigned capsules",
                    manifest.name
                ))),
            };
        }

        #[cfg(test)]
        self.live_run_await("signature").await;
        let pinned_keys = self.publisher_keys().await;
        let verifier = self.trust_now().await;

        if verifier.trusted_key_count() == 0 {
            return Err(ElastosError::InvalidManifest(
                "Capsule signature verification has no trusted keys configured".into(),
            ));
        }

        // Hash the entrypoint: the bytes already read for a component, the file otherwise.
        let content_hash = match admitted {
            Some(bytes) => hash_content(bytes),
            None => {
                let entrypoint_path = path.join(&manifest.entrypoint);
                hash_content(&tokio::fs::read(&entrypoint_path).await.map_err(|e| {
                    ElastosError::InvalidManifest(format!(
                        "Failed to read entrypoint {}: {}",
                        manifest.entrypoint, e
                    ))
                })?)
            }
        };

        // A pin is part of the signed bytes. Verify that text before the
        // ordinary manifest, which has the pin taken off, is what we check.
        let manifest_path = path.join("capsule.json");
        let read;
        let bytes = match manifest_bytes {
            Some(bytes) => bytes,
            None => {
                read = tokio::fs::read(&manifest_path).await.map_err(|error| {
                    ElastosError::InvalidManifest(format!("Failed to read capsule.json: {error}"))
                })?;
                &read
            }
        };
        let parsed = crate::bundle_admission::ordinary_manifest(bytes)
            .map_err(|error| ElastosError::InvalidManifest(error.to_string()))?;
        if serde_json::to_value(&parsed).ok() != serde_json::to_value(manifest).ok() {
            return Err(ElastosError::InvalidManifest(
                "Capsule manifest differs from the admitted bytes".into(),
            ));
        }
        if crate::agent_admission::manifest_has_pins(bytes) {
            let Some(key) = crate::agent_admission::manifest_signed_by_release(
                &verifier,
                bytes,
                &content_hash,
                Some(&pinned_keys),
            ) else {
                return Err(ElastosError::InvalidManifest(
                    "Capsule signature verification failed".into(),
                ));
            };
            let did = crate::crypto::encode_did_key(&key)
                .map_err(|e| ElastosError::InvalidManifest(e.to_string()))?;
            return Ok(Signer::Key { did });
        }

        // Verify signature; the matched trusted key names the signer.
        let Some(key) = verifier.verify_capsule(manifest, &content_hash)? else {
            return Err(ElastosError::InvalidManifest(
                "Capsule signature verification failed".into(),
            ));
        };
        if matches!(
            &*self.unsigned_capsules.read().await,
            UnsignedCapsules::InstalledRelease(_)
        ) && !pinned_keys.contains(&key)
        {
            return Err(ElastosError::InvalidManifest(
                "Capsule signature verification failed for the installed publisher".into(),
            ));
        }
        let did = crate::crypto::encode_did_key(&key)
            .map_err(|e| ElastosError::InvalidManifest(e.to_string()))?;

        tracing::info!("Capsule signature verified successfully by {}", did);
        Ok(Signer::Key { did })
    }

    /// Stop a running capsule
    pub async fn stop(&self, handle: &CapsuleHandle) -> Result<()> {
        // Find the provider that supports this capsule type
        let provider = self
            .get_provider_for_manifest(&handle.manifest)
            .ok_or_else(|| {
                ElastosError::Compute(format!(
                    "No compute provider supports capsule type: {:?}",
                    handle.manifest.capsule_type
                ))
            })?;

        provider.stop(handle).await?;
        self.unlisted_apps().remove(&handle.id.0);
        Ok(())
    }

    fn unlisted_apps(&self) -> std::sync::MutexGuard<'_, UnlistedApps> {
        self.unlisted.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Ends every app without a row, as a Home lock does with the others.
    pub async fn stop_unlisted_apps(&self) -> bool {
        let apps = self.unlisted_apps().values().cloned().collect();
        self.stop_unlisted(apps).await
    }

    async fn stop_unlisted(
        &self,
        apps: Vec<(Arc<dyn ComputeProvider>, CapsuleHandle, BundleMembers)>,
    ) -> bool {
        let stops = apps.iter().map(|(provider, handle, _)| async move {
            let stopped = provider.stop(handle).await.is_ok();
            if stopped {
                self.unlisted_apps().remove(&handle.id.0);
            }
            stopped
        });
        (futures_util::future::join_all(stops).await)
            .into_iter()
            .all(|stopped| stopped)
    }

    /// Register a running capsule with the runtime
    ///
    /// This is used by external code (like main.rs for MicroVM capsules) to
    /// register capsules that weren't started through Runtime's run_* methods.
    pub async fn register_capsule(&self, info: RunningCapsuleInfo) {
        #[cfg(test)]
        self.live_run_await("register").await;
        let removed = {
            let mut capsules = self.running_capsules.write().await;
            let removed = prune_ended(&mut capsules, std::time::Instant::now());
            tracing::info!("Registered capsule '{}' with ID: {}", info.name, info.id);
            capsules.insert(info.id.clone(), info);
            removed
        };
        self.purge_unknown_sessions(&removed);
    }

    /// Unregister a capsule from the runtime
    pub async fn unregister_capsule(&self, id: &str) {
        let removed = {
            let mut capsules = self.running_capsules.write().await;
            let removed = capsules.remove(id).is_some();
            if removed {
                tracing::info!("Unregistered capsule: {}", id);
            }
            removed
        };
        if removed {
            self.purge_unknown_sessions(&[id.to_string()]);
        }
    }

    /// Whether this Runtime was given an instance authority. `None` revokes
    /// nothing and still reports success from the instance end.
    #[cfg(test)]
    pub(crate) fn instance_authority_is_set(&self) -> bool {
        self.instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .is_some()
    }

    /// The plane's own pending store and capability manager, when the
    /// authority was installed. Startup uses this to see whether a sent
    /// grant is still live.
    pub(crate) fn instance_authority_plane(
        &self,
    ) -> Option<(
        Arc<elastos_runtime::capability::pending::PendingRequestStore>,
        Arc<elastos_runtime::capability::CapabilityManager>,
        std::path::PathBuf,
    )> {
        self.instance_authority
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .map(|authority| {
                (
                    Arc::clone(&authority.pending_store),
                    Arc::clone(&authority.capability_manager),
                    authority.data_dir.clone(),
                )
            })
    }

    /// List capsules by id, omitting settled starts reported as errors. An entry that ended
    /// more than [`ENDED_CAPSULE_RETENTION`] ago leaves the listing here. An
    /// unsettled entry stays until its revocation is saved, up to
    /// [`UNSETTLED_ENDED_CAP`].
    pub async fn list_capsules(&self) -> Vec<RunningCapsuleInfo> {
        if let Some(component) = &self.component_provider {
            component.reap_joined_residents().await;
        }
        self.list_capsules_pruning_at(std::time::Instant::now())
            .await
    }

    /// Test the retention boundary without waiting for the clock.
    #[cfg(test)]
    pub(crate) async fn list_capsules_at(
        &self,
        now: std::time::Instant,
    ) -> Vec<RunningCapsuleInfo> {
        self.list_capsules_pruning_at(now).await
    }

    async fn list_capsules_pruning_at(&self, now: std::time::Instant) -> Vec<RunningCapsuleInfo> {
        let (listed, removed) = {
            let mut capsules = self.running_capsules.write().await;
            let removed = prune_ended(&mut capsules, now);
            let mut listed: Vec<RunningCapsuleInfo> = capsules.values().cloned().collect();
            // DELETE can still look up a stopped app by id after the launch
            // reported that it did not open. Only unsettled ends stay listed.
            let openings = self.openings.lock().unwrap_or_else(|err| err.into_inner());
            listed.retain(|row| {
                let reported = openings.get(&row.id).is_some_and(|opening| {
                    opening.shown && matches!(&*opening.answer.borrow(), Some(Err(_)))
                });
                !reported || !row.authority_settled
            });
            drop(openings);
            listed.sort_by(|left, right| left.id.cmp(&right.id));
            (listed, removed)
        };
        self.purge_unknown_sessions(&removed);
        listed
    }

    /// Whether `id` is still running. A lock that is busy counts as running,
    /// so a startup pass does not close that instance's plan.
    pub(crate) fn capsule_is_running(&self, id: &str) -> bool {
        match self.running_capsules.try_read() {
            Ok(capsules) => capsules.get(id).is_some_and(|info| info.ended_at.is_none()),
            Err(_) => true,
        }
    }

    /// Get a specific capsule by ID
    pub async fn get_capsule(&self, id: &str) -> Option<RunningCapsuleInfo> {
        let (info, removed) = {
            let mut capsules = self.running_capsules.write().await;
            let removed = prune_ended(&mut capsules, std::time::Instant::now());
            let info = capsules.get(id).cloned();
            (info, removed)
        };
        self.purge_unknown_sessions(&removed);
        info
    }

    /// Waits until this activation's entry says that it ended, and returns the
    /// entry. None: it is off the list already.
    pub(crate) async fn until_ended(&self, id: &str) -> Option<RunningCapsuleInfo> {
        loop {
            // Registered before the entry is read, so no end is missed.
            let ended = CAPSULE_ENDED.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            let info = self.get_capsule(id).await;
            if info.as_ref().is_none_or(|info| info.ended_at.is_some()) {
                return info;
            }
            #[cfg(all(test, unix))]
            pause_watch(&self.plant_key(), "waiting-for-end").await;
            ended.await;
        }
    }

    /// Drops names whose purge time has come. A live session's name has none.
    /// The registry lock is not held.
    fn purge_unknown_sessions(&self, session_ids: &[String]) {
        if session_ids.is_empty() {
            return;
        }
        let mut book = plan_book(&self.plan_book);
        for session_id in session_ids {
            purge_unknown_session(&mut book, session_id);
        }
    }

    /// The mark, then the cause. Both land before this returns, and nothing
    /// here awaits. The provider has already answered `Ok`, or there was no
    /// provider call.
    fn commit_staged_stop(&self, ticket: OpenStop, agent_id: Option<String>) {
        let mut marks = self
            .stop_marks
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(agent_id) = agent_id {
            marks.requested.insert(agent_id);
        }
        ticket.commit();
    }

    #[cfg(unix)]
    pub(crate) async fn lock_active_home_state(&self) -> bool {
        plan_book(&self.plan_book).mark_all_stopping();
        // What a person had open is gone at once, and no app is prepared.
        self.forget_kept_launches();
        self.forget_prepared_apps();
        // One stop per active app in this snapshot. Release the registry
        // before provider calls and attempt every stop even after a failure.
        let snapshot = self.list_capsules().await;
        let live = snapshot.iter().filter(|row| row.ended_at.is_none());
        let apps = futures_util::future::join_all(live.map(|row| self.end_for_lock(&row.id)));
        let machines = async {
            match self.machines.get() {
                Some(machines) => machines.stop_apps().await,
                None => true,
            }
        };
        let left = self.runs_left.end_again();
        // The runs of an app without a stop of its own, as one in a machine.
        let others = async {
            let home = {
                let authority = self.instance_authority.read();
                let authority = authority.unwrap_or_else(|err| err.into_inner());
                authority.as_ref().map(|held| held.data_dir.clone())
            };
            match home {
                Some(home) => crate::model_runs::pages_end_with_home(&home).await,
                None => true,
            }
        };
        let (apps, unlisted, machines, (), others) =
            tokio::join!(apps, self.stop_unlisted_apps(), machines, left, others);
        let guests = self.component_provider.as_deref();
        (self.shared_files.end_all(&self.host_state(), guests)).await;
        let runs = others && self.runs_left.is_empty();
        runs && unlisted && machines && apps.into_iter().all(|ended| ended)
    }

    /// Whether this app has ended. One that breaks off its own stop has: its
    /// process is gone then. It does not decide whether the lock succeeded.
    #[cfg(unix)]
    async fn end_for_lock(&self, id: &str) -> bool {
        let row = match self.stop_capsule_with_reason(id, "Home locked").await {
            Ok(row) => row,
            Err(error) => {
                tracing::warn!(%error, "an app did not end as asked when Home locked");
                let ended = self.wait_ended(id);
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), ended).await;
                self.get_capsule(id).await
            }
        };
        row.is_none_or(|row| row.ended_at.is_some())
    }

    /// Stop a capsule by its ID, with the reason `user`: the route without a
    /// body. See [`Self::stop_capsule_with_reason`].
    pub async fn stop_capsule_by_id(&self, id: &str) -> Result<Option<RunningCapsuleInfo>> {
        self.stop_capsule_with_reason(id, "user").await
    }

    /// Stop a capsule by its ID with this reason (M1-R A10-R). A detached
    /// activation is ended by its own watcher, the one place an activation
    /// ends: this records the reason, raises the flag the bridge's wait loop
    /// reads, gives the compute provider the stop its epoch callback reads,
    /// and waits for that end. The entry is then `stopped` with cause
    /// `stopped: <reason>` and is kept for [`ENDED_CAPSULE_RETENTION`], unless
    /// the guest ended for its own reason first, or an earlier stop's reason
    /// was recorded first: then the entry says so.
    ///
    /// Returns the entry as the stop leaves it, or `None` if the id is not
    /// registered. A stop of an ending or ended activation changes nothing
    /// and returns the outcome its one end recorded. An activation with no
    /// stop request (a capsule registered with a handle by its launcher) is
    /// stopped and unregistered as before.
    pub async fn stop_capsule_with_reason(
        &self,
        id: &str,
        reason: &str,
    ) -> Result<Option<RunningCapsuleInfo>> {
        // The entry and its stop request are read under one lock: the end
        // takes the request away only after the entry records `ended_at`, so
        // an entry not ended here still has its request if a watcher ends it.
        let (info, stop) = {
            let capsules = self.running_capsules.read().await;
            let Some(info) = capsules.get(id).cloned() else {
                return Ok(None);
            };
            let stops = self
                .activation_stops
                .read()
                .unwrap_or_else(|err| err.into_inner());
            (info, stops.get(id).cloned())
        };
        if info.ended_at.is_some() {
            // The row has already ended. Close the plan instance if that end
            // did not. A running row is not closed on the way into this call.
            plan_book(&self.plan_book).mark_stopping(id);
            return Ok(Some(info));
        }

        // A guest in guest code, its start function included, is trapped by
        // its epoch callback, which reads this provider's stop flag; a
        // component not yet started is taken away, so its start ends as
        // stopped before it runs. A guest inside a bridge call leaves that
        // call through the stop's own flag, which the bridge checks.
        let provider = info
            .handle
            .as_ref()
            .and_then(|handle| Some((handle, self.get_provider_for_manifest(&handle.manifest)?)));

        let Some(stop) = stop else {
            // No watcher holds this activation: stop it through its provider
            // and take its entry away, as before. A stop that fails still
            // closes the plan instance: the owner asked to stop, so a later
            // dispatch cannot run under that failed stop.
            if let Some((handle, provider)) = provider {
                tracing::info!("Stopping capsule '{}' ({})", info.name, id);
                #[cfg(test)]
                self.note_provider_stop_call();
                let stopped = provider.stop(handle).await;
                #[cfg(test)]
                let stopped = if stopped.is_ok() && self.take_failing_capsule_stop(id) {
                    Err(ElastosError::Compute("provider stop failed".into()))
                } else {
                    stopped
                };
                if let Err(error) = stopped {
                    plan_book(&self.plan_book).mark_stopping(id);
                    return Err(error);
                }
            }
            // This call removes the row. The end is decided here, for this session.
            plan_book(&self.plan_book).mark_stopping(id);
            self.unregister_capsule(id).await;
            return Ok(Some(RunningCapsuleInfo {
                status: CAPSULE_STOPPED.to_string(),
                ended_at: Some(std::time::Instant::now()),
                ..info
            }));
        };

        // The cause and the flag are written when this caller's provider stop
        // has succeeded. A drop or a failure before that withdraws only this
        // ticket. The agent's stop mark is stored in that same commit, before
        // the cause is published and before the wait for the end.
        let ticket = OpenStop::stage(&stop, reason);
        // The session is read before the provider answers. The mark itself is
        // written after `Ok`, under `stop_marks`, with no await between them.
        let marked_agent = self
            .agent_launches
            .lock()
            .await
            .sessions
            .get(id)
            .map(|record| record.agent_id.clone());
        if let Some((handle, provider)) = provider {
            tracing::info!("Stopping capsule '{}' ({})", info.name, id);
            #[cfg(test)]
            self.note_provider_stop_call();
            #[cfg(all(test, unix))]
            self.pause_during_provider_stop(id).await;
            let stopped = provider.stop(handle).await;
            #[cfg(test)]
            let stopped = if stopped.is_ok() && self.take_failing_capsule_stop(id) {
                Err(ElastosError::Compute("provider stop failed".into()))
            } else {
                stopped
            };
            stopped?;
        }
        // A test holds the window after the provider's `Ok` and before the
        // commit. The product path does not await here.
        #[cfg(all(test, unix))]
        self.pause_before_stop_commit(id).await;
        // The stop mark became synchronous: it lives on `stop_marks`, and
        // this writes it before the cause. Nothing awaits between the
        // provider's `Ok` and that commit. Start still takes the launch
        // gate first, then this mutex.
        self.commit_staged_stop(ticket, marked_agent);
        // The old await was the launch lock on this line. The pause is that
        // await, and the commit above has already run.
        #[cfg(all(test, unix))]
        self.pause_after_committed_stop(id).await;
        self.wait_ended(id).await;
        // The end happened, whatever its recorded status and cause: the
        // entry the list serves says which, and a stop whose guest ran to its
        // own ending is still a stop that left nothing running.
        Ok(self.get_capsule(id).await)
    }

    /// Waits until the registry records this activation's end, or until the
    /// wait bound passes. The worker's own deadline is 10 s; the bridge's
    /// longest wait is 30 s.
    async fn wait_ended(&self, id: &str) {
        #[cfg(test)]
        let bound = self.test_stop_wait_bound();
        #[cfg(not(test))]
        let bound = std::time::Duration::from_secs(40);
        let deadline = std::time::Instant::now() + bound;
        loop {
            let ended = self
                .get_capsule(id)
                .await
                .map(|info| info.ended_at.is_some())
                .unwrap_or(true);
            if ended || std::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

/// Whether a table still holds this id. A poisoned lock still holds its map,
/// as every reader here assumes.
#[cfg(test)]
fn table_holds<T>(table: &StdRwLock<HashMap<String, T>>, id: &str) -> bool {
    table
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .contains_key(id)
}

#[cfg(test)]
fn live_thread_count() -> u32 {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc/self/task")
            .map(|entries| entries.filter(|entry| entry.is_ok()).count() as u32)
            .unwrap_or(0)
    }
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn mach_task_self() -> libc::mach_port_t;
        }
        // SAFETY: `mach_task_self` is this process. `task_threads` writes a
        // kernel array that this function releases with `vm_deallocate`.
        unsafe {
            let mut list: libc::thread_act_array_t = std::ptr::null_mut();
            let mut count: libc::mach_msg_type_number_t = 0;
            let task = mach_task_self();
            let kr = libc::task_threads(task, &mut list, &mut count);
            if kr == 0 && !list.is_null() {
                let bytes =
                    (count as usize).saturating_mul(std::mem::size_of::<libc::thread_act_t>());
                libc::vm_deallocate(task, list as libc::vm_address_t, bytes as libc::vm_size_t);
            }
            count
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use async_trait::async_trait;
    use elastos_common::{
        elastos_bus_v1_wit_sha256, CapsuleId, CapsuleManifest, CapsuleRole, CapsuleStatus,
        CapsuleType, Permissions, ResourceLimits, ELASTOS_BUS_V1_CONTRACT, SCHEMA_V1,
    };
    use elastos_compute::{CapsuleInfo, ComputeProvider};
    use elastos_runtime::capability::pending::GrantDuration;
    #[cfg(unix)]
    use elastos_runtime::capability::Settler;
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore, TokenConstraints};
    use elastos_runtime::primitives::audit::{AuditEvent, AuditLog};
    use elastos_runtime::primitives::metrics::MetricsManager;
    use elastos_runtime::provider::{
        Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
    };
    use elastos_storage::providers::LocalFSProvider;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Mutex;
    use wasm_encoder::{
        Component, ComponentImportSection, ComponentTypeRef as EncodedComponentTypeRef,
        ComponentTypeSection, InstanceType,
    };

    pub(super) fn documents_register_should_yield() -> bool {
        DOCUMENTS_REGISTER_YIELD.load(Ordering::SeqCst)
    }

    static DOCUMENTS_REGISTER_YIELD: AtomicBool = AtomicBool::new(false);

    // Its only caller, documents_concurrent_opens_keep_one_resident_and_a_frame, is Unix-only.
    #[cfg(unix)]
    struct DocumentsRegisterYieldGuard;

    #[cfg(unix)]
    impl Drop for DocumentsRegisterYieldGuard {
        fn drop(&mut self) {
            DOCUMENTS_REGISTER_YIELD.store(false, Ordering::SeqCst);
        }
    }

    #[cfg(unix)]
    impl DocumentsRegisterYieldGuard {
        fn arm() -> Self {
            DOCUMENTS_REGISTER_YIELD.store(true, Ordering::SeqCst);
            Self
        }
    }

    #[test]
    fn the_host_panic_plant_starts_clear() {
        assert!(!PLANT_HOST_PANIC.load(Ordering::Acquire));
        #[cfg(unix)]
        {
            let _served = Runtime::served_model_answer;
            let _ = _served;
        }
        assert!(!HOST_PANIC_HOLD.load(Ordering::Acquire));
        assert!(!HOST_PANIC_RELEASE.load(Ordering::Acquire));
        // The planters stay distinct and uncalled. Calling one here would arm
        // a guest that shares this process. A default test build still names
        // them, so they are not dead code when the agents feature is off.
        assert!(!std::ptr::fn_addr_eq(
            plant_host_panic as fn(),
            hold_planted_host_panic as fn()
        ));
        assert!(!std::ptr::fn_addr_eq(
            hold_planted_host_panic as fn(),
            release_planted_host_panic as fn()
        ));
    }

    #[tokio::test]
    async fn a_new_runtime_has_no_instance_authority() {
        let (runtime, _dir) = test_runtime().await;
        assert!(!runtime.instance_authority_is_set());
        assert!(runtime.instance_authority_plane().is_none());
    }

    #[tokio::test]
    async fn an_unset_instance_authority_revokes_nothing_and_succeeds() {
        let audit = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = std::sync::Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let manager = std::sync::Arc::new(elastos_runtime::capability::CapabilityManager::new(
            store,
            audit.clone(),
            std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = std::sync::Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit),
        );
        let session = "capsule:none";
        let resource =
            elastos_runtime::capability::ResourceId::new("localhost://UsersAI/notes/journal");
        let request = pending
            .create_request_with_reason(
                elastos_runtime::session::SessionId::from_string(session),
                resource.clone(),
                elastos_runtime::capability::Action::Write,
                "store a note".to_string(),
            )
            .await;
        let token = manager.grant(
            session,
            resource,
            elastos_runtime::capability::Action::Write,
            elastos_runtime::capability::TokenConstraints::default(),
            None,
        );
        pending
            .grant_request(
                request.id.as_str(),
                token.clone(),
                elastos_runtime::capability::pending::GrantDuration::Session,
            )
            .await
            .unwrap();
        let unset = super::settle_instance_authority(None, session, "stopped", None, None).await;
        assert!(unset.is_ok(), "{unset:?}");
        assert!(manager.can_still_validate(&token).await);
        let dir = tempfile::tempdir().unwrap();
        let authority = super::InstanceAuthority {
            pending_store: pending,
            capability_manager: std::sync::Arc::clone(&manager),
            data_dir: dir.path().to_path_buf(),
            persist_revocations: true,
        };
        let set =
            super::settle_instance_authority(Some(&authority), session, "stopped", None, None)
                .await;
        assert!(set.is_ok(), "{set:?}");
        assert!(!manager.can_still_validate(&token).await);
    }

    static LAUNCH_RELEASE_PLANT: StdMutex<Option<String>> = StdMutex::new(None);

    /// The next ceiling read for `capsule_id` drops that entry first.
    #[cfg(all(test, unix))]
    pub(crate) fn arm_launch_release_plant(capsule_id: &str) {
        *LAUNCH_RELEASE_PLANT
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(capsule_id.to_string());
    }

    pub(crate) fn consume_launch_release_plant(capsule_id: &str) -> bool {
        let mut planted = LAUNCH_RELEASE_PLANT
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if planted.as_deref() == Some(capsule_id) {
            *planted = None;
            true
        } else {
            false
        }
    }

    /// A ceiling held for `capsule_id`, so a later read can release it.
    #[cfg(all(test, unix))]
    pub(crate) struct PlantedModelLaunch {
        capsule_id: String,
        ceilings: Arc<StdRwLock<HashMap<String, AgentModelCeiling>>>,
        account: Arc<ModelBudget>,
        offers: Arc<StdRwLock<HashMap<String, crate::resource_bridge::ModelOfferBound>>>,
    }

    #[cfg(all(test, unix))]
    pub(crate) fn plant_held_model_launch(
        capsule_id: &str,
        agent_id: &str,
        ceiling: u64,
    ) -> PlantedModelLaunch {
        let ceilings = Arc::new(StdRwLock::new(HashMap::new()));
        ceilings
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(
                capsule_id.to_string(),
                AgentModelCeiling {
                    ceiling,
                    key: AgentKey::for_test(agent_id),
                },
            );
        PlantedModelLaunch {
            capsule_id: capsule_id.to_string(),
            ceilings,
            account: Arc::new(ModelBudget::new()),
            offers: Arc::new(StdRwLock::new(HashMap::new())),
        }
    }

    /// The account read the hostcall uses, including a planted release.
    #[cfg(all(test, unix))]
    pub(crate) fn read_planted_model_launch(
        planted: &PlantedModelLaunch,
    ) -> (
        Option<u64>,
        Option<crate::resource_bridge::ModelDispatchBudget>,
    ) {
        Runtime::model_dispatch_budget(
            &planted.capsule_id,
            &planted.ceilings,
            &planted.account,
            &planted.offers,
        )
    }

    /// The registry setup stores the Home on the budget. The budget rows bind
    /// a home themselves, so this row is the one that reads that setup.
    #[tokio::test]
    async fn set_provider_registry_binds_the_model_budget_to_the_home() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("home");
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Runtime::with_providers_and_component(storage, Vec::new(), None);
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit_log));
        runtime
            .set_provider_registry(
                Arc::new(ProviderRegistry::new()),
                capability_manager,
                pending_store,
                data_dir.clone(),
            )
            .await;
        assert_eq!(runtime.model_budget.bound_home_for_test(), Some(data_dir));
    }

    #[tokio::test]
    async fn registry_budget_bind_worker_panic_refuses_model_work() {
        use crate::model_budget::{AgentKey, Refusal, RunKey, HOME_BIND_FAILED};
        let (runtime, home) = test_runtime().await;
        let agent = AgentKey::for_test("agent:bind-panic");
        runtime.model_budget.open(&agent, 100).unwrap();
        runtime.model_budget.arm_bind_home_panic_for_test();
        let audit = Arc::new(AuditLog::new());
        let capabilities = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit));
        runtime
            .set_provider_registry(
                Arc::new(ProviderRegistry::new()),
                capabilities,
                pending,
                home.path().join("home"),
            )
            .await;
        let run = RunKey::of(
            &elastos_model_contract::RuntimeCreateBinding {
                schema: "elastos.runtime.create/v1".into(),
                principal_id: "agent:bind-panic".into(),
                session_id: "instance:1".into(),
                capsule_id: "pkg:agent-host".into(),
                grant_id: "cap:1".into(),
                request_id: "request:bind-panic".into(),
                offer_id: "offer:fixture".into(),
                operation: "runs_create".into(),
                input_hash: "sha256:00".into(),
            },
            "sha256:revision",
        );
        let refused = Err(Refusal::Record(HOME_BIND_FAILED));
        assert_eq!(runtime.model_budget.open(&agent, 100), refused);
        assert_eq!(
            runtime.model_budget.reserve(&agent, &run, 1),
            Err(Refusal::Record(HOME_BIND_FAILED))
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn registry_budget_bind_progress() {
        let (runtime, home) = test_runtime().await;
        let audit = Arc::new(AuditLog::new());
        let capabilities = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit));
        crate::model_budget::assert_file_progress(
            &runtime.model_budget.before_bind_home,
            runtime.set_provider_registry(
                Arc::new(ProviderRegistry::new()),
                capabilities,
                pending,
                home.path().join("home"),
            ),
        )
        .await;
        assert_eq!(
            runtime.model_budget.bound_home_for_test(),
            Some(home.path().join("home"))
        );
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn admission_budget_open_progress() {
        let (runtime, home) = test_runtime().await;
        let admission = crate::agent_admission::AdmissionContext::for_test("test-agent")
            .with_model_ceiling_for_test(100);
        let result = crate::model_budget::assert_file_progress(
            &runtime.model_budget.before_open,
            runtime.run_local_admitted_mode(
                home.path(),
                Vec::new(),
                admission,
                LaunchMode::bounded(),
                None,
            ),
        )
        .await;
        assert!(
            result.is_err(),
            "empty component refuses after opening the budget"
        );
    }

    /// Within one process, one Home has one plan book for dispatch and Stop.
    /// A second live book fails. The installed two-process path runs no agent
    /// today and its proof comes with the package.
    #[tokio::test]
    async fn one_home_refuses_a_second_runtime_for_plan_dispatch_and_stop() {
        let bridge = include_str!("resource_bridge.rs");
        assert!(
            bridge.contains("wire_home_runtime(data_dir, book)"),
            "plan dispatch does not use this process's plan book"
        );
        let server = include_str!("api/server.rs");
        assert!(
            server.contains("wire_home_runtime(home, &runtime.plan_book)"),
            "Stop's router does not use this process's plan book"
        );
        let gateway = include_str!("api/gateway_server.rs");
        assert!(
            !gateway.contains("wire_home_runtime"),
            "the gateway process wires a Home runtime"
        );
        let limit = "The installed two-process path runs no agent today and its proof comes with the package.";
        let notes = include_str!("api/routes/tests/instance_storage_rows.rs");
        assert!(notes.contains(limit) && notes.contains("Within one process"));
        assert!(!notes.contains("gateway's one Runtime"));
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("home");
        std::fs::create_dir_all(&data_dir).unwrap();
        let storage = |name: &str| {
            let path = temp.path().join(name);
            async move { Arc::new(LocalFSProvider::new(path).await.unwrap()) }
        };
        let first =
            Runtime::with_providers_and_component(storage("storage-a").await, Vec::new(), None);
        let second =
            Runtime::with_providers_and_component(storage("storage-b").await, Vec::new(), None);
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            Arc::clone(&audit_log),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit_log));
        first
            .set_provider_registry(
                Arc::new(ProviderRegistry::new()),
                capability_manager,
                pending_store,
                data_dir.clone(),
            )
            .await;
        wire_home_runtime(&data_dir, &first.plan_book);
        let split = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wire_home_runtime(&data_dir, &second.plan_book);
        }));
        let err = split.expect_err("a second Runtime was accepted for one Home");
        let message = err.downcast_ref::<&str>().copied().unwrap_or("");
        assert!(message.contains("within one process"), "{message}");
    }

    /// A counter that wraps does not reuse an id a hung call still holds.
    #[tokio::test]
    async fn wrapping_ids_skip_occupied_slots() {
        let stop = ActivationStop::new(Some(std::path::PathBuf::from("/plan-wait-unit-test")));
        {
            let mut calls = stop.calls.lock().unwrap_or_else(|err| err.into_inner());
            calls.open.insert(0);
            calls.open.insert(1);
        }
        let ticket = stop.open_id();
        assert_eq!(ticket, 2);
        stop.withdraw(ticket);
        {
            let calls = stop.calls.lock().unwrap_or_else(|err| err.into_inner());
            assert!(calls.open.contains(&0) && calls.open.contains(&1));
            assert!(!calls.open.contains(&ticket));
        }

        let mut runs = AgentLiveRuns {
            next: 0,
            ..Default::default()
        };
        {
            let held = runs.tokens.entry("agent".to_string()).or_default();
            held.insert(0);
            held.insert(1);
        }
        let token = runs.admit("agent");
        assert_eq!(token, 2);
        runs.clear("agent", token);
        let set = runs
            .tokens
            .get("agent")
            .expect("the hung live-run tokens stay");
        assert!(set.contains(&0) && set.contains(&1));
        assert!(!set.contains(&token));

        let book = new_plan_book();
        {
            let mut locked = plan_book(&book);
            locked.next = 0;
            locked.instances.insert(
                "session".to_string(),
                PlanInstance {
                    agent_id: "agent".to_string(),
                    stopping: false,
                    locked: false,
                },
            );
            for id in [0_u64, 1] {
                locked.inflight.insert(
                    id,
                    PlanFlight {
                        session_id: "session".to_string(),
                        agent_id: "agent".to_string(),
                        request_id: format!("hung-{id}"),
                    },
                );
            }
        }
        let guard = Runtime::try_enter_plan_effect(&book, "session", "agent", "fresh-wrap-r12")
            .expect("the session is open");
        let fresh = guard.id;
        assert_eq!(fresh, 2);
        guard.release();
        {
            let locked = plan_book(&book);
            assert_eq!(
                locked
                    .inflight
                    .get(&0)
                    .map(|flight| flight.request_id.as_str()),
                Some("hung-0")
            );
            assert_eq!(
                locked
                    .inflight
                    .get(&1)
                    .map(|flight| flight.request_id.as_str()),
                Some("hung-1")
            );
            assert!(!locked.inflight.contains_key(&fresh));
        }

        let (runtime, _dir) = test_runtime().await;
        let runtime = Arc::new(runtime);
        {
            let mut marks = runtime
                .stop_marks
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            marks.next = 0;
            let set = marks.tokens.entry("agent".to_string()).or_default();
            set.insert(0);
            set.insert(1);
        }
        let guard = runtime.begin_agent_stop("agent").await;
        assert_eq!(guard.token, 2);
        drop(guard);
        let marks = runtime
            .stop_marks
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let set = marks
            .tokens
            .get("agent")
            .expect("the hung stop tokens stay");
        assert!(set.contains(&0) && set.contains(&1));
        assert!(!set.contains(&2));
    }

    impl Runtime {
        /// How many per-agent turns this runtime still holds.
        pub(crate) fn launch_turn_count_for_test(&self) -> usize {
            self.launch_turns
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .len()
        }

        /// Gives `planted_id` the model account and manifest ceiling `live_id`
        /// already holds. This does not Start the planted session and does not
        /// admit a live run.
        pub(crate) fn share_agent_model_account_for_test(&self, live_id: &str, planted_id: &str) {
            let held = self
                .bridge_model_token_ceilings
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .get(live_id)
                .cloned()
                .expect("the live run holds this agent's model account");
            self.bridge_model_token_ceilings
                .write()
                .unwrap_or_else(|err| err.into_inner())
                .insert(planted_id.to_string(), held);
            let bounds = self
                .bridge_manifest_capabilities
                .read()
                .ok()
                .and_then(|guard| guard.get(live_id).cloned())
                .unwrap_or_default();
            if let Ok(mut guard) = self.bridge_manifest_capabilities.write() {
                guard.insert(planted_id.to_string(), bounds);
            }
        }

        /// What a spend by `other_principal` does on the model account this
        /// session holds. No account is `UnknownAgent`. An account whose key
        /// is a different agent is `RunForOtherAgent`. The caller is a Unix
        /// launch test.
        #[cfg(unix)]
        pub(crate) fn other_agent_model_spend(
            &self,
            session_id: &str,
            other_principal: &str,
        ) -> std::result::Result<(), crate::model_budget::Refusal> {
            use crate::model_budget::{Refusal, RunKey};
            use elastos_model_contract::RuntimeCreateBinding;
            let held = self
                .bridge_model_token_ceilings
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .get(session_id)
                .cloned();
            let Some(admission) = held else {
                return Err(Refusal::UnknownAgent);
            };
            let binding = RuntimeCreateBinding {
                schema: elastos_model_contract::RUNTIME_CREATE_BINDING_SCHEMA.to_string(),
                principal_id: other_principal.to_string(),
                session_id: session_id.to_string(),
                capsule_id: "capsule:probe".to_string(),
                grant_id: "grant:cross".to_string(),
                request_id: format!("request:{other_principal}"),
                offer_id: "offer:fixture".to_string(),
                operation: "text.generate".to_string(),
                input_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                    .to_string(),
            };
            let run = RunKey::of(&binding, "rev-test");
            self.model_budget
                .reserve(&admission.key, &run, 1)
                .map(|_| ())
        }

        /// The account [`Self::model_dispatch_budget`] would hand this capsule.
        pub(crate) fn model_dispatch_for_test(
            &self,
            capsule_id: &str,
        ) -> (
            Option<u64>,
            Option<crate::resource_bridge::ModelDispatchBudget>,
        ) {
            Self::model_dispatch_budget(
                capsule_id,
                &self.bridge_model_token_ceilings,
                &self.model_budget,
                &self.model_offer_bounds,
            )
        }

        /// The bridge context the hostcall builds for `capsule_id`, including the
        /// model account from [`Self::model_dispatch_budget`].
        pub(crate) async fn bridge_context_for_test(
            &self,
            capsule_id: &str,
            principal_id: Option<String>,
        ) -> crate::resource_bridge::BridgeContext {
            let registry = self
                .provider_registry
                .read()
                .await
                .clone()
                .and_then(|registry| registry.upgrade())
                .expect("the runtime has a provider registry");
            let authority = self
                .instance_authority
                .read()
                .unwrap_or_else(|err| err.into_inner())
                .clone()
                .expect("the runtime has its capability plane");
            let tables = self.bridge_tables_for_test(capsule_id);
            let (model_token_ceiling, model_budget) = self.model_dispatch_for_test(capsule_id);
            crate::resource_bridge::BridgeContext {
                provider_registry: registry,
                capability_manager: authority.capability_manager,
                pending_store: authority.pending_store,
                capsule_id: capsule_id.to_string(),
                session_id: capsule_id.to_string(),
                principal_id,
                principal_did: tables.principal_did,
                manifest_capabilities: tables.manifest_capabilities,
                data_dir: Some(authority.data_dir),
                launch: tables.launch,
                model_token_ceiling,
                model_budget,
                stop: tables.stop,
                host_state: None,
                plan_book: Some(Arc::clone(&self.plan_book)),
            }
        }
    }

    pub(crate) struct NoopComputeProvider;

    #[async_trait]
    impl ComputeProvider for NoopComputeProvider {
        async fn load(&self, _path: &Path, manifest: CapsuleManifest) -> Result<CapsuleHandle> {
            Ok(CapsuleHandle {
                id: CapsuleId::new("test-capsule"),
                manifest,
                args: Vec::new(),
            })
        }

        async fn start(&self, _handle: &CapsuleHandle) -> Result<()> {
            Ok(())
        }

        async fn stop(&self, _handle: &CapsuleHandle) -> Result<()> {
            Ok(())
        }

        async fn status(&self, _handle: &CapsuleHandle) -> Result<CapsuleStatus> {
            Ok(CapsuleStatus::Running)
        }

        async fn info(&self, handle: &CapsuleHandle) -> Result<CapsuleInfo> {
            Ok(CapsuleInfo {
                id: handle.id.clone(),
                name: handle.manifest.name.clone(),
                status: CapsuleStatus::Running,
                memory_used_mb: 0,
            })
        }

        fn supports(&self, _capsule_type: &CapsuleType) -> bool {
            true
        }
    }

    struct CountingComputeProvider {
        loads: Arc<AtomicUsize>,
    }

    #[derive(Default)]
    pub(crate) struct BusConformanceProvider {
        pub(crate) requests: Mutex<Vec<serde_json::Value>>,
    }

    #[async_trait]
    impl Provider for BusConformanceProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> std::result::Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "the Bus conformance provider accepts JSON dispatch only".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["test"]
        }

        fn name(&self) -> &'static str {
            "bus-v1-conformance"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> std::result::Result<serde_json::Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({"status": "ok"}))
        }
    }

    #[async_trait]
    impl ComputeProvider for CountingComputeProvider {
        async fn load(&self, _path: &Path, manifest: CapsuleManifest) -> Result<CapsuleHandle> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            Ok(CapsuleHandle {
                id: CapsuleId::new("counting-capsule"),
                manifest,
                args: Vec::new(),
            })
        }

        async fn start(&self, _handle: &CapsuleHandle) -> Result<()> {
            Ok(())
        }

        async fn stop(&self, _handle: &CapsuleHandle) -> Result<()> {
            Ok(())
        }

        async fn status(&self, _handle: &CapsuleHandle) -> Result<CapsuleStatus> {
            Ok(CapsuleStatus::Running)
        }

        async fn info(&self, handle: &CapsuleHandle) -> Result<CapsuleInfo> {
            Ok(CapsuleInfo {
                id: handle.id.clone(),
                name: handle.manifest.name.clone(),
                status: CapsuleStatus::Running,
                memory_used_mb: 0,
            })
        }

        fn supports(&self, _capsule_type: &CapsuleType) -> bool {
            true
        }
    }

    /// The map the launch entry fills: capsule id to ceiling.
    type Ceilings = Arc<StdRwLock<HashMap<String, Vec<AuthorityBound>>>>;

    /// Records, when a capsule starts, the ceiling the launch entry filled for it.
    #[derive(Default)]
    struct CeilingReadingProvider {
        ceilings: std::sync::OnceLock<Ceilings>,
        seen: std::sync::Mutex<Vec<Option<Vec<String>>>>,
    }

    #[async_trait]
    impl ComputeProvider for CeilingReadingProvider {
        async fn load(&self, _path: &Path, manifest: CapsuleManifest) -> Result<CapsuleHandle> {
            Ok(CapsuleHandle {
                id: CapsuleId::new("ceiling-capsule"),
                manifest,
                args: Vec::new(),
            })
        }

        async fn start(&self, handle: &CapsuleHandle) -> Result<()> {
            let ceilings = self.ceilings.get().unwrap().read().unwrap();
            let ceiling = ceilings.get(&handle.id.0);
            let ceiling = ceiling.map(|ceiling| ceiling.iter().map(ToString::to_string).collect());
            self.seen.lock().unwrap().push(ceiling);
            Ok(())
        }

        async fn stop(&self, _handle: &CapsuleHandle) -> Result<()> {
            Ok(())
        }

        async fn status(&self, _handle: &CapsuleHandle) -> Result<CapsuleStatus> {
            Ok(CapsuleStatus::Running)
        }

        async fn info(&self, handle: &CapsuleHandle) -> Result<CapsuleInfo> {
            Ok(CapsuleInfo {
                id: handle.id.clone(),
                name: handle.manifest.name.clone(),
                status: CapsuleStatus::Running,
                memory_used_mb: 0,
            })
        }

        fn supports(&self, _capsule_type: &CapsuleType) -> bool {
            true
        }
    }

    /// The launch entry fills a capsule's ceiling from the bounds function: a
    /// capability is its ceiling, for any action (the control), and a
    /// manifest whose only authority field is asks is started under those
    /// asks, each with its actions.
    #[tokio::test]
    async fn the_launch_entry_starts_a_manifest_with_asks_under_its_asks() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let provider = Arc::new(CeilingReadingProvider::default());
        let runtime = Runtime::new(storage, provider.clone());
        assert!(provider
            .ceilings
            .set(runtime.bridge_manifest_capabilities.clone())
            .is_ok());
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        let dir = temp_dir.path().join("asks-launch");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rootfs.ext4"), b"vm image bytes").unwrap();
        let mut with_capability = unsigned_manifest();
        with_capability.capsule_type = CapsuleType::MicroVM;
        with_capability.entrypoint = "rootfs.ext4".to_string();
        let mut with_asks = with_capability.clone();
        with_capability.capabilities = vec!["elastos://did/*".to_string()];
        with_asks.asks = vec![elastos_common::ManifestAsk {
            resource: "elastos://did/*".to_string(),
            actions: vec![elastos_common::AskAction::Read],
        }];
        for manifest in [with_capability, with_asks] {
            std::fs::write(
                dir.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            runtime.run_local(&dir, Vec::new()).await.unwrap();
        }
        assert_eq!(
            *provider.seen.lock().unwrap(),
            vec![
                Some(vec!["elastos://did/*".to_string()]),
                Some(vec!["elastos://did/* [read]".to_string()])
            ]
        );
    }

    /// A manifest whose viewer pin has no corresponding store entry.
    pub(crate) const PINNED_MANIFEST: &str = r#"{"schema":"elastos.capsule/v1","name":"pinned-fixture","version":"0.1.0","role":"app","type":"microvm","entrypoint":"rootfs.ext4","requires":[{"name":"viewer","kind":"capsule","cid":"bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"}]}"#;

    /// The same manifest with the pin taken out: the control of each row.
    pub(crate) fn unpinned_manifest() -> String {
        let pin = r#","cid":"bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy""#;
        assert_eq!(PINNED_MANIFEST.matches(pin).count(), 1);
        PINNED_MANIFEST.replace(pin, "")
    }

    /// Writes a capsule folder holding `manifest` and its entrypoint file.
    pub(crate) fn write_fixture_capsule(parent: &Path, manifest: &str) -> PathBuf {
        let dir = parent.join("pinned-fixture");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rootfs.ext4"), b"vm image bytes").unwrap();
        std::fs::write(dir.join("capsule.json"), manifest).unwrap();
        dir
    }

    /// A source Home can run the unpinned control, but cannot ignore a pin.
    #[tokio::test]
    async fn the_launch_entry_refuses_an_unadmitted_pinned_requirement() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let loads = Arc::new(AtomicUsize::new(0));
        let runtime = Runtime::new(
            storage,
            Arc::new(CountingComputeProvider {
                loads: loads.clone(),
            }),
        );
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        let dir = write_fixture_capsule(temp_dir.path(), PINNED_MANIFEST);
        let error = runtime.run_local(&dir, Vec::new()).await.unwrap_err();
        let expected = "Invalid manifest: pinned requirements need signed bundle admission";
        assert!(error.to_string().starts_with(expected), "{error}");
        assert_eq!(loads.load(Ordering::SeqCst), 0);

        write_fixture_capsule(temp_dir.path(), &unpinned_manifest());
        runtime.run_local(&dir, Vec::new()).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    /// What a provider saw when it was asked to start a capsule: the ceiling
    /// recorded for it, and the arguments on its handle.
    type SeenAtStart = (Option<Vec<String>>, Vec<String>);

    /// Records, at each start, the ceiling the launch entry filled for the
    /// capsule and the arguments on its handle; refuses the start when told to.
    #[derive(Default)]
    struct TailRecordingProvider {
        ceilings: std::sync::OnceLock<Ceilings>,
        starts: std::sync::Mutex<Vec<SeenAtStart>>,
        refuse: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl ComputeProvider for TailRecordingProvider {
        async fn load(&self, _path: &Path, manifest: CapsuleManifest) -> Result<CapsuleHandle> {
            Ok(CapsuleHandle {
                id: CapsuleId::new("tail-capsule"),
                manifest,
                args: Vec::new(),
            })
        }

        async fn start(&self, handle: &CapsuleHandle) -> Result<()> {
            let ceilings = self.ceilings.get().unwrap().read().unwrap();
            let ceiling = ceilings.get(&handle.id.0);
            let ceiling = ceiling.map(|ceiling| ceiling.iter().map(ToString::to_string).collect());
            self.starts
                .lock()
                .unwrap()
                .push((ceiling, handle.args.clone()));
            if self.refuse.load(Ordering::SeqCst) {
                return Err(ElastosError::Compute("refused by the test".to_string()));
            }
            Ok(())
        }

        async fn stop(&self, _handle: &CapsuleHandle) -> Result<()> {
            Ok(())
        }

        async fn status(&self, _handle: &CapsuleHandle) -> Result<CapsuleStatus> {
            Ok(CapsuleStatus::Running)
        }

        async fn info(&self, handle: &CapsuleHandle) -> Result<CapsuleInfo> {
            Ok(CapsuleInfo {
                id: handle.id.clone(),
                name: handle.manifest.name.clone(),
                status: CapsuleStatus::Running,
                memory_used_mb: 0,
            })
        }

        fn supports(&self, _capsule_type: &CapsuleType) -> bool {
            true
        }
    }

    /// The end of the folder start, asserted where it is called: while the
    /// provider starts the capsule, the ceiling recorded for it is its
    /// manifest's, and its handle carries the caller's arguments; when the
    /// start has ended, well or badly, no ceiling is left for it. Written
    /// before that end is shared with the start by CID, so that the move
    /// keeps each of these.
    #[tokio::test]
    async fn the_folder_start_records_the_ceiling_hands_over_the_args_and_clears_the_ceiling() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let provider = Arc::new(TailRecordingProvider::default());
        let runtime = Runtime::new(storage, provider.clone());
        assert!(provider
            .ceilings
            .set(runtime.bridge_manifest_capabilities.clone())
            .is_ok());
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        let dir = temp_dir.path().join("tail");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rootfs.ext4"), b"vm image bytes").unwrap();
        let mut manifest = unsigned_manifest();
        manifest.capsule_type = CapsuleType::MicroVM;
        manifest.entrypoint = "rootfs.ext4".to_string();
        manifest.capabilities = vec!["elastos://did/*".to_string()];
        manifest.permissions.storage = vec!["localhost://Users/self/Documents/*".to_string()];
        std::fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let ceiling = vec![
            "elastos://did/*".to_string(),
            "localhost://Users/self/Documents/*".to_string(),
        ];
        let args = vec!["one".to_string(), "two".to_string()];
        let none_left = || {
            runtime
                .bridge_manifest_capabilities
                .read()
                .unwrap()
                .is_empty()
        };

        let handle = runtime.run_local(&dir, args.clone()).await.unwrap();
        assert_eq!(handle.args, args);
        assert_eq!(handle.id.0, "tail-capsule");
        assert_eq!(
            *provider.starts.lock().unwrap(),
            vec![(Some(ceiling.clone()), args.clone())]
        );
        assert!(
            none_left(),
            "no ceiling is left after a start that ended well"
        );

        provider.refuse.store(true, Ordering::SeqCst);
        let error = runtime.run_local(&dir, Vec::new()).await.unwrap_err();
        assert_eq!(error.to_string(), "Compute error: refused by the test");
        assert_eq!(
            *provider.starts.lock().unwrap(),
            vec![(Some(ceiling.clone()), args), (Some(ceiling), Vec::new())]
        );
        assert!(none_left(), "no ceiling is left after a start that failed");
    }

    /// The same for a component, through the real component provider. The
    /// fixture component asks the Runtime who it runs for and goes on only
    /// for its own person; then it calls the bridge. So: with that person
    /// given, its call reaches the bridge with that principal and under the
    /// ceiling of its manifest; with no person given, it ends before any
    /// call. No ceiling is left either time. The bridge here answers with a
    /// refusal, so nothing is granted and no provider is asked.
    #[tokio::test]
    async fn the_folder_start_of_a_component_gives_the_bridge_its_principal_and_ceiling() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        );
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        type Call = (String, Option<String>, Option<Vec<String>>);
        let calls: Arc<std::sync::Mutex<Vec<Call>>> = Arc::default();
        let seen = calls.clone();
        let ceilings = runtime.bridge_manifest_capabilities.clone();
        runtime.set_bridge_hostcall(Arc::new(move |_line, capsule_id, principal_id| {
            let ceiling = ceilings.read().unwrap().get(capsule_id).cloned();
            let ceiling = ceiling.map(|ceiling| ceiling.iter().map(ToString::to_string).collect());
            seen.lock().unwrap().push((
                capsule_id.to_string(),
                principal_id.map(ToOwned::to_owned),
                ceiling,
            ));
            Err("refused by the test".to_string())
        }));
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/components/bus-v1");
        let person = "person:local:bus-conformance";

        let ended = runtime
            .run_local_with_principal(
                &fixture,
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(person)),
            )
            .await;

        let none_left = || {
            runtime
                .bridge_manifest_capabilities
                .read()
                .unwrap()
                .is_empty()
        };
        let made = calls.lock().unwrap().clone();
        assert_eq!(made.len(), 1, "one call, refused: {made:?}");
        for (capsule_id, principal_id, ceiling) in made.iter() {
            assert!(capsule_id.starts_with("component-"), "{capsule_id}");
            assert_eq!(principal_id.as_deref(), Some(person));
            assert_eq!(
                ceiling.as_deref(),
                Some(&["elastos://test/bus/probe".to_string()][..])
            );
        }
        assert!(none_left(), "no ceiling is left after the component ended");
        let error = ended.expect_err("the fixture ends in an error when its call is refused");
        assert_eq!(
            error.to_string(),
            "Compute error: Component capsule denied: BusError::Internal(\"refused by the test\")"
        );

        let error = runtime
            .run_local_with_principal(&fixture, Vec::new(), None)
            .await
            .expect_err("the fixture does not go on without its person");
        assert_eq!(
            error.to_string(),
            "Compute error: Component capsule denied: BusError::Denied(\"Runtime did not bind the conformance principal\")"
        );
        assert_eq!(calls.lock().unwrap().len(), 1, "no call without the person");
        assert!(none_left(), "no ceiling is left after that start either");
    }

    /// A12-R at the one end, in this Runtime's tables: the manifest ceiling,
    /// the model-token ceiling, the launch content and the stop request all
    /// go. No agent launch holds content; a content start does, under its
    /// program's own id, and the end takes it away, so nothing a later bridge
    /// call could be held to or read survives.
    #[tokio::test]
    async fn the_one_end_leaves_nothing_in_the_tables_the_start_filled() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let manifest: CapsuleManifest = serde_json::from_str(&component_manifest_json("ended"))
            .expect("the component manifest");
        let handle = CapsuleHandle {
            id: CapsuleId::new("component-ended"),
            manifest,
            args: Vec::new(),
        };
        let id = handle.id.0.clone();
        runtime.launch_contents.write().unwrap().insert(
            id.clone(),
            Arc::new(
                crate::resource_bridge::LaunchContent::new(std::collections::BTreeMap::new())
                    .expect("an empty content"),
            ),
        );
        runtime
            .bridge_manifest_capabilities
            .write()
            .unwrap()
            .insert(id.clone(), handle.manifest.resource_authority_bounds());
        runtime.bridge_model_token_ceilings.write().unwrap().insert(
            id.clone(),
            AgentModelCeiling {
                ceiling: 7,
                key: AgentKey::for_test("agent:v2:ended"),
            },
        );

        assert_eq!(
            runtime.bridge_bounds_for_capsule(&id),
            Some(handle.manifest.resource_authority_bounds()),
            "the attached bridge reads the active manifest ceiling"
        );

        let held = ActivationContextHeld::new(&runtime, &handle, component, None, Arc::default());
        let mut filled = runtime.context_left_for_test(&id).await;
        filled.sort_unstable();
        assert_eq!(
            filled,
            [
                "launch content",
                "manifest ceiling",
                "model-token ceiling",
                "stop request",
            ],
            "the start filled the tables"
        );

        held.end_instance(CAPSULE_FAILED, "test end").await;
        assert_eq!(
            runtime.context_left_for_test(&id).await,
            Vec::<&str>::new(),
            "the one end leaves nothing"
        );
        assert_eq!(runtime.bridge_bounds_for_capsule(&id), None);
    }

    /// The retention the sweeper rows give their activation. The sweeper runs
    /// on the real clock, so each row waits this out in real time.
    const ROW_RETENTION: std::time::Duration = std::time::Duration::from_secs(1);

    /// A row that this machine made too late starts again, at most this often.
    const ROW_STARTS: u32 = 5;

    /// A Runtime with a component provider and no compute providers, for the
    /// sweeper rows.
    async fn retention_runtime(temp_dir: &tempfile::TempDir) -> (Runtime, Arc<ComponentProvider>) {
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        (runtime, component)
    }

    #[cfg(all(
        unix,
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn a_visitor_cannot_open_an_installed_app() -> anyhow::Result<()> {
        use axum::{http::StatusCode, Extension, Json};
        let dir = tempfile::tempdir()?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (runtime, _) = rt.block_on(retention_runtime(&dir));
        let runtime = Arc::new(runtime);
        crate::enclave::bridge::tests::with_guest(|home| {
            let now = crate::auth::now_ts();
            let mut visit = crate::auth::load_active_session_grant(home, "auth:visitor", now)?;
            visit.apps.push("bundle:some-app".into());
            crate::auth::store_session_grant(home, visit.clone())?;
            let open = || {
                let grant = crate::api::gateway::issue_home_launch_token_for_auth_grant(
                    home,
                    "bundle:some-app",
                    &visit,
                )?;
                let ask = serde_json::json!({"bundle_cid":"some-app","launch_grant":grant});
                let answer = rt.block_on(crate::api::routes::launch_capsule(
                    Extension(runtime.clone()),
                    Extension(Arc::new(elastos_runtime::primitives::audit::AuditLog::new())),
                    Extension(Some(home.to_path_buf())),
                    None,
                    Json(serde_json::from_value(ask)?),
                ));
                anyhow::Ok(answer.err().expect("nothing is installed"))
            };
            let (status, answer) = open()?;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let answer: serde_json::Value = serde_json::from_str(&answer)?;
            assert_eq!(answer["code"], "bundle_closed_to_visitors");
            let words = "Visitors cannot open installed apps on this Home.";
            assert_eq!(answer["error"], words);
            // On a Home that its owner runs for themselves a guest is let in as usual.
            crate::host_trust::seed_for_test(home, false);
            let words = "Select an active app in Home.";
            assert_eq!(open()?, (StatusCode::FORBIDDEN, words.into()));
            Ok(())
        })
    }

    #[cfg(all(
        unix,
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn guest_stop_reports_failed_wipe() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (runtime, component) = rt.block_on(retention_runtime(&dir));
        crate::enclave::bridge::tests::with_guest(|home| {
            rt.block_on(async {
                let (mut held, id) = retained_activation(&runtime, component, "guest-stop").await;
                let ctx = crate::resource_bridge::tests::plan_wait_bridge_for_test(
                    home, "visitor", &id, &id,
                );
                use elastos_runtime::{
                    capability::{Action, ResourceId},
                    session::SessionId,
                };
                let resource = ResourceId::new("localhost://Local/note");
                let session = SessionId::from_string(&id);
                let pending = ctx.pending_store;
                let manager = ctx.capability_manager;
                let ask = pending
                    .create_request(session, resource.clone(), Action::Write)
                    .await;
                let token = manager.grant(&id, resource, ask.action, Default::default(), None);
                pending
                    .grant_request(ask.id.as_str(), token.clone(), GrantDuration::Session)
                    .await
                    .unwrap();
                held.authority = Some(InstanceAuthority {
                    pending_store: pending,
                    capability_manager: manager.clone(),
                    data_dir: home.into(),
                    persist_revocations: true,
                });
                let slot = std::fs::read_dir(home.join("enclaves"))?
                    .next()
                    .unwrap()?
                    .path();
                std::fs::rename(slot, home.join("moved"))?;
                held.end_instance(CAPSULE_STOPPED, "user").await;
                assert!(!manager.can_still_validate(&token).await);
                let ended = runtime.get_capsule(&id).await.unwrap();
                assert_eq!(ended.status, CAPSULE_FAILED);
                assert_eq!(
                    ended.cause.as_deref(),
                    Some("user; guest storage wipe failed")
                );
                assert!(ended.ended_at.is_some());
                use axum::{extract::Path, http::StatusCode, Extension};
                let runtime = Extension(Arc::new(runtime));
                let response =
                    crate::api::routes::stop_capsule(runtime, Path(id), Default::default()).await;
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                Ok(())
            })
        })
    }

    /// A guest opens a one-window app again: the new start is made ready, then
    /// the earlier one ends with its files, and only then does the new one run.
    #[cfg(all(
        unix,
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn a_guests_second_start_waits_until_the_first_is_wiped() -> anyhow::Result<()> {
        use crate::enclave::bridge::tests::{sign_in, signed_in, Visitor};

        let home = tempfile::tempdir()?;
        let visitor = Visitor::new(home.path())?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        rt.block_on(Box::pin(async {
            let (runtime, dir) = people_runtime().await;
            let folder = dir.path().join("people");
            let open_as = async |visit: &str| {
                let person = signed_in(visit);
                let start = runtime.start_local_with_signer(
                    &folder,
                    vec![],
                    Some(person.clone()),
                    Some("people"),
                    None,
                );
                Box::pin(visitor.open(home.path(), &person, start)).await
            };
            let open = || open_as("visitor");
            let steps = || std::mem::take(&mut *GUEST_STEPS.lock().unwrap());
            let slots = || -> Vec<PathBuf> {
                let slots = std::fs::read_dir(home.path().join("enclaves")).unwrap();
                slots.map(|slot| slot.unwrap().path()).collect()
            };
            let live = async || -> Vec<String> {
                let all = runtime.list_capsules().await.into_iter();
                all.filter(|info| info.ended_at.is_none())
                    .map(|info| info.id)
                    .collect()
            };
            let refused = |answer: std::result::Result<(CapsuleHandle, Signer), LaunchError>| {
                answer.expect_err("nothing new starts").to_string()
            };

            steps();
            let first = open().await?.0.id.0;
            wait_v2_status(&runtime, &first, true).await;
            let first_slot = slots();
            assert_eq!(first_slot.len(), 1);
            assert_eq!(steps(), ["prepared", "started"]);
            let second = open().await?.0.id.0;
            wait_v2_status(&runtime, &second, true).await;
            assert_eq!(live().await, std::slice::from_ref(&second));
            let ended = runtime.get_capsule(&first).await.unwrap();
            assert_eq!(ended.cause.as_deref(), Some("stopped: replaced"));
            let second_slot = slots();
            assert_eq!(second_slot.len(), 1);
            assert_ne!(second_slot, first_slot);
            assert_eq!(steps(), ["prepared", "wiped", "ended", "started"]);

            // A start that cannot be made ready leaves the running app alone.
            let program = folder.join(ended.handle.unwrap().manifest.entrypoint);
            let bytes = std::fs::read(&program)?;
            std::fs::write(&program, v2_home_bytes("invalid"))?;
            assert!(refused(open().await).contains("compile"));
            std::fs::write(&program, bytes)?;
            assert_eq!(steps(), Vec::<&str>::new());
            assert_eq!(live().await, std::slice::from_ref(&second));
            assert_eq!(slots(), second_slot);

            // Its files cannot be removed: nothing new starts, however often
            // the guest tries.
            let moved = home.path().join("moved");
            std::fs::rename(&second_slot[0], &moved)?;
            for _ in 0..2 {
                assert!(refused(open().await).contains(EARLIER_FILES_LEFT));
                assert_eq!(live().await, Vec::<String>::new());
                assert_eq!(slots(), Vec::<PathBuf>::new());
            }
            let twice = ["prepared", "not wiped", "ended", "given back"];
            assert_eq!(steps(), [&twice[..], &["prepared", "given back"]].concat());
            // The next try can remove them, and the app opens.
            std::fs::rename(&moved, &second_slot[0])?;
            let third = open().await?.0.id.0;
            wait_v2_status(&runtime, &third, true).await;
            assert_eq!(steps(), ["prepared", "started"]);
            let third_slot = slots();
            assert_eq!(third_slot.len(), 1);
            assert_ne!(third_slot, second_slot);

            // Or the guest signs out, and signs in again.
            std::fs::rename(&third_slot[0], &moved)?;
            assert!(refused(open().await).contains(EARLIER_FILES_LEFT));
            crate::auth::revoke_session_grant(home.path(), "auth:visitor", crate::auth::now_ts())?;
            sign_in(home.path(), "next-visit")?;
            let fourth = open_as("next-visit").await?.0.id.0;
            wait_v2_status(&runtime, &fourth, true).await;
            assert_eq!(live().await, std::slice::from_ref(&fourth));
            runtime.stop_capsule_by_id(&fourth).await?;

            // It does not end in time: nothing new starts either.
            let component = runtime.component_guests().unwrap().clone();
            let (_held, stuck) = retained_activation(&runtime, component, "people").await;
            let mut rows = runtime.running_capsules.write().await;
            rows.get_mut(&stuck).unwrap().principal = Some("person:local:visitor".into());
            drop(rows);
            // The guest gives up while it waits: the new start is given back.
            steps();
            let noted = async |step| {
                while !GUEST_STEPS.lock().unwrap().contains(&step) {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::select! {
                _ = open_as("next-visit") => panic!("the earlier start is still there"),
                () = noted("prepared") => {}
            }
            noted("given back").await;
            assert_eq!(steps(), ["prepared", "given back"]);
            let _limit = runtime.limit_stop_wait_for_test(std::time::Duration::from_millis(20));
            assert!(refused(open_as("next-visit").await).contains(EARLIER_FILES_LEFT));
            assert_eq!(live().await, [stuck]);
            assert_eq!(steps(), ["prepared", "given back"]);
            Ok(())
        }))
    }

    #[tokio::test]
    async fn guest_trap_text_cannot_report_a_wipe_failure() {
        use axum::{extract::Path, http::StatusCode, Extension};
        let dir = tempfile::tempdir().unwrap();
        let (runtime, component) = retention_runtime(&dir).await;
        let (held, id) = retained_activation(&runtime, component, "trap").await;
        held.end_instance(CAPSULE_FAILED, "trap: guest storage wipe failed")
            .await;
        let response = crate::api::routes::stop_capsule(
            Extension(Arc::new(runtime)),
            Path(id),
            Default::default(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Registers an entry as a start does and makes its context, with
    /// [`ROW_RETENTION`], on the runtime this is awaited on: the activation's
    /// start runtime.
    async fn retained_activation(
        runtime: &Runtime,
        component: Arc<ComponentProvider>,
        name: &str,
    ) -> (ActivationContextHeld, String) {
        let manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json(name)).expect("the component manifest");
        let handle = CapsuleHandle {
            id: CapsuleId::new(format!("component-{name}")),
            manifest,
            args: Vec::new(),
        };
        let id = handle.id.0.clone();
        runtime
            .register_capsule(RunningCapsuleInfo {
                bundle_cid: None,
                id: id.clone(),
                name: name.to_string(),
                status: CAPSULE_STARTING.to_string(),
                capsule_type: handle.manifest.capsule_type.clone(),
                handle: Some(handle.clone()),
                session_id: id.clone(),
                principal: None,
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
        let held = ActivationContextHeld::new(runtime, &handle, component, None, Arc::default())
            .retained_for(ROW_RETENTION);
        (held, id)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn late_waits_cannot_restore_an_ended_launch() {
        use crate::api::home_door::{may_do, readers};
        use crate::resource_bridge::tests::{plan_wait_bridge_for_test, wait_without_a_door};

        let dir = tempfile::tempdir().unwrap();
        let (runtime, component) = retention_runtime(&dir).await;
        let (held, id) = retained_activation(&runtime, component, "late-waits").await;
        let mut ctx = plan_wait_bridge_for_test(dir.path(), "bob", &id, &id);
        ctx.stop = Some(held.stop.flag.clone());
        let service = "chess.example";
        let right = crate::principal_did::right_to_answer(service);
        wait_without_a_door(&ctx, service).await;
        assert!(readers().contains(&id) && may_do(&id, &right));

        let pause = arm_after_plan_end_mark(&id);
        let ticket = OpenStop::stage(&held.stop, "withdrawn");
        let late = async {
            pause.entered.notified().await;
            drop(ticket);
            wait_without_a_door(&ctx, service).await;
            pause.release.notify_one();
        };
        tokio::join!(held.end_instance(CAPSULE_STOPPED, CAUSE_COMPLETED), late);
        assert!(!readers().contains(&id));
        assert!(!may_do(&id, &right));
    }

    /// An exit caused by a stop or Runtime limit keeps its open ticket
    /// across scheduler time. Commit and withdrawal both release the waiter.
    #[tokio::test(start_paused = true)]
    async fn routes_stop_related_exit_joins_its_ticket_past_the_old_timeout() {
        use std::future::Future;
        use std::task::Poll;

        for commit in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (runtime, component) = retention_runtime(&dir).await;
            let (held, id) = retained_activation(&runtime, component, "stop-ticket").await;
            let stop = Arc::clone(&held.stop);
            let ticket = OpenStop::stage(&stop, "user");
            {
                let waiting = held.wait_for_open_stops(true);
                tokio::pin!(waiting);
                let first = std::future::poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx))).await;
                assert!(first.is_pending(), "the exit waits for its open stop");
                tokio::time::advance(std::time::Duration::from_secs(3)).await;
                let delayed =
                    std::future::poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx))).await;
                assert!(
                    delayed.is_pending(),
                    "scheduler time cannot settle an open stop"
                );
                if commit {
                    ticket.commit();
                } else {
                    drop(ticket);
                }
                waiting.await;
            }
            assert_eq!(stop.cause().as_deref(), commit.then_some("stopped: user"));
            assert!(runtime.get_capsule(&id).await.unwrap().ended_at.is_none());
            held.end_instance(CAPSULE_STOPPED, "test cleanup").await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn routes_stop_ticket_wait_is_bounded_and_first_commit_releases_it() {
        for commit in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (runtime, component) = retention_runtime(&dir).await;
            let (held, _) = retained_activation(&runtime, component, "bounded-stop").await;
            let first = OpenStop::stage(&held.stop, "user");
            let second = OpenStop::stage(&held.stop, "other");
            let waiting = held.wait_for_open_stops(true);
            tokio::pin!(waiting);
            use std::future::Future;
            use std::task::Poll;
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            if commit {
                first.commit();
            } else {
                tokio::time::advance(std::time::Duration::from_secs(41)).await;
                drop(first);
            }
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx)))
                    .await
                    .is_ready(),
                "first commit or the 40 s cleanup bound releases an open second ticket"
            );
            drop(second);
        }
    }

    #[test]
    fn routes_stop_intent_and_exit_share_one_order() {
        for exit_first in [false, true] {
            let stop = Arc::new(ActivationStop::new(None));
            if exit_first {
                stop.order.observe_exit();
            }
            let ticket = OpenStop::stage(&stop, "user");
            stop.order.observe_exit();
            ticket.commit();
            assert_eq!(
                stop.cause().as_deref(),
                (!exit_first).then_some("stopped: user")
            );
        }
    }

    #[test]
    fn routes_withdrawn_stop_cannot_authorize_a_late_stop() {
        let stop = Arc::new(ActivationStop::new(None));
        let withdrawn = OpenStop::stage(&stop, "withdrawn");
        stop.order.observe_exit();
        drop(withdrawn);
        OpenStop::stage(&stop, "late").commit();
        assert!(
            stop.cause().is_none(),
            "only an accepted pre-exit intent can own the end"
        );
    }

    /// The instant the end recorded, read from the registry map itself: a
    /// listing would prune. `None` if this machine stood still for the whole
    /// retention since `before`, an instant before the end: the entry may
    /// rightly be gone, and the row starts again.
    async fn recorded_end(
        runtime: &Runtime,
        id: &str,
        before: std::time::Instant,
    ) -> Option<std::time::Instant> {
        let entries = runtime.running_capsules.read().await;
        let ended_at = entries.get(id).and_then(|info| info.ended_at);
        assert!(
            ended_at.is_some() || before.elapsed() >= ROW_RETENTION,
            "the ended entry is kept at its end"
        );
        ended_at
    }

    /// Reads the registry map itself, never a listing that would prune, until
    /// the entry is gone, and answers the instant it saw that; `None` if the
    /// entry is still there well after its retention. It polls with
    /// `tokio::time::sleep`, so the runtime it is awaited on stays free.
    async fn swept_at(runtime: &Runtime, id: &str) -> Option<std::time::Instant> {
        let cap = std::time::Instant::now() + ROW_RETENTION + std::time::Duration::from_secs(5);
        loop {
            if !runtime.running_capsules.read().await.contains_key(id) {
                return Some(std::time::Instant::now());
            }
            if std::time::Instant::now() >= cap {
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// The entry went at its retention and not before it.
    fn assert_swept(swept: Option<std::time::Instant>, ended_at: std::time::Instant, row: &str) {
        let swept = swept.unwrap_or_else(|| {
            panic!("{row}: the ended entry is gone at its retention, with nothing reading it")
        });
        assert!(
            swept >= ended_at + ROW_RETENTION,
            "{row}: the ended entry is kept until its retention"
        );
    }

    /// A3-R S6 fix 4, row (a): the start runtime lives throughout. The end
    /// runs on it and the row waits on it, so a removal that needed that
    /// runtime could run; the sweeper takes the entry at its retention with
    /// nothing listing or registering again. F-nosweep (the sweeper skips the
    /// removal) leaves the entry there and reddens the row.
    #[tokio::test]
    async fn an_ended_entry_is_removed_at_its_retention_without_a_reader() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut starts = 0..ROW_STARTS;
        let (runtime, id, ended_at) = loop {
            starts.next().expect("every start of this row was too late");
            let (runtime, component) = retention_runtime(&temp_dir).await;
            let (held, id) = retained_activation(&runtime, component, "retained").await;
            let before = std::time::Instant::now();
            held.end_instance(CAPSULE_FAILED, "test end").await;
            if let Some(ended_at) = recorded_end(&runtime, &id, before).await {
                break (runtime, id, ended_at);
            }
        };
        assert_swept(
            swept_at(&runtime, &id).await,
            ended_at,
            "live start runtime",
        );
    }

    /// A3-R S6 fix 4, row (a) through the fallback: the start runtime lives,
    /// and the end runs on a throwaway current-thread runtime, the way `Drop`
    /// hands a lost end to a thread, which closes when the end returns. The
    /// sweeper belongs to neither runtime. F-nosweep reddens the row.
    #[tokio::test]
    async fn a_fallback_end_removes_its_entry_at_retention_without_a_registry_read() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut starts = 0..ROW_STARTS;
        let (runtime, id, ended_at) = loop {
            starts.next().expect("every start of this row was too late");
            let (runtime, component) = retention_runtime(&temp_dir).await;
            let (held, id) = retained_activation(&runtime, component, "fallback-retained").await;
            let before = std::time::Instant::now();
            std::thread::spawn(move || {
                let end_runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a runtime for the fallback end");
                end_runtime.block_on(held.end_instance(CAPSULE_FAILED, CAUSE_TASK_LOST));
            })
            .join()
            .expect("the fallback end runs");
            if let Some(ended_at) = recorded_end(&runtime, &id, before).await {
                break (runtime, id, ended_at);
            }
        };
        assert_swept(swept_at(&runtime, &id).await, ended_at, "fallback end");
    }

    /// A3-R S6 fix 4, row (b): the start runtime is dropped before the end.
    /// The S3 lost-task shape: the runtime the activation started on goes
    /// away, and the end then runs from a thread on a runtime of its own,
    /// which closes when the end returns. The row waits on a third runtime.
    /// F-nosweep reddens the row.
    #[test]
    fn a_lost_end_removes_its_entry_at_retention_without_a_registry_read() {
        let temp_dir = tempfile::tempdir().unwrap();
        let after = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("the runtime the row reads on");
        let mut starts = 0..ROW_STARTS;
        let (runtime, id, ended_at) = loop {
            starts.next().expect("every start of this row was too late");
            let start = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the runtime the activation starts on");
            let (runtime, held, id) = start.block_on(async {
                let (runtime, component) = retention_runtime(&temp_dir).await;
                let (held, id) = retained_activation(&runtime, component, "lost-retained").await;
                (runtime, held, id)
            });
            drop(start);
            let before = std::time::Instant::now();
            std::thread::spawn(move || {
                let end_runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a runtime for the lost end");
                end_runtime.block_on(held.end_instance(CAPSULE_FAILED, CAUSE_TASK_LOST));
            })
            .join()
            .expect("the lost end runs");
            if let Some(ended_at) = after.block_on(recorded_end(&runtime, &id, before)) {
                break (runtime, id, ended_at);
            }
        };
        after.block_on(async {
            assert_swept(swept_at(&runtime, &id).await, ended_at, "lost end");
        });
    }

    /// The end runs on the
    /// start runtime while it lives, and that runtime is dropped after the
    /// end but before the entry's deadline. A removal that runtime ran would
    /// be cancelled with it; the sweeper's is not. The row waits on another
    /// runtime. F-nosweep reddens the row.
    #[test]
    fn an_end_whose_start_runtime_shuts_down_before_the_deadline_removes_its_entry() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut starts = 0..ROW_STARTS;
        let (runtime, id, ended_at) = loop {
            starts.next().expect("every start of this row was too late");
            let start = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the runtime the activation starts and ends on");
            let (runtime, id, ended_at) = start.block_on(async {
                let (runtime, component) = retention_runtime(&temp_dir).await;
                let (held, id) =
                    retained_activation(&runtime, component, "shutdown-retained").await;
                let before = std::time::Instant::now();
                held.end_instance(CAPSULE_FAILED, "test end").await;
                let ended_at = recorded_end(&runtime, &id, before).await;
                (runtime, id, ended_at)
            });
            drop(start);
            // The row is about a start runtime that is gone before the entry's
            // deadline. A machine that stood still that long starts it again.
            let in_time = |at: &std::time::Instant| at.elapsed() < ROW_RETENTION;
            if let Some(ended_at) = ended_at.filter(in_time) {
                break (runtime, id, ended_at);
            }
        };

        let after = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("the runtime the row reads on");
        after.block_on(async {
            assert_swept(
                swept_at(&runtime, &id).await,
                ended_at,
                "start runtime shut down after the end",
            );
        });
    }

    pub(crate) async fn test_runtime() -> (Runtime, tempfile::TempDir) {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let compute = Arc::new(NoopComputeProvider);
        (Runtime::new(storage, compute), temp_dir)
    }

    #[tokio::test]
    async fn an_unused_turn_is_removed_and_a_live_agents_turn_stays() {
        let (runtime, _dir) = test_runtime().await;
        let runtime = Arc::new(runtime);
        let live = "agent:v2:0123456789abcdef0123456789abcdef";
        let idle = "not-an-agent";
        let other = "also-not";
        runtime
            .plant_open_agent_stop_for_test(live, "session-held")
            .await;
        drop(runtime.begin_agent_stop(live).await);
        drop(runtime.begin_agent_stop(idle).await);
        assert_eq!(runtime.launch_turn_count_for_test(), 2);
        drop(runtime.begin_agent_stop(other).await);
        assert_eq!(
            runtime.launch_turn_count_for_test(),
            2,
            "the live turn was dropped or the idle turn stayed"
        );
    }

    #[tokio::test]
    async fn start_loaded_refuses_a_non_component_on_the_token_path() {
        let (runtime, dir) = test_runtime().await;
        let agent = "agent:v2:0123456789abcdef0123456789abcdef";
        let token = runtime
            .admit_live_run(agent, StartStamp { plane: 0, agent: 0 }, dir.path())
            .expect("the token path has a token");
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("plain-wasm")).unwrap();
        manifest.runtime_abi = None;
        manifest.bus_contract = None;
        manifest.execution = None;
        assert!(
            !manifest.is_component_capsule(),
            "the fixture is still a component"
        );
        let mut handle = CapsuleHandle {
            id: CapsuleId::new("plain-wasm"),
            manifest,
            args: Vec::new(),
        };
        let err = runtime
            .start_loaded(
                Arc::new(NoopComputeProvider),
                &mut handle,
                Vec::new(),
                Some(agent.to_string()),
                Some((
                    AgentModelCeiling {
                        ceiling: 0,
                        key: AgentKey::for_test(agent),
                    },
                    Some(token),
                )),
                LaunchMode::Detached,
            )
            .await
            .expect_err("a non-component on the token path was started");
        let err = ElastosError::from(err);
        assert!(
            err.to_string()
                .contains(crate::agent_admission::NOT_A_COMPONENT),
            "{err}"
        );
        assert!(
            !runtime.agent_live_run_held(agent),
            "the refused start left the token held"
        );
    }

    #[tokio::test]
    async fn a_stop_wait_limit_stays_on_the_runtime_that_set_it() {
        let (first, _first_dir) = test_runtime().await;
        let (second, _second_dir) = test_runtime().await;
        let limit = first.limit_stop_wait_for_test(std::time::Duration::from_millis(20));
        assert_eq!(
            first.test_stop_wait_bound(),
            std::time::Duration::from_millis(20)
        );
        assert_eq!(
            second.test_stop_wait_bound(),
            std::time::Duration::from_secs(40)
        );
        drop(limit);
        assert_eq!(
            first.test_stop_wait_bound(),
            std::time::Duration::from_secs(40)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signed_folder_start_checks_the_selected_cid_even_on_a_dev_home() {
        let (runtime, temp) = test_runtime().await;
        runtime
            .configure_capsule_admission(temp.path(), &[], true)
            .await
            .unwrap();
        let folder = temp.path().join("fixture");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            r#"{"schema":"elastos.capsule/v1","version":"1.0.0","name":"fixture","role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin"}"#,
        ).unwrap();
        let entry = folder.join("payload.bin");
        std::fs::write(&entry, b"before").unwrap();
        let selected = bundle_admission::walk_folder(&folder, bundle_admission::BUNDLE_WALK_BUDGET)
            .unwrap()
            .bundle
            .cid();
        std::fs::write(&entry, b"after").unwrap();
        let error = runtime
            .run_signed_folder(&folder, Vec::new(), Some(&selected))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");
    }

    /// Row 5d at the folder entrance: an agent's own principal is refused by
    /// name before any manifest is read, and the same call with a person's
    /// principal or none still reaches the manifest.
    #[tokio::test]
    async fn an_agents_principal_reaches_no_folder_launch_that_did_not_admit_it() {
        if !crate::agents::build_allows() {
            return;
        }
        let (runtime, temp) = test_runtime().await;
        let agent = "agent:v2:0123456789abcdef0123456789abcdef";
        let error = runtime
            .run_local_with_signer(
                temp.path(),
                Vec::new(),
                Some(crate::resource_bridge::BridgePrincipal::for_test(agent)),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid manifest: a stored agent's principal reaches only a launch that admitted \
             it: agent:v2:0123456789abcdef0123456789abcdef"
        );
        let absent = runtime
            .run_local_with_signer(&temp.path().join("none"), Vec::new(), None)
            .await
            .unwrap_err();
        assert!(
            absent
                .to_string()
                .starts_with("Invalid manifest: bundle_walk_no_manifest:"),
            "{absent}"
        );
    }

    /// Row 5d at the start by CID: the same refusal, before the CID is read.
    #[tokio::test]
    async fn an_agents_principal_reaches_no_start_by_cid() {
        if !crate::agents::build_allows() {
            return;
        }
        let (runtime, temp) = test_runtime().await;
        let agent = "agent:v2:0123456789abcdef0123456789abcdef";
        let refusal = runtime
            .run_by_bundle(
                temp.path(),
                "not-a-cid",
                Vec::new(),
                Some(agent.to_string()),
            )
            .await
            .unwrap_err();
        assert_eq!(
            refusal,
            BundleRefusal::StartFailed(
                "a stored agent's principal reaches only a launch that admitted it: \
                 agent:v2:0123456789abcdef0123456789abcdef"
                    .to_string()
            )
        );
    }

    fn unsigned_manifest() -> CapsuleManifest {
        CapsuleManifest {
            schema: SCHEMA_V1.to_string(),
            version: "0.1.0".to_string(),
            name: "unsigned-test".to_string(),
            description: None,
            author: None,
            role: CapsuleRole::App,
            capsule_type: CapsuleType::Wasm,
            runtime_abi: None,
            bus_contract: None,
            wit_world_sha256: None,
            wit_interfaces: Default::default(),
            execution: None,
            projections: Vec::new(),
            entrypoint: "app.wasm".to_string(),
            requires: Vec::new(),
            provides: None,
            authority: None,
            capabilities: Vec::new(),
            interfaces: Vec::new(),
            resources: ResourceLimits::default(),
            permissions: Permissions::default(),
            microvm: None,
            providers: None,
            icon: None,
            viewer: None,
            window_policy: None,
            model_content: None,
            agent: None,
            asks: Vec::new(),
            access: None,
            part_makers: Default::default(),
            signature: None,
        }
    }

    pub(crate) fn component_with_extra_import() -> Vec<u8> {
        let mut types = ComponentTypeSection::new();
        types.instance(&InstanceType::new());

        let mut imports = ComponentImportSection::new();
        imports.import(
            "wasi:filesystem/types@0.2.0",
            EncodedComponentTypeRef::Instance(0),
        );

        let mut component = Component::new();
        component.section(&types);
        component.section(&imports);
        component.finish()
    }

    #[tokio::test]
    async fn home_without_installed_release_runs_unsigned_capsules_only_in_dev_mode() {
        let (runtime, temp_dir) = test_runtime().await;
        for dev_mode in [false, true] {
            runtime
                .configure_capsule_admission(temp_dir.path(), &[], dev_mode)
                .await
                .unwrap();
            let result = runtime
                .verify_capsule_signature(&unsigned_manifest(), temp_dir.path(), None, None)
                .await;
            assert_eq!(result.is_ok(), dev_mode, "{result:?}");
        }
    }

    #[tokio::test]
    async fn explicit_unsigned_development_component_runs_only_in_source_home() {
        let (runtime, temp_dir) = component_runtime().await;
        let folder = temp_dir.path().join("development-component");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            component_manifest_json("development-component"),
        )
        .unwrap();
        std::fs::write(folder.join("app.component.wasm"), quiet_component()).unwrap();
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], false)
            .await
            .unwrap();
        let error = runtime
            .run_unsigned_development_component(&folder, Vec::new())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("requires a source Home"),
            "{error}"
        );
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        let handle = runtime
            .run_unsigned_development_component(&folder, Vec::new())
            .await
            .unwrap();
        assert_eq!(handle.manifest.name, "development-component");
    }

    /// An installed Home whose config.toml still says `dev_mode = true` (the
    /// earlier default) admits only its signed release's capsules and capsules
    /// signed by the release publisher.
    #[cfg(unix)]
    #[tokio::test]
    async fn installed_release_refuses_unsigned_and_foreign_signed_local_capsules() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/components/bus-v1");
        let manifest_json = std::fs::read(fixture.join("capsule.json")).unwrap();
        let manifest: CapsuleManifest = serde_json::from_slice(&manifest_json).unwrap();
        let name = manifest.name.clone();
        let entrypoint = b"component bytes";
        let install = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("capsule.json"), &manifest_json).unwrap();
            std::fs::write(dir.join(&manifest.entrypoint), entrypoint).unwrap();
        };
        let archive = crate::setup::tests::pack_manifest(
            &serde_json::from_slice(&manifest_json).unwrap(),
            &[(&manifest.entrypoint, entrypoint)],
        );
        let (home, admission, _) = crate::setup::release_closure_tests::signed_closure_with_seed(
            &[(name.clone(), archive.clone())],
            &[],
            &[],
            Some([71; 32]),
        );
        crate::setup::release_closure_tests::install_row(&home, &admission, &name, &archive, true)
            .await;
        let release_dir = home.data.join("capsules").join(&name);
        let local_dir = home.data.join("local").join(&name);
        install(&local_dir);

        let (runtime, _storage) = test_runtime().await;
        runtime
            .configure_capsule_admission(&home.data, &[], true)
            .await
            .unwrap();
        let error = runtime
            .run_unsigned_development_component(&local_dir, Vec::new())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("installed releases refuse it"),
            "{error}"
        );
        // The installed signed release is named as such, not as a key or dev.
        assert_eq!(
            runtime
                .verify_capsule_signature(
                    &manifest,
                    &release_dir,
                    None,
                    Some(&serde_json::to_vec(&manifest).unwrap())
                )
                .await
                .unwrap(),
            Signer::InstalledRelease
        );
        let error = runtime
            .verify_capsule_signature(
                &manifest,
                &local_dir,
                None,
                Some(&serde_json::to_vec(&manifest).unwrap()),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("not from the installed signed release"),
            "{error}"
        );
        // A5-S2b: an agent declared on the installed release is refused.
        let mut declared = manifest.clone();
        declared.agent = Some(elastos_common::AgentDeclaration {
            kind: elastos_common::AgentKind::Agent,
        });
        let error = runtime
            .verify_capsule_signature(
                &declared,
                &release_dir,
                None,
                Some(&serde_json::to_vec(&manifest).unwrap()),
            )
            .await
            .unwrap_err();
        let expected = format!(
            "Capsule '{}' declares an agent but no trusted key signed it",
            declared.name
        );
        assert!(error.to_string().contains(&expected), "{error}");

        let signed_by = |key: u8| {
            let mut signed = manifest.clone();
            elastos_runtime::signature::sign_capsule(
                &elastos_runtime::signature::SigningKey::from_bytes(&[key; 32]),
                &mut signed,
                &hash_content(entrypoint),
            )
            .unwrap();
            signed
        };
        // The fixture release is signed by key 71.
        runtime
            .verify_capsule_signature(
                &signed_by(71),
                &local_dir,
                None,
                Some(&serde_json::to_vec(&signed_by(71)).unwrap()),
            )
            .await
            .unwrap();
        let error = runtime
            .verify_capsule_signature(
                &signed_by(9),
                &local_dir,
                None,
                Some(&serde_json::to_vec(&signed_by(9)).unwrap()),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("verification failed"), "{error}");

        // A release capsule whose CID receipt no longer matches is refused too.
        std::fs::write(release_dir.join(".elastos-cid"), "bafkreiother").unwrap();
        assert!(runtime
            .verify_capsule_signature(
                &manifest,
                &release_dir,
                None,
                Some(&serde_json::to_vec(&manifest).unwrap())
            )
            .await
            .is_err());
    }

    #[cfg(unix)]
    pub(crate) async fn before_load(runtime: &Runtime, path: &Path) -> String {
        let pause = runtime.arm_live_run_await("load");
        tokio::select! {
            _ = pause.entered.notified() => "reached load".into(),
            result = runtime.run_local(path, vec![]) => result.err().map_or_else(|| "started".into(), |e| e.to_string()),
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => panic!("launch timeout"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installed_release_folder_start_enforces_signed_record_bundle_cid() {
        use elastos_runtime::signature::{sign_capsule, SigningKey};
        use sha2::Digest;

        let key = SigningKey::from_bytes(&[71; 32]);
        let wasm = quiet_component();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("release-app")).unwrap();
        sign_capsule(&key, &mut manifest, &hash_content(&wasm)).unwrap();
        assert!(manifest.signature.is_some());
        let archive = crate::setup::tests::pack_manifest(
            &serde_json::to_value(&manifest).unwrap(),
            &[("app.component.wasm", &wasm), ("asset.bin", b"original")],
        );
        let (mut home, admission, _) =
            crate::setup::release_closure_tests::signed_closure_with_seed(
                &[("release-app".into(), archive.clone())],
                &[],
                &[],
                Some([71; 32]),
            );
        crate::setup::release_closure_tests::install_row(
            &home,
            &admission,
            "release-app",
            &archive,
            true,
        )
        .await;
        let dest = home.data.join("capsules/release-app");
        crate::setup::record_install_cid(&home.data, &dest, &dest);
        let (runtime, _storage) = component_runtime().await;
        runtime
            .configure_capsule_admission(&home.data, &[], false)
            .await
            .unwrap();
        runtime.run_local(&dest, Vec::new()).await.unwrap();
        let pin = runtime.admit_folder_with_signer(&dest, None).await.unwrap();
        runtime.run_admitted_wasm_folder(&dest, &pin).await.unwrap();
        let (handle, signer) = runtime
            .start_local_with_signer(&dest, Vec::new(), None, None, None)
            .await
            .unwrap();
        let did = crate::crypto::encode_signing_key_did(&key);
        assert_eq!(signer, Signer::Key { did });
        assert_eq!(
            wait_capsule_cause(&runtime, &handle.id.0).await,
            CAUSE_COMPLETED
        );
        use bundle_admission::{bundle_signature_path, bundle_slot, tests::signed};
        use bundle_admission::{walk_folder, BUNDLE_WALK_BUDGET};
        let walked_cid = |dir: &Path| walk_folder(dir, BUNDLE_WALK_BUDGET).unwrap().bundle.cid();
        let foreign = home.data.join("foreign");
        signed_component_folder(&foreign, "foreign", &key);
        let cid = walked_cid(&foreign);
        let slot = bundle_slot(&home.data, &cid);
        std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
        std::fs::rename(&foreign, &slot).unwrap();
        let file = bundle_signature_path(&home.data, &cid);
        std::fs::write(file, signed(&cid.to_string(), &key)).unwrap();
        assert!(runtime
            .by_cid_slot_accepts(&home.data, &cid)
            .await
            .unwrap()
            .is_some());
        let local = before_load(&runtime, &slot).await;
        let serve = runtime.admit_folder_with_signer(&slot, None).await;
        let cid = walked_cid(&dest);
        let file = bundle_signature_path(&home.data, &cid);
        let other = SigningKey::from_bytes(&[72; 32]);
        std::fs::write(&file, signed(&cid.to_string(), &other)).unwrap();
        let member = before_load(&runtime, &dest).await;
        std::fs::remove_file(file).unwrap();
        let outside = "bundle_not_release_row";
        let refused = matches!(&serve, Err(e) if e.to_string().contains(outside));
        assert!(
            local.contains(outside) && refused && member.contains("bundle_signature_not_accepted"),
            "slot {local}, serve {serve:?}, member {member}"
        );
        // Positive controls leave ended entries; refusal cases add no entries.
        let completed_count = runtime.list_capsules().await.len();
        let runtime = Arc::new(runtime);

        let valid_release = std::fs::read(home.data.join("installation/release.json")).unwrap();
        let valid_head = std::fs::read(home.data.join("installation/release-head.json")).unwrap();
        let signed = |payload: serde_json::Value, domain: &str| {
            let (signature, signer_did) = crate::crypto::domain_separated_sign(
                &key,
                domain,
                &serde_json::to_vec(&payload).unwrap(),
            );
            serde_json::to_vec(&serde_json::json!({
                "payload": payload, "signature": signature, "signer_did": signer_did
            }))
            .unwrap()
        };
        let mut release: serde_json::Value = serde_json::from_slice(&valid_release).unwrap();
        let record = release["payload"]["capsule_records_v2"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|record| record["payload"]["name"] == "release-app")
            .unwrap();
        record["payload"]["bundle_cid"] = crate::bundle_admission::tests::CID_A.into();
        *record = crate::capsule_record::signed_record_v2(&key, record["payload"].clone());
        let wrong_release = signed(release["payload"].clone(), "elastos.release.v1");
        let mut head: serde_json::Value = serde_json::from_slice(&valid_head).unwrap();
        head["payload"]["latest_release_cid"] = crate::setup::catalog_head_cid(&wrong_release)
            .unwrap()
            .into();
        head["payload"]["release_sha256"] =
            hex::encode(sha2::Sha256::digest(&wrong_release)).into();
        let wrong_head = signed(head["payload"].clone(), "elastos.release.head.v1");
        let mut failures = Vec::new();
        for case in [
            "wrong record",
            "changed asset",
            "changed asset and install CID",
        ] {
            std::fs::remove_dir_all(home.data.join("installation")).unwrap();
            if case == "wrong record" {
                home.publish_exact("0.7.0", wrong_head.clone(), wrong_release.clone());
            } else {
                home.publish_exact("0.7.0", valid_head.clone(), valid_release.clone());
                std::fs::write(dest.join("asset.bin"), b"changed").unwrap();
                if case == "changed asset and install CID" {
                    crate::setup::record_install_cid(&home.data, &dest, &dest);
                }
            }
            home.publish_consumed();
            for detached in [false, true] {
                let runtime = Arc::clone(&runtime);
                let dest = dest.clone();
                // Collect each result even when the planted fault reaches the
                // load panic, so a red run exercises all six refusal cases.
                let result = tokio::spawn(async move {
                    let _no_load = runtime.arm_live_run_panic("load");
                    if detached {
                        runtime
                            .start_local_with_signer(&dest, Vec::new(), None, None, None)
                            .await
                            .map_err(ElastosError::from)
                            .map(|_| ())
                    } else {
                        runtime.run_local(&dest, Vec::new()).await.map(|_| ())
                    }
                })
                .await;
                let expected = "installed folder differs from the signed capsule record bundle CID for release-app";
                if !matches!(&result, Ok(Err(error)) if error.to_string().contains(expected)) {
                    failures.push(format!("{case}, detached={detached}: {result:?}"));
                }
            }
            let capsules = runtime.list_capsules().await;
            assert_eq!(capsules.len(), completed_count);
            assert!(capsules.iter().all(|capsule| capsule.ended_at.is_some()));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[tokio::test]
    async fn an_unreadable_signature_manifest_fails_closed() {
        let (runtime, temp) = test_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        runtime
            .configure_capsule_admission(
                temp.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let mut manifest = unsigned_manifest();
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(b"entry"))
            .unwrap();
        let error = runtime
            .verify_capsule_signature(&manifest, temp.path(), Some(b"entry"), None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Failed to read capsule.json"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_retired_source_publisher_cannot_sign_a_launch() {
        let home = crate::installed_release::tests::Fixture::new();
        let path = home.data.join("sources.json");
        let mut config: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let retired = elastos_runtime::signature::SigningKey::from_bytes(&[9; 32]);
        config["sources"][0]["publisher_dids"]
            .as_array_mut()
            .unwrap()
            .push(crate::crypto::encode_signing_key_did(&retired).into());
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let (runtime, _temp) = test_runtime().await;
        runtime
            .configure_capsule_admission(&home.data, &[], false)
            .await
            .unwrap();
        assert_eq!(
            runtime.publisher_keys().await,
            vec![elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]).verifying_key()]
        );
        let mut manifest = unsigned_manifest();
        elastos_runtime::signature::sign_capsule(&retired, &mut manifest, &hash_content(b"entry"))
            .unwrap();
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let error = runtime
            .verify_capsule_signature(&manifest, &home.data, Some(b"entry"), Some(&bytes))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("installed publisher"), "{error}");
    }

    /// A signed capsule names its signer by the matched key's DID; dev_mode's
    /// unsigned admission is named as such.
    #[tokio::test]
    async fn verify_capsule_signature_names_the_matched_signer() {
        let (runtime, temp_dir) = test_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let dir = temp_dir.path().join("signed-capsule");
        std::fs::create_dir_all(&dir).unwrap();
        let entrypoint = b"entrypoint bytes";
        std::fs::write(dir.join("main.wasm"), entrypoint).unwrap();
        let mut manifest = unsigned_manifest();
        manifest.entrypoint = "main.wasm".to_string();
        manifest.agent = Some(elastos_common::AgentDeclaration {
            kind: elastos_common::AgentKind::Agent,
        });
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(entrypoint))
            .unwrap();

        let expected_did = elastos_identity::encode_did_key(&key.verifying_key()).unwrap();
        let signer = runtime
            .verify_capsule_signature(
                &manifest,
                &dir,
                None,
                Some(&serde_json::to_vec(&manifest).unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(signer, Signer::Key { did: expected_did });

        // The unsigned capsule is named unsigned by dev_mode's admission, and
        // dev_mode admits a declared agent unsigned.
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        manifest.signature = None;
        for capsule in [unsigned_manifest(), manifest] {
            assert_eq!(
                runtime
                    .verify_capsule_signature(
                        &capsule,
                        &dir,
                        None,
                        Some(&serde_json::to_vec(&capsule).unwrap())
                    )
                    .await
                    .unwrap(),
                Signer::UnsignedDev
            );
        }
    }

    /// For a component the signature is checked over the bytes the Runtime
    /// already read, whatever the file holds by then.
    #[tokio::test]
    async fn a_signature_is_checked_over_the_admitted_bytes_not_the_file() {
        let (runtime, temp_dir) = test_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let dir = temp_dir.path().join("signed-capsule");
        std::fs::create_dir_all(&dir).unwrap();
        let (signed, other): (&[u8], &[u8]) = (b"the signed bytes", b"replaced after the read");
        let mut manifest = unsigned_manifest();
        manifest.entrypoint = "main.wasm".to_string();
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(signed))
            .unwrap();

        // Both files changed after admission; the signed bytes in hand still pass.
        std::fs::write(dir.join("main.wasm"), other).unwrap();
        std::fs::write(dir.join("capsule.json"), b"replaced after admission").unwrap();
        runtime
            .verify_capsule_signature(
                &manifest,
                &dir,
                Some(signed),
                Some(&serde_json::to_vec(&manifest).unwrap()),
            )
            .await
            .expect("the signed bytes that were read pass");
        // The file still holds the signed bytes, but other bytes were read: refused.
        std::fs::write(dir.join("main.wasm"), signed).unwrap();
        let error = runtime
            .verify_capsule_signature(
                &manifest,
                &dir,
                Some(other),
                Some(&serde_json::to_vec(&manifest).unwrap()),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("signature verification failed"),
            "{error}"
        );
    }

    /// A component with one empty `run`, as bytes.
    pub(crate) fn quiet_component() -> Vec<u8> {
        wat::parse_str(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string) (case "invalid" string)
                  (case "unavailable" string) (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func (export "run") (result i32) (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .expect("component text")
    }

    pub(crate) fn component_manifest_json(name: &str) -> String {
        format!(
            r#"{{
                "schema": "elastos.capsule/v1",
                "version": "0.1.0",
                "name": "{name}",
                "role": "app",
                "type": "wasm",
                "runtime_abi": "elastos.component/v1",
                "bus_contract": "{}",
                "wit_world_sha256": "{}",
                "execution": "component",
                "projections": ["cli"],
                "entrypoint": "app.component.wasm"
            }}"#,
            ELASTOS_BUS_V1_CONTRACT,
            elastos_bus_v1_wit_sha256()
        )
    }

    /// A Runtime with a component provider, for the folder gate's rows.
    async fn component_runtime() -> (Runtime, tempfile::TempDir) {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let runtime = Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        );
        runtime.set_plant_dir_for_test(temp_dir.path());
        (runtime, temp_dir)
    }

    /// A Runtime of the Home at `dir` that admits what lies in its folders and
    /// runs it with `provider`.
    #[cfg(unix)]
    pub(crate) async fn runtime_of(dir: &Path, provider: Arc<ComponentProvider>) -> Runtime {
        let storage = LocalFSProvider::new(dir.join("storage")).await.unwrap();
        let runtime =
            Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), Some(provider));
        let admission = runtime.configure_capsule_admission(dir, &[], true);
        admission.await.unwrap();
        runtime
    }

    /// Write one signed component folder at `dir`: the manifest, the
    /// entrypoint named by it, and the signature over both.
    fn signed_component_folder(
        dir: &Path,
        name: &str,
        key: &elastos_runtime::signature::SigningKey,
    ) -> Vec<u8> {
        std::fs::create_dir_all(dir).unwrap();
        let component = quiet_component();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json(name)).unwrap();
        elastos_runtime::signature::sign_capsule(key, &mut manifest, &hash_content(&component))
            .unwrap();
        std::fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("app.component.wasm"), &component).unwrap();
        component
    }

    /// Two publishers may give their apps one name. Started from a folder,
    /// each still says who signed it, as one started by its CID does.
    #[cfg(unix)]
    #[tokio::test]
    async fn two_signed_folders_with_one_name_ask_as_two_publishers() -> anyhow::Result<()> {
        use crate::bundle_start_tests::{v2_manifest, v2_present_text_component};
        let (runtime, home) = component_runtime().await;
        let keys = [93, 94].map(crate::bundle_admission::tests::key);
        let trusted = keys
            .each_ref()
            .map(|key| hex::encode(key.verifying_key().to_bytes()));
        runtime
            .configure_capsule_admission(home.path(), &trusted, false)
            .await?;
        let component = v2_present_text_component();
        for (at, key) in keys.iter().enumerate() {
            let folder = home.path().join(format!("folder-{at}"));
            std::fs::create_dir_all(&folder)?;
            let mut manifest: CapsuleManifest =
                serde_json::from_str(&v2_manifest("notes", serde_json::json!([])))?;
            elastos_runtime::signature::sign_capsule(
                key,
                &mut manifest,
                &hash_content(&component),
            )?;
            std::fs::write(folder.join("capsule.json"), serde_json::to_vec(&manifest)?)?;
            std::fs::write(folder.join(&manifest.entrypoint), &component)?;
            crate::setup::write_install_cid(home.path(), &folder, &folder)?;
            let person = crate::resource_bridge::BridgePrincipal::for_test("person:local:notes");
            let (handle, _) = runtime
                .start_local_with_signer(&folder, Vec::new(), Some(person), None, None)
                .await?;
            let asking = runtime.asking_app(&handle.id.0, "").await;
            assert_eq!(asking.app, "notes");
            assert_eq!(
                asking.publisher_did,
                crate::crypto::encode_signing_key_did(key)
            );
            runtime.stop_capsule_by_id(&handle.id.0).await?;
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn launch_refuses_a_revoked_recorded_folder() -> anyhow::Result<()> {
        let (runtime, home) = component_runtime().await;
        let publisher = crate::bundle_admission::tests::key(92);
        runtime
            .configure_capsule_admission(
                home.path(),
                &[hex::encode(publisher.verifying_key().to_bytes())],
                false,
            )
            .await?;
        let folder = home.path().join("recorded");
        signed_component_folder(&folder, "recorded", &publisher);
        crate::setup::write_install_cid(home.path(), &folder, &folder)?;
        let cid = crate::setup::recorded_install_cid(home.path(), &folder).unwrap();
        let notice = crate::bundle_start_tests::withdrawal(&publisher, &cid);
        crate::bundle_revocation::record_revocations(home.path(), &[notice])?;
        let error = runtime
            .run_local(&folder, Vec::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("bundle_revoked") && error.contains(&cid),
            "{error}"
        );
        assert!(runtime.list_capsules().await.is_empty());
        Ok(())
    }

    /// A folder start has no pin field, so its closure is the root alone:
    /// a component that names a requirement is refused before any load, on
    /// a non-dev Home whose install record holds the folder's CID and in dev
    /// mode alike.
    #[tokio::test]
    async fn local_component_refuses_unpinned_requirement_before_load() {
        for dev_mode in [false, true] {
            local_requirement_refused(dev_mode).await;
        }
    }

    async fn local_requirement_refused(dev_mode: bool) {
        let (runtime, temp) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[92; 32]);
        runtime
            .configure_capsule_admission(
                temp.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                dev_mode,
            )
            .await
            .unwrap();
        let folder = temp.path().join("local-requires");
        let bytes = signed_component_folder(&folder, "local-requires", &key);
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(folder.join("capsule.json")).unwrap()).unwrap();
        manifest.requires.push(elastos_common::CapsuleRequirement {
            name: "needed".to_string(),
            kind: elastos_common::RequirementKind::Capsule,
            cid: None,
        });
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(&bytes))
            .unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        crate::setup::record_install_cid(temp.path(), &folder, &folder);
        let error = runtime.run_local(&folder, Vec::new()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("bundle_requirement_unpinned: needed"),
            "dev_mode {dev_mode}: {error}"
        );
        assert!(runtime.list_capsules().await.is_empty());
    }

    /// A non-dev Home already admitted this folder: detached signature, trusted
    /// publisher, and a pinned requirement whose bundle is staged. The WASM
    /// start must reach the component load.
    #[cfg(all(unix, not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn admitted_detached_wasm_with_a_pinned_requirement_reaches_load_admitted() {
        use crate::bundle_admission::tests::{key, signed};
        use crate::stage_cmd::{bundle_cid, stage_bundle};

        let (runtime, temp) = component_runtime().await;
        let publisher = key(29);
        runtime
            .configure_capsule_admission(
                temp.path(),
                &[hex::encode(publisher.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let store = shared_home_bundle_and_trust_dir(temp.path());
        let wasm = quiet_component();
        let prepare = |name: &str, manifest: &serde_json::Value| {
            let folder = temp.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("capsule.json"),
                serde_json::to_vec(manifest).unwrap(),
            )
            .unwrap();
            std::fs::write(folder.join("app.component.wasm"), &wasm).unwrap();
            let cid = bundle_cid(&folder).unwrap();
            let signature = temp.path().join(format!("{name}.sig.json"));
            std::fs::write(&signature, signed(&cid, &publisher)).unwrap();
            (folder, cid, signature)
        };

        let dep_manifest: serde_json::Value =
            serde_json::from_str(&component_manifest_json("needed")).unwrap();
        let (dep_folder, dep_cid, dep_signature) = prepare("needed", &dep_manifest);
        stage_bundle(&runtime, &store, &dep_folder, &dep_signature)
            .await
            .unwrap();

        let mut root_manifest: serde_json::Value =
            serde_json::from_str(&component_manifest_json("served-wasm")).unwrap();
        root_manifest["requires"] = serde_json::json!([{
            "name": "needed",
            "kind": "capsule",
            "cid": dep_cid,
        }]);
        let (folder, root_cid, root_signature) = prepare("served-wasm", &root_manifest);
        stage_bundle(&runtime, &store, &folder, &root_signature)
            .await
            .unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(folder.join("capsule.json")).unwrap()).unwrap();
        assert!(raw.get("signature").is_none());
        assert!(raw["requires"][0].get("cid").is_some());

        let asked: elastos_bundle_identity::LabCid = root_cid.parse().unwrap();
        let admission = runtime
            .admit_folder_with_signer(&folder, Some(&asked))
            .await
            .unwrap();
        let did = elastos_identity::encode_did_key(&publisher.verifying_key()).unwrap();
        assert_eq!(admission.signer, Signer::Key { did });

        let handle = runtime
            .run_admitted_wasm_folder(&folder, &admission)
            .await
            .expect("a detached-signed pinned WASM folder loads");
        assert_eq!(handle.manifest.name, "served-wasm");
        assert!(
            handle.id.as_str().starts_with("component-"),
            "{}",
            handle.id.as_str()
        );
    }

    /// The dev-only component load refuses unless the owner turned dev mode
    /// on: a Runtime never configured and a Home with `dev_mode = false`
    /// both refuse it, so a normal start cannot reach unchecked bytes.
    #[tokio::test]
    async fn the_dev_component_load_needs_dev_mode() {
        for dev_mode in [None, Some(false), Some(true)] {
            let (runtime, temp) = component_runtime().await;
            let key = elastos_runtime::signature::SigningKey::from_bytes(&[93; 32]);
            if let Some(dev_mode) = dev_mode {
                runtime
                    .configure_capsule_admission(temp.path(), &[], dev_mode)
                    .await
                    .unwrap();
            }
            let folder = temp.path().join("dev-only");
            let bytes = signed_component_folder(&folder, "dev-only", &key);
            let manifest: CapsuleManifest =
                serde_json::from_slice(&std::fs::read(folder.join("capsule.json")).unwrap())
                    .unwrap();
            let component = runtime.component_provider.clone().unwrap();
            let loaded = runtime
                .load_dev_unsigned_component(&component, bytes, manifest)
                .await;
            match dev_mode {
                Some(true) => assert!(loaded.is_ok(), "{:?}", loaded.err()),
                _ => assert!(
                    loaded
                        .unwrap_err()
                        .to_string()
                        .contains("dev_unsigned_component_refused"),
                    "dev_mode {dev_mode:?}"
                ),
            }
        }
    }

    #[cfg(unix)]
    /// A component folder outside dev mode is walked once by the folder gate,
    /// and the bytes that walk read are the bytes that run. The test changes
    /// the entrypoint right after the walk: a second read would meet the new
    /// bytes, and the entrypoint-read hook would record that read.
    #[tokio::test]
    async fn a_component_folder_start_loads_the_bytes_its_gate_walk_read() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("capsule");
        signed_component_folder(&capsule_dir, "walked-bytes", &key);
        crate::setup::record_install_cid(temp_dir.path(), &capsule_dir, &capsule_dir);

        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        crate::component::AFTER_ENTRYPOINT_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_path| {
                counted.fetch_add(1, Ordering::SeqCst);
            }));
        });
        // The hook is taken away again however this test ends.
        struct ResetHook;
        impl Drop for ResetHook {
            fn drop(&mut self) {
                crate::component::AFTER_ENTRYPOINT_READ.with(|hook| *hook.borrow_mut() = None);
            }
        }
        let _reset = ResetHook;

        let entrypoint = capsule_dir.join("app.component.wasm");
        let walked = Arc::new(AtomicUsize::new(0));
        let seen = walked.clone();
        let launched = runtime
            .run_local_with_signer_observed(
                &capsule_dir,
                Vec::new(),
                |_| {},
                move |_bundle| {
                    seen.fetch_add(1, Ordering::SeqCst);
                    std::fs::write(&entrypoint, b"changed after the gate walk").unwrap();
                },
            )
            .await;

        assert_eq!(walked.load(Ordering::SeqCst), 1, "one gate walk");
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "the gate walk is the only read of the entrypoint"
        );
        assert_eq!(
            std::fs::read(capsule_dir.join("app.component.wasm")).unwrap(),
            b"changed after the gate walk"
        );
        let (_, signer) = launched.expect("the walked bytes are the bytes that run");
        let did = elastos_identity::encode_did_key(&key.verifying_key()).unwrap();
        assert_eq!(signer, Signer::Key { did });
    }

    /// The manifest the gate judges is the one the gate's walk read, not the
    /// one the caller read before the walk. The test replaces `capsule.json`
    /// right before the walk, as another process could, with a manifest of the
    /// same key and entrypoint under another name: the refusal names the name
    /// that walk read.
    #[tokio::test]
    async fn the_manifest_the_gate_checks_is_the_walked_one() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[78; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("two-manifests");
        let component = signed_component_folder(&capsule_dir, "probe-manifest", &key);
        let mut walked_manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("walked-manifest")).unwrap();
        elastos_runtime::signature::sign_capsule(
            &key,
            &mut walked_manifest,
            &elastos_runtime::signature::hash_content(&component),
        )
        .unwrap();
        let walked_json = serde_json::to_vec(&walked_manifest).unwrap();
        let manifest_path = capsule_dir.join("capsule.json");

        let launched = runtime
            .run_local_with_signer_observed(
                &capsule_dir,
                Vec::new(),
                move |_path| {
                    std::fs::write(&manifest_path, &walked_json).unwrap();
                },
                |_| {},
            )
            .await;
        let error = launched
            .expect_err("a folder no install recorded is refused")
            .to_string();
        assert!(error.contains("is not installed"), "{error}");
        assert!(error.contains("'walked-manifest'"), "{error}");
        assert!(!error.contains("'probe-manifest'"), "{error}");
        assert!(runtime.list_capsules().await.is_empty(), "nothing started");
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn an_installed_release_launch_admits_once() -> anyhow::Result<()> {
        use crate::setup::release_closure_tests::{install_row, signed_closure_with_seed};
        use bundle_admission::tests::DECISIONS;
        let _heavy = crate::test_support::enter_heavy_test().await;
        let manifest = serde_json::from_str(&component_manifest_json("app"))?;
        let wasm: &[u8] = &quiet_component();
        for size in [1, 33 * 1024 * 1024] {
            let data = vec![0; size];
            let files = [("app.component.wasm", wasm), ("a", &data), ("b", &data)];
            let bytes = crate::setup::tests::pack_manifest(&manifest, &files);
            let rows = [("app".into(), bytes)];
            let (home, release, _) = signed_closure_with_seed(&rows, &[], &[], None);
            install_row(&home, &release, "app", &rows[0].1, true).await;
            let dest = home.data.join("capsules/app");
            crate::setup::write_install_cid(&home.data, &dest, &dest)?;
            let (rt, _storage) = component_runtime().await;
            rt.configure_capsule_admission(&home.data, &[], false)
                .await?;
            DECISIONS.set(0);
            rt.run_local(&dest, vec![]).await?;
            assert_eq!(DECISIONS.replace(0), 1, "launch with {size}-byte files");
            let admission = rt.admit_folder_with_signer(&dest, None).await?;
            rt.run_admitted_wasm_folder(&dest, &admission).await?;
            assert_eq!(DECISIONS.get(), 1, "serve with {size}-byte files");
        }
        Ok(())
    }

    #[cfg(unix)]
    /// An installed folder starts from both entrances: the CLI's bounded
    /// start and the launch route's detached start.
    #[tokio::test]
    async fn an_installed_folder_starts_from_the_cli_and_the_route() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[72; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("installed");
        signed_component_folder(&capsule_dir, "installed-folder", &key);
        crate::setup::record_install_cid(temp_dir.path(), &capsule_dir, &capsule_dir);
        let did = elastos_identity::encode_did_key(&key.verifying_key()).unwrap();

        let (handle, signer) = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .expect("the CLI starts an installed folder");
        assert_eq!(signer, Signer::Key { did: did.clone() });
        assert_eq!(handle.manifest.name, "installed-folder");

        use bundle_admission::tests::DECISIONS;
        DECISIONS.set(0);
        let (_handle, signer) = runtime
            .start_local_with_signer(&capsule_dir, Vec::new(), None, None, None)
            .await
            .expect("the route starts an installed folder");
        assert_eq!(DECISIONS.get(), 1);
        assert_eq!(signer, Signer::Key { did });
        assert!(runtime
            .start_local_with_signer(
                &capsule_dir,
                Vec::new(),
                None,
                Some("another-capsule"),
                None
            )
            .await
            .is_err());
    }

    /// A folder signed by a trusted key that no install recorded and no
    /// by-CID slot accepted is refused on a Home outside dev mode, with the
    /// reason that names its walk CID.
    #[tokio::test]
    async fn a_signed_folder_with_no_record_is_refused_on_a_non_dev_home() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[73; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("unrecorded");
        signed_component_folder(&capsule_dir, "unrecorded-folder", &key);
        let cid = crate::stage_cmd::bundle_cid(&capsule_dir).unwrap();

        let error = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .expect_err("a folder no install recorded is refused");
        let text = error.to_string();
        assert!(text.contains("is not installed"), "{text}");
        assert!(text.contains(&cid), "{text}");
        assert!(runtime.list_capsules().await.is_empty(), "nothing started");
    }

    /// The same signed folder with no record starts in dev mode.
    #[tokio::test]
    async fn a_signed_folder_with_no_record_starts_in_dev_mode() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[74; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                true,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("dev-folder");
        signed_component_folder(&capsule_dir, "dev-folder", &key);

        let (_, signer) = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .expect("dev mode starts a signed folder with no record");
        let did = elastos_identity::encode_did_key(&key.verifying_key()).unwrap();
        assert_eq!(signer, Signer::Key { did });
    }

    /// A folder whose bytes changed after its install does not recompute to
    /// the recorded CID, so the gate refuses it.
    #[tokio::test]
    async fn a_folder_changed_after_its_install_is_refused() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[75; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("changed");
        signed_component_folder(&capsule_dir, "changed-folder", &key);
        crate::setup::record_install_cid(temp_dir.path(), &capsule_dir, &capsule_dir);
        // A file the manifest does not name and the signature does not cover:
        // the walk names different bytes, and the signature still passes.
        std::fs::write(capsule_dir.join("added-after-install.txt"), b"later").unwrap();

        let error = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .expect_err("a folder changed after its install is refused");
        assert!(error.to_string().contains("is not installed"), "{error}");
        assert!(runtime.list_capsules().await.is_empty(), "nothing started");
    }

    /// A folder with a file beside it that holds its own walk CID is still not
    /// installed: the gate reads this Home's install record, which no install
    /// wrote here, so both entries refuse it.
    #[tokio::test]
    async fn a_sidecar_beside_the_folder_does_not_record_an_install() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[79; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("sidecar-only");
        signed_component_folder(&capsule_dir, "sidecar-only", &key);
        let cid = crate::stage_cmd::bundle_cid(&capsule_dir).unwrap();
        // The file slice 4's install also writes, filled in here without one.
        std::fs::write(
            crate::setup::install_cid_record(&capsule_dir).unwrap(),
            format!("{cid}\n"),
        )
        .unwrap();

        let cli = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .map(|_| ())
            .expect_err("the CLI refuses a folder no install recorded")
            .to_string();
        let route = runtime
            .start_local_with_signer(&capsule_dir, Vec::new(), None, None, None)
            .await
            .map(|_| ())
            .expect_err("the route refuses a folder no install recorded")
            .to_string();
        assert!(cli.contains("is not installed"), "{cli}");
        assert!(cli.contains(&cid), "{cli}");
        assert_eq!(cli, route);
        assert!(runtime.list_capsules().await.is_empty(), "nothing started");
    }

    /// A by-CID slot staged from a signed bundle accepts the folder it was
    /// staged from, without an install record.
    #[tokio::test]
    async fn a_staged_folder_start_is_accepted_by_its_by_cid_slot() {
        let (runtime, temp_dir) = component_runtime().await;
        let data_dir = temp_dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[76; 32]);
        runtime
            .configure_capsule_admission(
                &data_dir,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("staged");
        signed_component_folder(&capsule_dir, "staged-folder", &key);
        let cid = crate::stage_cmd::bundle_cid(&capsule_dir).unwrap();
        let signature = temp_dir.path().join("staged.sig.json");
        std::fs::write(
            &signature,
            crate::bundle_admission::tests::signed(&cid, &key),
        )
        .unwrap();
        crate::stage_cmd::stage_bundle(&runtime, &data_dir, &capsule_dir, &signature)
            .await
            .expect("the signed bundle stages");

        let (_, signer) = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .expect("the staged CID accepts the folder it came from");
        let did = elastos_identity::encode_did_key(&key.verifying_key()).unwrap();
        assert_eq!(signer, Signer::Key { did });
    }

    /// The CLI's bounded start and the route's detached start give the same
    /// answer for a folder the gate does not accept.
    #[tokio::test]
    async fn the_cli_and_the_route_refuse_an_unrecorded_folder_alike() {
        let (runtime, temp_dir) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[77; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("same-answer");
        signed_component_folder(&capsule_dir, "same-answer", &key);

        let cli = runtime
            .run_local_with_signer(&capsule_dir, Vec::new(), None)
            .await
            .map(|_| ())
            .expect_err("the CLI refuses it")
            .to_string();
        let route = runtime
            .start_local_with_signer(&capsule_dir, Vec::new(), None, None, None)
            .await
            .map(|_| ())
            .expect_err("the route refuses it")
            .to_string();
        assert_eq!(cli, route);
        assert!(cli.contains("is not installed"), "{cli}");
    }

    /// A component file one byte over the cap is refused at launch, before the
    /// signature check, the import check or the compiler see it.
    #[tokio::test]
    async fn a_component_file_over_the_size_cap_is_refused_at_launch() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let runtime = Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        );
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        let capsule_dir = temp_dir.path().join("capsule");
        std::fs::create_dir_all(&capsule_dir).unwrap();
        std::fs::write(
            capsule_dir.join("capsule.json"),
            component_manifest_json("oversized-component"),
        )
        .unwrap();
        let file = std::fs::File::create(capsule_dir.join("app.component.wasm")).unwrap();
        file.set_len(8 * 1024 * 1024 + 1).unwrap();

        let error = runtime
            .run_local_with_principal(&capsule_dir, Vec::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid manifest: failed to read component entrypoint app.component.wasm: \
             component file is larger than the 8388608 byte limit"
        );
    }

    /// A Runtime whose one compute provider counts its loads, a capsule folder
    /// holding a signed microVM manifest whose entrypoint is `rootfs.ext4`, and
    /// the Home's admission set as asked.
    async fn entrypoint_fixture(
        dev_mode: bool,
    ) -> (Runtime, tempfile::TempDir, PathBuf, Arc<AtomicUsize>) {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let loads = Arc::new(AtomicUsize::new(0));
        let runtime = Runtime::new(
            storage,
            Arc::new(CountingComputeProvider {
                loads: loads.clone(),
            }),
        );
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[42; 32]);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                dev_mode,
            )
            .await
            .unwrap();
        let mut manifest = unsigned_manifest();
        manifest.name = "entrypoint-kind".to_string();
        manifest.capsule_type = CapsuleType::MicroVM;
        manifest.entrypoint = "rootfs.ext4".to_string();
        if !dev_mode {
            elastos_runtime::signature::sign_capsule(
                &key,
                &mut manifest,
                &hash_content(b"vm image bytes"),
            )
            .unwrap();
        }
        let dir = temp_dir.path().join("capsule");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        (runtime, temp_dir, dir, loads)
    }

    /// Upstream 2.0.2's row, on the fork's launch-route entry
    /// (`start_local_with_signer` carries the route's grant name).
    #[tokio::test]
    async fn runtime_launch_requires_the_authorized_manifest_name() {
        let (runtime, _temp, dir, loads) = entrypoint_fixture(true).await;
        std::fs::write(dir.join("rootfs.ext4"), b"vm image bytes").unwrap();
        // Runtime requires the manifest name authorized by the route.
        let error = runtime
            .start_local_with_signer(&dir, Vec::new(), None, Some("authorized-capsule"), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("launch grant mismatch"));
        assert_eq!(loads.load(Ordering::SeqCst), 0);
        runtime
            .start_local_with_signer(&dir, Vec::new(), None, Some("entrypoint-kind"), None)
            .await
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_regular_entrypoint_and_a_link_inside_the_capsule_folder_are_launched() {
        let (runtime, _temp, dir, loads) = entrypoint_fixture(true).await;
        std::fs::write(dir.join("rootfs.ext4"), b"vm image bytes").unwrap();
        runtime.run_local(&dir, Vec::new()).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);

        #[cfg(unix)]
        {
            std::fs::rename(dir.join("rootfs.ext4"), dir.join("image.bin")).unwrap();
            std::os::unix::fs::symlink("image.bin", dir.join("rootfs.ext4")).unwrap();
            runtime.run_local(&dir, Vec::new()).await.unwrap();
            assert_eq!(loads.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn a_folder_as_an_entrypoint_is_refused_before_the_provider_loads() {
        let (runtime, _temp, dir, loads) = entrypoint_fixture(true).await;
        std::fs::create_dir(dir.join("rootfs.ext4")).unwrap();
        let error = runtime.run_local(&dir, Vec::new()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid manifest: Entrypoint rootfs.ext4 is not a regular file"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_entrypoint_link_that_leads_out_of_the_capsule_folder_is_refused() {
        let (runtime, temp, dir, loads) = entrypoint_fixture(true).await;
        // A real file outside the capsule folder, where the link points.
        let outside = temp.path().join("outside.img");
        std::fs::write(&outside, b"vm image bytes").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("rootfs.ext4")).unwrap();
        let error = runtime.run_local(&dir, Vec::new()).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid manifest: Entrypoint rootfs.ext4 leads out of the capsule directory"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    /// Makes a pipe at `path`. If a launch is still blocked reading it after
    /// `launch` has been given ten seconds, opens it for writing once so the
    /// blocked reader ends, and reports the block.
    #[cfg(unix)]
    async fn launch_with_a_pipe_entrypoint(runtime: &Runtime, dir: &Path) -> Result<CapsuleHandle> {
        use std::os::unix::fs::OpenOptionsExt;
        let pipe = dir.join("rootfs.ext4");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success(), "mkfifo");
        let launch = runtime.run_local(dir, Vec::new());
        match tokio::time::timeout(std::time::Duration::from_secs(10), launch).await {
            Ok(result) => result,
            Err(_) => {
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&pipe);
                panic!("the launch blocked on a pipe that nobody writes to");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pipe_as_an_entrypoint_is_refused_and_never_opened() {
        // A Home that enforces signatures reads the entrypoint to hash it, so
        // an opened pipe would block here; a dev Home would hand it to the provider.
        for dev_mode in [false, true] {
            let (runtime, _temp, dir, loads) = entrypoint_fixture(dev_mode).await;
            let error = launch_with_a_pipe_entrypoint(&runtime, &dir)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Invalid manifest: Entrypoint rootfs.ext4 is not a regular file",
                "dev_mode {dev_mode}"
            );
            assert_eq!(loads.load(Ordering::SeqCst), 0, "dev_mode {dev_mode}");
        }
    }

    /// The detached signature names all files, including files compute
    /// does not open during load. Refusals leave the provider untouched.
    #[cfg(unix)]
    #[tokio::test]
    async fn launch_refuses_untrusted_signers_before_the_provider_loads() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let loads = Arc::new(AtomicUsize::new(0));
        let runtime = Runtime::new(
            storage,
            Arc::new(CountingComputeProvider {
                loads: loads.clone(),
            }),
        );
        let trusted = bundle_admission::tests::key(42);
        runtime
            .configure_capsule_admission(
                temp_dir.path(),
                &[hex::encode(trusted.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();

        let dir = temp_dir.path().join("foreign-vm");
        std::fs::create_dir(&dir).unwrap();
        let mut manifest = unsigned_manifest();
        manifest.name = "foreign-vm".into();
        manifest.capsule_type = CapsuleType::MicroVM;
        manifest.entrypoint = "rootfs.ext4".into();
        let mut value = serde_json::to_value(&manifest).unwrap();
        let manifest_file = dir.join("capsule.json");
        let other_file = dir.join("settings.txt");
        let sign = |key: &ed25519_dalek::SigningKey| {
            let cid = bundle_admission::walk_folder(&dir, bundle_admission::BUNDLE_WALK_BUDGET)
                .unwrap()
                .bundle
                .cid();
            let file = bundle_admission::bundle_signature_path(temp_dir.path(), &cid);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                &file,
                bundle_admission::tests::signed(&cid.to_string(), key),
            )
            .unwrap();
            file
        };
        for (step, expected) in [
            (0, "bundle_walk_no_manifest"),
            (1, "bundle_unsigned"),
            (2, "bundle_signature_not_accepted"),
            (3, "bundle_unsigned"),
            (4, "bundle_requirement_unpinned"),
        ] {
            match step {
                1 => {
                    std::fs::write(&manifest_file, serde_json::to_vec(&value).unwrap()).unwrap();
                    std::fs::write(dir.join("rootfs.ext4"), b"vm image").unwrap();
                    std::fs::write(&other_file, b"a").unwrap();
                }
                2 => {
                    sign(&bundle_admission::tests::key(9));
                }
                3 => {
                    sign(&trusted);
                    std::fs::write(&other_file, b"b").unwrap();
                }
                4 => {
                    value["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
                    std::fs::write(&manifest_file, serde_json::to_vec(&value).unwrap()).unwrap();
                    sign(&trusted);
                }
                _ => {}
            }
            let error = runtime.run_local(&dir, Vec::new()).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{step}: {error}");
            assert_eq!(loads.load(Ordering::SeqCst), 0);
        }
        std::fs::write(&manifest_file, serde_json::to_vec(&manifest).unwrap()).unwrap();
        std::fs::write(&other_file, b"a").unwrap();
        sign(&trusted);
        runtime.run_local(&dir, Vec::new()).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn descriptive_execution_types_refuse_generic_compute() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let loads = Arc::new(AtomicUsize::new(0));
        let runtime = Runtime::new(
            storage,
            Arc::new(CountingComputeProvider {
                loads: loads.clone(),
            }),
        );
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();
        for source in [
            include_str!("../../../../templates/capsules/web-app/capsule.json"),
            include_str!("../../../../templates/capsules/provider-contract/capsule.json"),
            include_str!("../../../../capsules/model-provider/capsule.json"),
            include_str!("../../../../capsules/home/capsule.json"),
            include_str!("../../../capsules/shell/capsule.json"),
        ] {
            let manifest: CapsuleManifest = serde_json::from_str(source).unwrap();
            manifest.validate().unwrap();
            let capsule_dir = temp_dir.path().join(&manifest.name);
            std::fs::create_dir_all(
                capsule_dir.join(std::path::Path::new(&manifest.entrypoint).parent().unwrap()),
            )
            .unwrap();
            std::fs::write(
                capsule_dir.join(&manifest.entrypoint),
                b"untrusted artifact",
            )
            .unwrap();
            std::fs::write(capsule_dir.join("capsule.json"), source).unwrap();
            assert!(runtime.get_provider_for_manifest(&manifest).is_none());
            let error = runtime
                .run_local(&capsule_dir, Vec::new())
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("No compute provider supports"),
                "{error}"
            );
        }
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn component_import_validation_fails_before_provider_load() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().to_path_buf())
                .await
                .unwrap(),
        );
        let loads = Arc::new(AtomicUsize::new(0));
        let compute = Arc::new(CountingComputeProvider {
            loads: loads.clone(),
        });
        let runtime = Runtime::new(storage, compute);
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();

        let capsule_dir = temp_dir.path().join("capsule");
        std::fs::create_dir_all(&capsule_dir).unwrap();
        std::fs::write(
            capsule_dir.join("app.component.wasm"),
            component_with_extra_import(),
        )
        .unwrap();
        std::fs::write(
            capsule_dir.join("capsule.json"),
            format!(
                r#"{{
                    "schema": "elastos.capsule/v1",
                    "version": "0.1.0",
                    "name": "bad-component",
                    "role": "app",
                    "type": "wasm",
                    "runtime_abi": "elastos.component/v1",
                    "bus_contract": "{}",
                    "wit_world_sha256": "{}",
                    "execution": "component",
                    "projections": ["cli"],
                    "entrypoint": "app.component.wasm"
                }}"#,
                ELASTOS_BUS_V1_CONTRACT,
                elastos_bus_v1_wit_sha256()
            ),
        )
        .unwrap();

        let err = runtime
            .run_local_with_principal(&capsule_dir, Vec::new(), None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("component import"));
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    /// A Runtime with the component provider, the real resource bridge, and a
    /// stored Agent whose root has principal-root protection, as on a Home.
    #[cfg(unix)]
    struct AgentHostRuntime {
        runtime: Arc<Runtime>,
        capability_manager: Arc<CapabilityManager>,
        pending_store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
        audit_log: Arc<AuditLog>,
        data_dir: std::path::PathBuf,
        agent_id: String,
        folder: std::path::PathBuf,
        _home: crate::agents::tests::Home,
        _temp: tempfile::TempDir,
        _providers: Arc<ProviderRegistry>,
    }

    /// The model that this Home's owner connected. It answers at once.
    #[cfg(unix)]
    pub(crate) struct NoteModel;

    #[cfg(unix)]
    impl NoteModel {
        const OFFER: &'static str = "model:openrouter";

        /// Offers this model to the agents of the Home in `data_dir`, as after
        /// its owner allowed it.
        pub(crate) async fn offer(
            registry: &ProviderRegistry,
            data_dir: &Path,
            owner: &crate::auth::PrincipalRecord,
        ) {
            crate::provider_claims::replace_builtin(registry, "model", Arc::new(Self))
                .await
                .expect("the model provider's claim");
            // Only an owner with a passkey can allow an outside model.
            let now = crate::auth::now_ts();
            let passkey = elastos_runtime::auth::ProofBinding::passkey_webauthn(
                elastos_runtime::auth::PasskeyWebAuthnBinding {
                    credential_id: "note".to_string(),
                    public_key: "note".to_string(),
                    sign_count: 1,
                    user_verified: true,
                    origin: "http://localhost".to_string(),
                    rp_id: "localhost".to_string(),
                    created_at: now,
                    last_used_at: now,
                    revoked_at: None,
                },
            );
            crate::auth::mutate_auth_state_for_test(data_dir, |state| {
                let mut people = state.principals.iter_mut();
                let stored = people.find(|person| person.principal_id == owner.principal_id);
                stored.unwrap().proof_binding = passkey;
            });
            let until = (now + 600) * 1000; // no yes for an online model lasts longer
            crate::api::plant_offer_approval(data_dir, Self::OFFER, &owner.proof_binding_id, until);
        }
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for NoteModel {
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> std::result::Result<
            elastos_runtime::provider::ResourceResponse,
            elastos_runtime::provider::ProviderError,
        > {
            Err(elastos_runtime::provider::ProviderError::Provider(
                "raw model fixture".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["model"]
        }

        fn name(&self) -> &'static str {
            "note-model"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> std::result::Result<serde_json::Value, elastos_runtime::provider::ProviderError>
        {
            Ok(match request["op"].as_str() {
                Some("offers_list") => serde_json::json!({"status": "ok", "data": {
                    "offers": [{"id": Self::OFFER, "title": "Note", "operation": "text.generate",
                        "input_schemas": [elastos_model_contract::TEXT_INPUT_V2_SCHEMA],
                        "input_modalities": ["text/plain"], "output_modalities": ["text/plain"],
                        "policy": {
                            "input_bytes_limit": 4096, "inline_output_bytes_limit": 1024}}],
                    "offer_revisions": {(Self::OFFER): "sha256:note"},
                }}),
                Some("runs_create") => {
                    let binding = serde_json::from_value(request["runtime_binding"].clone())
                        .expect("a run is bound to its agent");
                    serde_json::json!({"status": "ok", "data": {
                        "run_id": elastos_model_contract::model_run_id(&binding),
                        "offer_id": Self::OFFER,
                        "status": "completed",
                        "terminal": {"status": "completed", "output": {"text": "Dear Ana, come at six."}},
                    }})
                }
                _ => serde_json::json!({"status": "error", "code": "unsupported"}),
            })
        }
    }

    /// The owner's task for the agent, as System stores it.
    #[cfg(unix)]
    pub(crate) fn give_agent_task(data_dir: &Path, agent_id: &str, task: &str) {
        let root = crate::auth::principal_stored_localhost_root(Some(data_dir), agent_id).unwrap();
        let uri = format!("{root}/Documents/task.txt");
        let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
        crate::auth::write_protected_principal_root_object(
            data_dir,
            agent_id,
            &root,
            &uri,
            &path,
            task.as_bytes(),
        )
        .unwrap();
    }

    /// What the running agent shows now.
    #[cfg(unix)]
    pub(crate) async fn agent_says(runtime: &Runtime, agent_id: &str) -> String {
        let mut says = String::new();
        for session in runtime.live_sessions_for_agent(agent_id).await {
            let frame = runtime.host_state().read_v2_frame(Some(agent_id), &session);
            if let Some(frame) = frame {
                let answer = crate::component::v2_frame_answer(&frame).unwrap();
                says += &String::from_utf8(answer).unwrap();
            }
        }
        says
    }

    /// Waits until the agent's own screen says this.
    #[cfg(unix)]
    pub(crate) async fn agent_screen_with(
        runtime: &Runtime,
        agent_id: &str,
        handle: &CapsuleHandle,
        words: &str,
    ) -> String {
        let mut last = String::new();
        let shown = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let frame = runtime
                    .host_state()
                    .read_v2_frame(Some(agent_id), &handle.id.0);
                if let Some(frame) = frame {
                    let answer = crate::component::v2_frame_answer(&frame).unwrap();
                    last = String::from_utf8(answer).unwrap();
                }
                if last.contains(words) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            shown.is_ok(),
            "the agent's screen does not say {words:?}: {last}"
        );
        last
    }

    #[cfg(unix)]
    async fn agent_host_runtime() -> AgentHostRuntime {
        use crate::bundle_admission::tests::key;
        use crate::stage_cmd::bundle_cid;
        let temp = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/agent-host");
        let folder = temp.path().join("agent-host");
        std::fs::create_dir_all(&folder).unwrap();
        let component = std::fs::read(source.join("agent-host.component.wasm")).unwrap();
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(source.join("capsule.json")).unwrap()).unwrap();
        assert_eq!(
            manifest.agent.as_ref().map(|agent| agent.kind),
            Some(elastos_common::AgentKind::Agent),
        );
        let publisher = key(108);
        elastos_runtime::signature::sign_capsule(
            &publisher,
            &mut manifest,
            &hash_content(&component),
        )
        .unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("agent-host.component.wasm"), component).unwrap();
        let cid = bundle_cid(&folder).unwrap();
        let (home, agents) = crate::agents::tests::home_with_agents_if_built(1, &cid)
            .expect("Agent Host guest rows need agents built");
        let agent_id = agents.into_iter().next().unwrap();
        let data_dir = home.path().to_path_buf();
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        );
        let component_provider = Arc::new(ComponentProvider::new());
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(component_provider),
        ));
        runtime
            .configure_capsule_admission(
                &data_dir,
                &[hex::encode(publisher.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store = Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit_log.clone()),
        );
        let providers = Arc::new(ProviderRegistry::new());
        NoteModel::offer(&providers, &data_dir, &home.owner).await;
        runtime
            .set_provider_registry(
                providers.clone(),
                capability_manager.clone(),
                pending_store.clone(),
                data_dir.clone(),
            )
            .await;
        give_agent_task(&data_dir, &agent_id, "Invite Ana to dinner, in invite.md");
        AgentHostRuntime {
            runtime,
            capability_manager,
            pending_store,
            audit_log,
            data_dir,
            agent_id,
            folder,
            _home: home,
            _temp: temp,
            _providers: providers,
        }
    }

    #[cfg(unix)]
    fn agent_host_journal(fx: &AgentHostRuntime) -> (String, String) {
        let root =
            crate::auth::principal_stored_localhost_root(Some(&fx.data_dir), &fx.agent_id).unwrap();
        let journal = format!("{root}/.AppData/Agents/agent-host/tasks/main/journal");
        (root, journal)
    }

    /// Starts the agent as its owner's Start does. It stays until it is stopped.
    #[cfg(unix)]
    async fn start_agent_host(fx: &AgentHostRuntime) -> CapsuleHandle {
        let admission = crate::agent_admission::admit_launch(
            &fx.data_dir,
            &fx.data_dir,
            Some(crate::agents::tests::OWNER_ID),
            Some(&fx.agent_id),
            crate::agent_admission::walk_launch(&fx.folder).unwrap(),
        )
        .unwrap()
        .unwrap();
        let started = fx
            .runtime
            .run_local_admitted(&fx.folder, Vec::new(), admission)
            .await;
        started.expect("the agent host starts").0
    }

    /// The agent's next question. `None`: this has come before one.
    #[cfg(unix)]
    async fn question_before(
        fx: &AgentHostRuntime,
        come: impl Fn() -> bool,
    ) -> Option<elastos_runtime::capability::pending::PendingCapabilityRequest> {
        let asked = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let next = fx.pending_store.list_pending().await.into_iter().next();
                if next.is_some() || come() {
                    break next;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        });
        match asked.await {
            Ok(next) => next,
            Err(_) => panic!(
                "the agent host must ask for a grant; it says {}",
                agent_says(&fx.runtime, &fx.agent_id).await
            ),
        }
    }

    #[cfg(unix)]
    async fn next_pending(
        fx: &AgentHostRuntime,
    ) -> elastos_runtime::capability::pending::PendingCapabilityRequest {
        question_before(fx, || false).await.unwrap()
    }

    /// The owner says yes to one question.
    #[cfg(unix)]
    async fn grant(
        fx: &AgentHostRuntime,
        pending: elastos_runtime::capability::pending::PendingCapabilityRequest,
    ) -> (String, elastos_runtime::capability::Action) {
        let token = fx.capability_manager.grant_for_principal_did(
            pending.session_id.as_str(),
            fx.runtime.bridge_principal_did(pending.session_id.as_str()),
            pending.resource.clone(),
            pending.action,
            TokenConstraints::default(),
            None,
        );
        fx.pending_store
            .grant_request(pending.id.as_str(), token, GrantDuration::Session)
            .await
            .unwrap();
        (pending.resource.as_str().to_string(), pending.action)
    }

    /// The owner says yes to the two questions about the journal.
    #[cfg(unix)]
    async fn grant_journal(
        fx: &AgentHostRuntime,
    ) -> Vec<(String, elastos_runtime::capability::Action)> {
        let write = grant(fx, next_pending(fx).await).await;
        vec![write, grant(fx, next_pending(fx).await).await]
    }

    /// How many steps the stored plan of this Home's agent has. `None`: it has
    /// handed in no plan yet.
    pub(crate) fn stored_plan_steps(data_dir: &Path) -> Option<usize> {
        let plans = std::fs::read_dir(data_dir.join("inspect-actions")).ok()?;
        let steps = plans
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|end| end == "json"))
            .count();
        (steps > 0).then_some(steps)
    }

    fn component_invoke_outcomes(audit_log: &AuditLog) -> Vec<(String, String)> {
        audit_log
            .recent_events(100)
            .iter()
            .filter_map(|event| match event {
                AuditEvent::Custom {
                    event_type,
                    details,
                } if event_type == "component.invoke.completed" => Some((
                    details["operation"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    details["outcome"].as_str().unwrap_or_default().to_string(),
                )),
                _ => None,
            })
            .collect()
    }

    /// The agent stores its journal before it asks to submit a plan, and reads
    /// it back when it starts again.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "loads capsules/agent-host/agent-host.component.wasm; run capsules/agent-host/run-e2e.sh"]
    async fn the_agent_host_writes_and_reads_its_journal_through_the_real_bridge() {
        use elastos_runtime::capability::Action;
        use sha2::{Digest, Sha256};
        let fx = agent_host_runtime().await;
        let (root, journal) = agent_host_journal(&fx);
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(&fx.data_dir, &journal).unwrap();
        let stored = || {
            crate::auth::read_principal_root_object(
                &fx.data_dir,
                &fx.agent_id,
                &root,
                &journal,
                &path,
            )
            .unwrap()
        };
        let handle = start_agent_host(&fx).await;
        let mut asked = Vec::new();
        let planned = || stored_plan_steps(&fx.data_dir).is_some();
        while let Some(pending) = question_before(&fx, planned).await {
            asked.push(grant(&fx, pending).await);
        }
        // The agent now waits for the owner's decision on its plan. The owner
        // refuses it, which needs no passkey and has no document effect.
        let request_id = agent_host_plan_request(&fx).await;
        crate::api::gateway::deny_agent_plan_request(
            &fx.data_dir,
            &fx._home.owner.principal_id,
            &request_id,
        )
        .unwrap();
        let screen =
            agent_screen_with(&fx.runtime, &fx.agent_id, &handle, "You said no to my plan").await;
        assert!(screen.contains("invite.md was not written"), "{screen}");
        let mut expected = vec![
            (journal.clone(), Action::Write),
            (journal.clone(), Action::Read),
            (
                "localhost://inspect/submit_agent_plan".to_string(),
                Action::Write,
            ),
            (format!("{root}/Documents/task.txt"), Action::Read),
        ];
        let mut kept = vec!["Invite Ana to dinner", "You said no"];
        // Where a plan has one step, the agent asks the model itself. A plan of
        // several steps holds the question, and Home asks.
        if stored_plan_steps(&fx.data_dir) == Some(1) {
            let offer = hex::encode(Sha256::digest(NoteModel::OFFER));
            expected.extend([
                ("localhost://model/offers".to_string(), Action::Read),
                (
                    format!("localhost://model/offers/sha256/{offer}/runs"),
                    Action::Execute,
                ),
            ]);
            kept.push("Dear Ana, come at six.");
        }
        assert_eq!(asked, expected);
        assert!(fx.pending_store.list_pending().await.is_empty());

        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.windows(4).any(|window| window == b"EAHJ"),
            "stored encrypted"
        );
        let plain = stored();
        assert_eq!(&plain[..4], b"EAHJ");
        assert_eq!(plain[4..6], 2u16.to_le_bytes());
        let outcomes = component_invoke_outcomes(&fx.audit_log);
        assert!(
            outcomes.contains(&("write".to_string(), "ok".to_string())),
            "{outcomes:?}"
        );
        assert!(
            outcomes.contains(&("read".to_string(), "ok".to_string())),
            "{outcomes:?}"
        );
        let block = crate::api::gateway::agent_plan_approval_block(&fx.data_dir, &request_id)
            .expect("the refused plan cannot be approved");
        assert!(block.contains("denied"), "{block}");
        let document = format!("{root}/Documents/invite.md");
        let document =
            elastos_common::localhost::rooted_localhost_fs_path(&fx.data_dir, &document).unwrap();
        assert!(!document.exists(), "a refused plan writes no document");

        // The next start reads the stored journal and goes on in it.
        fx.runtime.stop(&handle).await.unwrap();
        let holds = |journal: &[u8], words: &str| {
            journal
                .windows(words.len())
                .any(|part| part == words.as_bytes())
        };
        let again = start_agent_host(&fx).await;
        let asked = grant_journal(&fx).await;
        assert_eq!(
            asked,
            [
                (journal.clone(), Action::Write),
                (journal.clone(), Action::Read)
            ]
        );
        let pending = next_pending(&fx).await;
        assert_eq!(
            pending.resource.as_str(),
            "localhost://inspect/submit_agent_plan"
        );
        let next = stored();
        assert_ne!(next, plain, "the second start stored a version of its own");
        for words in kept {
            assert!(holds(&next, words), "the journal lost {words:?}");
        }
        fx.runtime.stop(&again).await.unwrap();
    }

    /// The request id of the guest's submitted plan, read from the owner's
    /// Inbox card once the guest has submitted it.
    #[cfg(unix)]
    async fn agent_host_plan_request(fx: &AgentHostRuntime) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let cards = crate::api::gateway::inbox_request_entries_for_test(
                    &fx.data_dir,
                    &fx._home.owner.principal_id,
                    Some(&fx._home.owner.proof_binding_id),
                    crate::auth::PrincipalKind::Human,
                )
                .await;
                let card = cards.iter().find_map(|(id, kind, _)| {
                    (kind == "agent_plan")
                        .then(|| id.strip_prefix("agent-plan-request:"))
                        .flatten()
                });
                if let Some(request_id) = card {
                    break request_id.to_string();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the agent host must submit its plan to the owner")
    }

    /// A journal written by the agent host's format 1 encoder (examples/
    /// agent-host at f873957): two turns, a person's "goal\nship it", a goal
    /// record and a read.
    const AGENT_HOST_FORMAT_1_JOURNAL: &[&str] = &[
        "4541484a010001000000000000000000000000000000000000000000000000000000000000000000",
        "000000000000000000000000000000000008000000012500000001011f000000596f752061726520",
        "74686520456c6173744f53206167656e7420686f73742ea02b08ad6c00bb31f647037293207751f5",
        "3c2263c8327d802d0366362842eae0010b00000002030500000068656c6c6fe95bec7ef4c055b5ac",
        "9bd4132a121f4b80fee6f9e9ab1840c2b9987db191557d012300000001021d0000005265706c7920",
        "696e206f6e652073686f7274207061726167726170682ee0d8f303b4006e394934144da53d29f29f",
        "d5b7af273f5049ee9adfb35ee3e16a011100000002030b0000007365636f6e64207475726e3c58cd",
        "0c1acd922f79f72b8863e82f6e5b17bc062114e1c3424e3361521380e7012b000000010225000000",
        "4b656570207468652066697273742073797374656d206c696e6520756e6368616e6765642e1f2116",
        "24b9d75a3b0e9be6368b55c6910e9e32513e8604c8ebb90c2df05e969d011200000002030c000000",
        "676f616c0a73686970206974989306519e8b7d7906f58012c704d5e9235617efa2bf2a905644396e",
        "a975da40011a000000020314000000676f616c0a66696e69736820746865206e6f7465afa8d8a679",
        "d52cb425643fc8d448d7edea3d8eb3ec9ab24c3b77063190a654b1017a0000000209740000003120",
        "62366139386439636539613264393134393238386661336466343264333737633365343237333761",
        "666463646166373134653333633061313030623531303630206c6f63616c686f73743a2f2f557365",
        "72732f73656c662f446f63756d656e74732f6e6f7465732e7478740a616c7068610a488b95a013ae",
        "a1d802a5c30e7d04ecfa818ba6e06b0c028fa53f8383a013674a488b95a013aea1d802a5c30e7d04",
        "ecfa818ba6e06b0c028fa53f8383a013674a",
    ];

    /// A stored journal of format 1: the agent does no task and says why, and
    /// the stored object is not touched.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "loads capsules/agent-host/agent-host.component.wasm; run capsules/agent-host/run-e2e.sh"]
    async fn the_agent_host_refuses_a_format_1_journal_with_its_reason() {
        let fx = agent_host_runtime().await;
        let (root, journal) = agent_host_journal(&fx);
        let hex: String = AGENT_HOST_FORMAT_1_JOURNAL.concat();
        let old: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect();
        assert_eq!(old[4..6], 1u16.to_le_bytes());
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(&fx.data_dir, &journal).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            &fx.data_dir,
            &fx.agent_id,
            &root,
            &journal,
            &path,
            &old,
        )
        .unwrap();
        let handle = start_agent_host(&fx).await;
        let asked = grant_journal(&fx).await;
        // Exactly the text that its owner reads.
        agent_screen_with(
            &fx.runtime,
            &fx.agent_id,
            &handle,
            "journal format 1 not supported; start a new task",
        )
        .await;
        assert_eq!(
            asked,
            vec![
                (journal.clone(), elastos_runtime::capability::Action::Write),
                (journal.clone(), elastos_runtime::capability::Action::Read),
            ],
            "a format 1 journal stops before the submit ask"
        );
        assert!(fx.pending_store.list_pending().await.is_empty());
        let stored = crate::auth::read_principal_root_object(
            &fx.data_dir,
            &fx.agent_id,
            &root,
            &journal,
            &path,
        )
        .unwrap();
        assert_eq!(stored, old, "the old object is not touched");
    }

    /// No task is no fault: the agent says where to write one. A task that Home
    /// cannot open is not called missing, and names no place on this computer.
    /// Once a task is there, a press of the agent's button goes on with it.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "loads capsules/agent-host/agent-host.component.wasm; run capsules/agent-host/run-e2e.sh"]
    async fn the_agent_host_tells_a_missing_task_from_one_that_does_not_open() {
        let fx = agent_host_runtime().await;
        let (root, _journal) = agent_host_journal(&fx);
        let task = format!("{root}/Documents/task.txt");
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(&fx.data_dir, &task).unwrap();
        std::fs::remove_file(&path).unwrap();
        let handle = start_agent_host(&fx).await;
        let press = || async {
            let frame = fx
                .runtime
                .host_state()
                .read_v2_frame(Some(&fx.agent_id), &handle.id.0)
                .expect("the agent shows a screen");
            let guests = fx.runtime.component_guests().unwrap();
            guests
                .press_v2_frame(Some(&fx.agent_id), &handle.id.0, frame.revision, "again")
                .await
                .expect("the agent's button is there");
        };
        let says =
            |words: &'static str| agent_screen_with(&fx.runtime, &fx.agent_id, &handle, words);
        grant_journal(&fx).await;
        grant(&fx, next_pending(&fx).await).await;
        assert_eq!(grant(&fx, next_pending(&fx).await).await.0, task);
        let none = says("I have no task yet").await;
        assert!(
            none.contains("Open “Task and documents” in System under Agents and write one for me."),
            "{none}"
        );

        std::fs::write(&path, b"no file of Home").unwrap();
        press().await;
        let shut = says("I could not read my task").await;
        assert!(shut.contains("Home could not open it"), "{shut}");
        assert!(!shut.contains("task.txt"), "{shut}");

        give_agent_task(&fx.data_dir, &fx.agent_id, "Invite Ana to dinner");
        press().await;
        assert_eq!(grant(&fx, next_pending(&fx).await).await.0, task);
        let planned = || stored_plan_steps(&fx.data_dir).is_some();
        while let Some(pending) = question_before(&fx, planned).await {
            grant(&fx, pending).await;
        }
        says("a plan in Inbox").await;
        fx.runtime.stop(&handle).await.unwrap();
    }

    /// The owner denies both journal requests: the agent makes no other ask,
    /// sends no resource call, and stores nothing.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "loads capsules/agent-host/agent-host.component.wasm; run capsules/agent-host/run-e2e.sh"]
    async fn the_agent_host_stores_nothing_when_its_journal_grants_are_denied() {
        let fx = agent_host_runtime().await;
        let (_root, journal) = agent_host_journal(&fx);
        let handle = start_agent_host(&fx).await;
        for _ in 0..2 {
            let pending = next_pending(&fx).await;
            assert_eq!(pending.resource.as_str(), journal);
            fx.pending_store
                .deny_request_by(pending.id.as_str(), "not now", Settler::Shell)
                .await
                .unwrap();
        }
        agent_screen_with(
            &fx.runtime,
            &fx.agent_id,
            &handle,
            "Without my notes I start no task",
        )
        .await;
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(&fx.data_dir, &journal).unwrap();
        assert!(!path.exists());
        assert!(fx.pending_store.list_pending().await.is_empty());
        assert!(component_invoke_outcomes(&fx.audit_log).is_empty());
    }

    /// A capsule started by its CID is held to its asks by the real bridge.
    /// The bus fixture component asks the Runtime for a read grant on its
    /// probe resource, then reads it. Staged with a manifest that asks for
    /// exactly that, its request reaches the shell as a pending request: the
    /// ask itself granted nothing. Granted there, the read reaches the
    /// provider and the run ends well, and no ceiling is left behind. Staged
    /// with an ask on the same resource that lists only `write`, the bridge
    /// refuses the request for the read, in the sentence that names the
    /// action; no prompt is made and the provider sees nothing more.
    #[tokio::test]
    async fn a_capsule_started_by_cid_is_held_to_its_asks_by_the_real_bridge() {
        use crate::bundle_admission::tests::{key, signed};
        use crate::stage_cmd::{bundle_cid, stage_bundle};
        let temp_dir = tempfile::tempdir().unwrap();
        let data_dir = temp_dir.path().join("data");
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        ));
        let publisher = key(71);
        let trusted = [hex::encode(publisher.verifying_key().to_bytes())];
        runtime
            .configure_capsule_admission(temp_dir.path(), &trusted, false)
            .await
            .unwrap();
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store = Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit_log.clone()),
        );
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(BusConformanceProvider::default());
        crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        // A Home without its folder counts as locked.
        let runtime_data = temp_dir.path().join("runtime-data");
        std::fs::create_dir(&runtime_data).unwrap();
        runtime
            .set_provider_registry(
                registry.clone(),
                capability_manager.clone(),
                pending_store.clone(),
                runtime_data,
            )
            .await;

        let component = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"),
        )
        .unwrap();
        let probe = "elastos://test/bus/probe";
        // Stage a bundle named `name` whose manifest asks for `actions` on the probe.
        let staged = |name: &'static str, actions: &'static [&'static str]| {
            let (runtime, data_dir, component) = (runtime.clone(), data_dir.clone(), &component);
            let folder = temp_dir.path().join("source").join(name);
            let signature = temp_dir.path().join(format!("{name}.sig.json"));
            let publisher = &publisher;
            async move {
                let mut manifest: serde_json::Value =
                    serde_json::from_str(&component_manifest_json(name)).unwrap();
                manifest["asks"] = serde_json::json!([{"resource": probe, "actions": actions}]);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
                std::fs::write(folder.join("app.component.wasm"), component).unwrap();
                let cid = bundle_cid(&folder).unwrap();
                std::fs::write(&signature, signed(&cid, publisher)).unwrap();
                stage_bundle(&runtime, &data_dir, &folder, &signature)
                    .await
                    .unwrap();
                cid
            }
        };
        let start = |cid: String| {
            let (runtime, data_dir) = (runtime.clone(), data_dir.clone());
            tokio::spawn(async move {
                let person = Some("person:local:bus-conformance".to_string());
                let ran = runtime.run_by_bundle(&data_dir, &cid, Vec::new(), person);
                ran.await.map(|(handle, _)| handle.manifest.name)
            })
        };

        // Inside the asks.
        let launch = start(staged("asks-read", &["read"]).await);
        let pending = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(request) = pending_store.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a request inside the asks reaches the shell");
        assert_eq!(pending.resource.as_str(), "localhost://test/bus/probe");
        assert_eq!(pending.action, elastos_runtime::capability::Action::Read);
        assert!(provider.requests.lock().await.is_empty(), "no grant yet");
        let capsule_id = pending.session_id.as_str().to_string();
        assert_eq!(
            runtime.ceiling_of(&capsule_id),
            Some(vec![format!("{probe} [read]")]),
            "while it runs, its ceiling is its asks"
        );
        let token = capability_manager.grant(
            pending.session_id.as_str(),
            pending.resource.clone(),
            pending.action,
            TokenConstraints::default(),
            None,
        );
        pending_store
            .grant_request(pending.id.as_str(), token, GrantDuration::Session)
            .await
            .unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), launch)
            .await
            .expect("the run ends after the grant")
            .expect("the launch task does not panic");
        assert_eq!(ended.unwrap(), "asks-read");
        assert_eq!(provider.requests.lock().await.len(), 1);
        assert_eq!(runtime.ceiling_of(&capsule_id), None, "none left after");

        // Beyond the asks: the same resource, but the action is not listed.
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            start(staged("asks-write", &["write"]).await),
        )
        .await
        .expect("a refused run ends at once")
        .expect("the launch task does not panic")
        .expect_err("the request for the read is refused");
        assert_eq!(refused.code(), "bundle_start_failed");
        let sentence = format!("capsule manifest does not declare authority to read {probe}");
        assert!(refused.to_string().contains(&sentence), "{refused}");
        assert!(
            pending_store.list_pending().await.is_empty(),
            "no prompt was made"
        );
        assert_eq!(provider.requests.lock().await.len(), 1, "nothing more");
    }

    /// A6-R. Two admitted agents run two component instances with distinct
    /// principals and sessions. A's token is minted for A's session and filed
    /// for A; B's own pending request is settled with a leaked copy. B's guest
    /// presents it and the real
    /// bridge refuses it at `validate`'s caller step with `capability_denied`
    /// before the provider is reached; the audit names B as the caller of the
    /// failed use and `wrong_capsule` as the reason. A's own invoke is the
    /// control: the provider is called exactly once, for A.
    #[cfg(unix)]
    #[tokio::test]
    async fn sibling_token_refused() {
        if !crate::agents::build_allows() {
            return;
        }
        use crate::bundle_admission::tests::key;
        use crate::stage_cmd::bundle_cid;
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        ));
        let publisher = key(107);
        let trusted = [hex::encode(publisher.verifying_key().to_bytes())];
        let component = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"),
        )
        .unwrap();
        let probe = "elastos://test/bus/probe";
        let folder = temp_dir.path().join("agent-host");
        std::fs::create_dir_all(&folder).unwrap();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("agent-host")).unwrap();
        manifest.asks = serde_json::from_value(serde_json::json!([
            {"resource": probe, "actions": ["read"]}
        ]))
        .unwrap();
        manifest.agent = Some(elastos_common::AgentDeclaration {
            kind: elastos_common::AgentKind::Agent,
        });
        elastos_runtime::signature::sign_capsule(
            &publisher,
            &mut manifest,
            &hash_content(&component),
        )
        .unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join("app.component.wasm"), &component).unwrap();
        let cid = bundle_cid(&folder).unwrap();
        let (home, agents) = crate::agents::tests::home_with_agents_if_built(2, &cid)
            .expect("A6-R agent row requires prototype agents");
        let data_dir = home.path().to_path_buf();
        assert_ne!(agents[0], agents[1], "two distinct A5 agent principals");
        for agent in &agents {
            assert!(
                agent.starts_with("agent:v2:"),
                "A5 agent principal: {agent}"
            );
            let root =
                crate::auth::principal_stored_localhost_root(Some(&data_dir), agent).unwrap();
            assert!(root.starts_with("localhost://UsersAI/"), "{root}");
        }
        runtime
            .configure_capsule_admission(&data_dir, &trusted, false)
            .await
            .unwrap();
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store = Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit_log.clone()),
        );
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(BusConformanceProvider::default());
        crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        runtime
            .set_provider_registry(
                registry.clone(),
                capability_manager.clone(),
                pending_store.clone(),
                data_dir.clone(),
            )
            .await;

        let start = |agent: &str| {
            let admission = crate::agent_admission::admit_launch(
                &data_dir,
                &data_dir,
                Some(home.owner.principal_id.as_str()),
                Some(agent),
                crate::agent_admission::walk_launch(&folder).unwrap(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(admission.actor(), agent);
            let (runtime, folder) = (runtime.clone(), folder.clone());
            tokio::spawn(async move {
                runtime
                    .run_local_admitted(&folder, Vec::new(), admission)
                    .await
                    .map(|(handle, _)| handle)
            })
        };

        let launch_a = start(&agents[0]);
        let a_pending = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(held) = pending_store.list_pending().await.into_iter().next() {
                    break held;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("A asks for its grant");
        let launch_b = start(&agents[1]);

        // Two instances, two sessions: the one probe is asked for twice.
        let pending = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let held = pending_store.list_pending().await;
                if held.len() == 2 {
                    break held;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both instances ask the shell for the probe");
        let b_pending = pending
            .into_iter()
            .find(|request| request.id != a_pending.id)
            .expect("B has its own request");
        let a_session = a_pending.session_id.as_str().to_string();
        let b_session = b_pending.session_id.as_str().to_string();
        assert_ne!(a_session, b_session, "two instances are two sessions");

        // A's token, minted for A's session. Filed for A, and also handed to
        // B's own pending request: a leaked sibling token.
        let a_did = crate::agents::agent_did_for_principal(&data_dir, &agents[0])
            .unwrap()
            .unwrap();
        let b_did = crate::agents::agent_did_for_principal(&data_dir, &agents[1])
            .unwrap()
            .unwrap();
        assert_ne!(a_did, b_did);
        assert_eq!(
            runtime.bridge_principal_did(&a_session).as_ref(),
            Some(&a_did)
        );
        assert_eq!(
            runtime.bridge_principal_did(&b_session).as_ref(),
            Some(&b_did)
        );
        let a_token = capability_manager.grant_for_principal_did(
            &a_session,
            runtime.bridge_principal_did(&a_session),
            a_pending.resource.clone(),
            a_pending.action,
            TokenConstraints::default(),
            None,
        );
        assert_eq!(a_token.principal_did(), Some(a_did.as_str()));
        for request in [&a_pending, &b_pending] {
            pending_store
                .grant_request(request.id.as_str(), a_token.clone(), GrantDuration::Session)
                .await
                .unwrap();
        }

        let (left, right) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::join!(launch_a, launch_b)
        })
        .await
        .expect("both activations end");
        assert_eq!(runtime.bridge_principal_did(&a_session), None);
        assert_eq!(runtime.bridge_principal_did(&b_session), None);
        let (left, right) = (
            left.expect("the first launch task does not panic"),
            right.expect("the second launch task does not panic"),
        );
        let calls = provider.requests.lock().await.clone();
        assert_eq!(
            calls.len(),
            1,
            "the provider is called once, for A; B's call never reaches it"
        );
        assert_eq!(
            calls[0]["probe"], "bus-v1-conformance",
            "A's probe is the one provider call"
        );
        let (ran, refused) = match (left, right) {
            (Ok(handle), Err(refusal)) | (Err(refusal), Ok(handle)) => (handle, refusal),
            _ => panic!("exactly one instance uses its own grant and completes"),
        };
        assert_eq!(ran.id.0, a_session, "A's own token runs A's own instance");
        assert!(
            refused.to_string().contains("BusError::Denied"),
            "B's component receives the bridge denial: {refused}"
        );
        assert!(
            refused.to_string().contains("Capability validation failed"),
            "B's invoke is refused by the capability check: {refused}"
        );

        // The bridge persists the principal and session of the component
        // invocation, independently of the capability-use audit below.
        let completed: Vec<_> = crate::auth::load_auth_state(&data_dir)
            .unwrap()
            .audit
            .into_iter()
            .filter(|event| event.event_type == "component.invoke.completed")
            .collect();
        assert_eq!(
            completed.len(),
            2,
            "one completed invoke per agent: {completed:?}"
        );
        for (principal, session, result) in [
            (&agents[0], &a_session, "ok"),
            (&agents[1], &b_session, "denied"),
        ] {
            assert!(
                completed.iter().any(|event| {
                    event.principal_id.as_deref() == Some(principal.as_str())
                        && event.session_id.as_deref() == Some(session.as_str())
                        && event.result == result
                }),
                "{principal} must own its {result} persisted invoke event: {completed:?}"
            );
        }

        let events = audit_log.recent_events(2_000);
        let token_id = a_token.id().to_string();
        let uses: Vec<(String, bool)> = events
            .iter()
            .filter_map(|event| match event {
                AuditEvent::CapabilityUse {
                    token_id: used,
                    capsule_id,
                    success,
                    ..
                } if used == &token_id => Some((capsule_id.clone(), *success)),
                _ => None,
            })
            .collect();
        assert!(
            uses.contains(&(a_session.clone(), true)),
            "A's use of its own token is audited with A as the caller: {uses:?}"
        );
        assert!(
            uses.contains(&(b_session.clone(), false)),
            "B's use of A's token is audited with B as the caller: {uses:?}"
        );
        assert_eq!(uses.len(), 2, "one use each: {uses:?}");

        let warnings: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                AuditEvent::SecurityWarning {
                    warning_type,
                    details,
                    ..
                } if warning_type == "capability_validation_failed" => Some(details.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            warnings.len(),
            1,
            "exactly one failed validation: {warnings:?}"
        );
        assert!(
            warnings[0].contains("wrong_capsule"),
            "the audit records wrong_capsule as the reason: {}",
            warnings[0]
        );
        assert!(
            warnings[0].contains(&b_session),
            "the same record names B as the caller: {}",
            warnings[0]
        );

        // The guest's BusError maps the wire code to Denied. Inspect the same
        // bridge entry with B's leaked token to pin its exact wire code.
        let context = crate::resource_bridge::BridgeContext {
            provider_registry: registry,
            capability_manager: capability_manager.clone(),
            pending_store: pending_store.clone(),
            capsule_id: b_session.clone(),
            session_id: b_session.clone(),
            principal_id: Some(agents[1].clone()),
            principal_did: Some(b_did),
            manifest_capabilities: manifest.resource_authority_bounds(),
            data_dir: Some(data_dir.clone()),
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: None,
            plan_book: None,
        };
        let line = serde_json::json!({
            "id": 99,
            "request": {
                "type": "resource_invoke", "uri": probe, "operation": "read",
                "token": crate::app_grant_id::id_for_app(&a_token).unwrap(),
                "body": {"probe": "bus-v1-conformance"}
            }
        })
        .to_string();
        let denied = crate::resource_bridge::handle_component_resource_request(&line, context)
            .await
            .unwrap();
        assert_eq!(denied["response"]["code"], "capability_denied", "{denied}");
        assert_eq!(
            provider.requests.lock().await.len(),
            1,
            "only A reached the provider"
        );
    }

    /// B2-undeclared. The signed asks are the whole ceiling. A request for a
    /// resource the asks never named is refused by the real bridge in the
    /// sentence that names the action and the resource, though the capsule is
    /// loaded unsealed because it has asks: no prompt is made and the
    /// provider is not reached. The control is the same component under an
    /// ask on the resource it requests: it reaches the shell, and granted
    /// there it reads once and ends well.
    #[tokio::test]
    async fn a_request_for_a_resource_the_signed_manifest_never_asked_for_is_refused() {
        use crate::bundle_admission::tests::{key, signed};
        use crate::stage_cmd::{bundle_cid, stage_bundle};
        let temp_dir = tempfile::tempdir().unwrap();
        let data_dir = temp_dir.path().join("data");
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(Arc::new(ComponentProvider::new())),
        ));
        let publisher = key(103);
        let trusted = [hex::encode(publisher.verifying_key().to_bytes())];
        runtime
            .configure_capsule_admission(temp_dir.path(), &trusted, false)
            .await
            .unwrap();
        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store = Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit_log.clone()),
        );
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(BusConformanceProvider::default());
        crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        // A Home without its folder counts as locked.
        let runtime_data = temp_dir.path().join("runtime-data");
        std::fs::create_dir(&runtime_data).unwrap();
        runtime
            .set_provider_registry(
                registry.clone(),
                capability_manager.clone(),
                pending_store.clone(),
                runtime_data,
            )
            .await;

        let component = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"),
        )
        .unwrap();
        let probe = "elastos://test/bus/probe";
        let elsewhere = "elastos://test/bus/elsewhere";
        // Stage a bundle named `name` whose asks declare `actions` on `resource`.
        let staged = |name: &'static str,
                      resource: &'static str,
                      actions: &'static [&'static str]| {
            let (runtime, data_dir, component) = (runtime.clone(), data_dir.clone(), &component);
            let folder = temp_dir.path().join("source").join(name);
            let signature = temp_dir.path().join(format!("{name}.sig.json"));
            let publisher = &publisher;
            async move {
                let mut manifest: serde_json::Value =
                    serde_json::from_str(&component_manifest_json(name)).unwrap();
                manifest["asks"] = serde_json::json!([{"resource": resource, "actions": actions}]);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
                std::fs::write(folder.join("app.component.wasm"), component).unwrap();
                let cid = bundle_cid(&folder).unwrap();
                std::fs::write(&signature, signed(&cid, publisher)).unwrap();
                stage_bundle(&runtime, &data_dir, &folder, &signature)
                    .await
                    .unwrap();
                cid
            }
        };
        let start = |cid: String| {
            let (runtime, data_dir) = (runtime.clone(), data_dir.clone());
            tokio::spawn(async move {
                let person = Some("person:local:bus-conformance".to_string());
                let ran = runtime.run_by_bundle(&data_dir, &cid, Vec::new(), person);
                ran.await.map(|(handle, _)| handle.manifest.name)
            })
        };

        // The control: the ask names the resource the component requests.
        let launch = start(staged("asks-probe", probe, &["read"]).await);
        let pending = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(request) = pending_store.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a request inside the asks reaches the shell");
        assert_eq!(pending.resource.as_str(), "localhost://test/bus/probe");
        assert_eq!(pending.action, elastos_runtime::capability::Action::Read);
        let token = capability_manager.grant(
            pending.session_id.as_str(),
            pending.resource.clone(),
            pending.action,
            TokenConstraints::default(),
            None,
        );
        pending_store
            .grant_request(pending.id.as_str(), token, GrantDuration::Session)
            .await
            .unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), launch)
            .await
            .expect("the run ends after the grant")
            .expect("the launch task does not panic");
        assert_eq!(ended.unwrap(), "asks-probe");

        // Beyond the asks: the resource is not one the signed manifest asked
        // for, though the same ask would admit it with one word changed.
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            start(staged("asks-elsewhere", elsewhere, &["read"]).await),
        )
        .await
        .expect("a refused run ends at once")
        .expect("the launch task does not panic")
        .expect_err("the request for the probe is refused");
        assert_eq!(refused.code(), "bundle_start_failed");
        let sentence = format!("capsule manifest does not declare authority to read {probe}");
        assert!(refused.to_string().contains(&sentence), "{refused}");
        assert!(
            pending_store.list_pending().await.is_empty(),
            "no prompt was made"
        );
        assert_eq!(
            provider.requests.lock().await.len(),
            1,
            "the provider saw only the granted read"
        );
    }

    #[tokio::test]
    async fn component_conformance_exercises_bus_authorization_dispatch_and_audit() {
        let temp_dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp_dir.path().join("storage"))
                .await
                .unwrap(),
        );
        let component_provider = Arc::new(ComponentProvider::new());
        let runtime = Arc::new(Runtime::with_providers_and_component(
            storage,
            Vec::new(),
            Some(component_provider.clone()),
        ));
        runtime
            .configure_capsule_admission(temp_dir.path(), &[], true)
            .await
            .unwrap();

        let audit_log = Arc::new(AuditLog::new());
        let capability_manager = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit_log.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending_store = Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit_log.clone()),
        );
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(BusConformanceProvider::default());
        crate::provider_claims::replace_builtin(&registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let data_dir = temp_dir.path().join("runtime-data");
        std::fs::create_dir_all(&data_dir).unwrap();
        elastos_identity::load_or_create_did(&data_dir).unwrap();
        runtime
            .set_provider_registry(
                registry.clone(),
                capability_manager.clone(),
                pending_store.clone(),
                data_dir,
            )
            .await;

        let fixture_dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/components/bus-v1");
        let launch_runtime = runtime.clone();
        let launch_fixture = fixture_dir.clone();
        let launch = tokio::spawn(async move {
            launch_runtime
                .run_local_with_principal(
                    &launch_fixture,
                    Vec::new(),
                    Some(crate::resource_bridge::BridgePrincipal::for_test(
                        "person:local:bus-conformance",
                    )),
                )
                .await
        });

        let pending = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(request) = pending_store.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("component must create a pending capability request");

        assert_eq!(pending.resource.as_str(), "localhost://test/bus/probe");
        assert_eq!(pending.action, elastos_runtime::capability::Action::Read);
        assert_eq!(pending.reason, "verify the Component-to-Bus authority path");
        assert!(pending.session_id.as_str().starts_with("component-"));

        let token = capability_manager.grant(
            pending.session_id.as_str(),
            pending.resource.clone(),
            pending.action,
            TokenConstraints::default(),
            None,
        );
        pending_store
            .grant_request(pending.id.as_str(), token, GrantDuration::Session)
            .await
            .unwrap();

        let handle = tokio::time::timeout(std::time::Duration::from_secs(5), launch)
            .await
            .expect("component must finish after the grant")
            .expect("component launch task must not panic")
            .expect("component must complete the Bus conformance flow");
        assert_eq!(handle.manifest.name, "bus-v1-conformance");

        let requests = provider.requests.lock().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["op"], "read");
        assert_eq!(requests[0]["probe"], "bus-v1-conformance");
        drop(requests);

        let events = audit_log.recent_events(32);
        assert!(events.iter().any(|event| matches!(
            event,
            AuditEvent::CapabilityRequested { resource, .. }
                if resource == "localhost://test/bus/probe"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            AuditEvent::CapabilityUse { capsule_id, success: true, .. }
                if capsule_id == pending.session_id.as_str()
        )));
        let requested_audit = events.iter().find_map(|event| match event {
            AuditEvent::Custom {
                event_type,
                details,
            } if event_type == "component.invoke.requested" => {
                details.get("audit_id").and_then(|value| value.as_str())
            }
            _ => None,
        });
        let completed_audit = events.iter().find_map(|event| match event {
            AuditEvent::Custom {
                event_type,
                details,
            } if event_type == "component.invoke.completed" => {
                details.get("audit_id").and_then(|value| value.as_str())
            }
            _ => None,
        });
        assert!(requested_audit.is_some());
        assert_eq!(requested_audit, completed_audit);

        let denied_runtime = runtime.clone();
        let denied_fixture = fixture_dir.clone();
        let denied_launch = tokio::spawn(async move {
            denied_runtime
                .run_local_with_principal(
                    &denied_fixture,
                    Vec::new(),
                    Some(crate::resource_bridge::BridgePrincipal::for_test(
                        "person:local:bus-conformance",
                    )),
                )
                .await
        });
        let denied_pending = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(request) = pending_store.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("second component activation must request a capability");
        let wrong_action_token = capability_manager.grant(
            denied_pending.session_id.as_str(),
            denied_pending.resource.clone(),
            elastos_runtime::capability::Action::Write,
            TokenConstraints::default(),
            None,
        );
        pending_store
            .grant_request(
                denied_pending.id.as_str(),
                wrong_action_token,
                GrantDuration::Session,
            )
            .await
            .unwrap();

        let denied = tokio::time::timeout(std::time::Duration::from_secs(5), denied_launch)
            .await
            .expect("denied component activation must finish")
            .expect("denied component task must not panic")
            .expect_err("wrong-action grant must not authorize provider dispatch");
        assert!(denied.to_string().contains("Component capsule denied"));
        assert_eq!(provider.requests.lock().await.len(), 1);
        assert!(audit_log.recent_events(64).iter().any(|event| matches!(
            event,
            AuditEvent::Custom { event_type, details }
                if event_type == "component.invoke.completed"
                    && details["capsule_id"] == denied_pending.session_id.as_str()
                    && details["outcome"] == "denied"
        )));
        assert!(matches!(
            component_provider.status(&handle).await,
            Err(ElastosError::CapsuleNotFound(_))
        ));
    }

    /// A3-R S4+S5 fix 4. The first stop's reason is the cause the end
    /// records; a later stop raises the same flag and changes nothing else.
    #[test]
    fn a_later_stop_keeps_the_first_cause() {
        let stop = ActivationStop::new(Some(std::path::PathBuf::from("/plan-wait-unit-test")));
        assert_eq!(stop.cause(), None);
        stop.request("first");
        assert!(stop.flag.requested.load(Ordering::Acquire));
        stop.request("second");
        assert_eq!(stop.cause().as_deref(), Some("stopped: first"));
        assert!(stop.flag.requested.load(Ordering::Acquire));
    }

    /// A3-R S4+S5 fix 1. A stop given to the provider while the component is
    /// still loading takes it away, and the start that follows fails as the
    /// stop's doing. A start interrupted by the stop is the stop's doing too;
    /// a start that ends on its own fuel is the guest's failure.
    #[tokio::test]
    async fn a_start_the_stop_took_away_is_the_stops_doing() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("app.component.wasm"), quiet_component()).unwrap();
        let manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("taken-away")).unwrap();
        let component = ComponentProvider::new();
        let handle = component.load(temp.path(), manifest).await.unwrap();
        component.stop(&handle).await.unwrap();
        let err = match component.start_resident(&handle).await {
            Ok(_) => panic!("a component the stop took away started"),
            Err(err) => err,
        };
        assert!(start_ended_by_stop(&err), "{err}");
        assert!(start_ended_by_stop(&ElastosError::Compute(
            STOPPED_BEFORE_RUN.to_string()
        )));
        let own = "Failed to instantiate component capsule: all fuel consumed by WebAssembly";
        assert!(!start_ended_by_stop(&ElastosError::Compute(
            own.to_string()
        )));
    }

    pub(crate) fn v2_home_bytes(kind: &str) -> Vec<u8> {
        let source = include_str!("../../../tests/fixtures/components/v2-resident.wat");
        let source = match kind {
            "trap" => source.replacen(
                "call $new global.set $set\n      call $next)",
                "call $new global.set $set\n      unreachable)",
                1,
            ),
            "spin" => source.replacen(
                "call $new global.set $set\n      call $next)",
                "call $new global.set $set\n      (loop $spin br $spin) i32.const 0)",
                1,
            ),
            // Its parts can be read, but the compiler refuses it.
            "invalid" => source.replacen(
                "call $new global.set $set\n      call $next)",
                "call $new global.set $set\n      call $next drop)",
                1,
            ),
            _ => source.to_string(),
        };
        wat::parse_str(source).expect("v2 home guest")
    }

    pub(crate) fn paid_import_error() -> String {
        let reason = crate::component::validate_component_imports_for_packages(
            &component_with_extra_import(),
            &elastos_common::app_interfaces(),
        )
        .unwrap_err();
        assert!(
            reason.starts_with(r#"component import "wasi:filesystem/types@0.2.0" is not allowed;"#)
        );
        reason
    }

    #[cfg(unix)]
    async fn paid_folder(
        name: &str,
        bytes: &[u8],
    ) -> (Runtime, tempfile::TempDir, std::path::PathBuf) {
        let (runtime, temp) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[73; 32]);
        runtime
            .configure_capsule_admission(
                temp.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let folder = temp.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json(name)).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        manifest.access = Some(elastos_common::AccessPolicy {
            chain: "base-mainnet".to_string(),
            contract: format!("0x{}", "ab".repeat(20)),
            item_id: "7".to_string(),
            witnesses: Vec::new(),
        });
        if name == "agent-host" {
            manifest.agent = Some(elastos_common::AgentDeclaration {
                kind: elastos_common::AgentKind::Agent,
            });
            manifest.resources.model_tokens = Some(100);
        }
        manifest.validate().expect("a valid signed access policy");
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(bytes))
            .unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(folder.join(&manifest.entrypoint), bytes).unwrap();
        crate::setup::record_install_cid(temp.path(), &folder, &folder);

        (runtime, temp, folder)
    }

    #[cfg(unix)]
    async fn open_paid_folder(
        runtime: &Runtime,
        folder: &Path,
        allow: bool,
    ) -> std::result::Result<(CapsuleHandle, Signer), LaunchError> {
        runtime
            .set_access_gate(Arc::new(crate::bundle_start_tests::PaidGate(allow)))
            .await;
        let person = BridgePrincipal::for_test("person:local:bus-conformance");
        runtime
            .start_local_with_signer(folder, vec![], Some(person), None, None)
            .await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn allowed_paid_folder_starts_and_stops() {
        let (runtime, _temp, folder) = paid_folder("paid", &v2_home_bytes("stay")).await;
        let (handle, _) = open_paid_folder(&runtime, &folder, true).await.unwrap();
        let id = handle.id.as_str();
        let running = wait_v2_status(&runtime, id, true).await;
        assert_eq!(running.status, CAPSULE_RUNNING);
        runtime.stop_capsule_by_id(id).await.unwrap();
        let stopped = wait_v2_status(&runtime, id, false).await;
        assert_eq!(stopped.status, CAPSULE_STOPPED);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn allowed_paid_folder_still_checks_imports() {
        let (runtime, _temp, folder) = paid_folder("paid", &component_with_extra_import()).await;
        let err = open_paid_folder(&runtime, &folder, true).await.unwrap_err();
        assert!(
            matches!(&err, LaunchError::Other(ElastosError::InvalidManifest(text)) if text == &paid_import_error()),
            "{err}"
        );
        assert!(runtime.list_capsules().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn denied_paid_folder_precedes_invalid_bytes() {
        let (runtime, _temp, folder) = paid_folder("paid", b"not-valid-wasm").await;
        let err = open_paid_folder(&runtime, &folder, false)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LaunchError::Access(AccessDenial::OwnershipDenied)),
            "{err}"
        );
        assert!(runtime.list_capsules().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn paid_agent_refused_before_opening_model_budget() {
        if !crate::agents::build_allows() {
            return;
        }
        let (runtime, _temp, folder) = paid_folder("agent-host", b"not-valid-wasm").await;
        let cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
        let (home, agents) = crate::agents::tests::home_with_agents_if_built(1, &cid)
            .expect("paid agent test requires agents in this build");
        runtime.model_budget.mark_bind_failed();
        for mode in [LaunchMode::bounded(), LaunchMode::Detached] {
            let admission = crate::agent_admission::admit_launch(
                home.path(),
                home.path(),
                Some(crate::agents::tests::OWNER_ID),
                Some(&agents[0]),
                crate::agent_admission::walk_launch(&folder).unwrap(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(admission.model_token_ceiling(), 100);
            let facts = AgentStartFacts {
                agent_id: &agents[0],
                owner: crate::agents::tests::OWNER_ID,
                host_cid: &cid,
                launch_id: "paid-agent",
                expires_at: u64::MAX,
                data_dir: home.path(),
            };
            let err = match mode {
                LaunchMode::Bounded(..) => {
                    runtime.run_local_admitted(&folder, vec![], admission).await
                }
                _ => runtime.start_agent_once(&folder, admission, facts).await,
            }
            .unwrap_err();
            assert!(!runtime.agent_live_run_held(&agents[0]));
            assert!(!runtime.admitted_load_in_flight());
            assert!(
                matches!(&err, ElastosError::InvalidManifest(text) if text == "a paid app does not start as an agent"),
                "{err}"
            );
            assert!(runtime.model_token_ceilings_held().is_empty());
            assert!(runtime.list_capsules().await.is_empty());
        }
    }

    /// P8-c: a paid folder start needs a signed-in holder and a rights check.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_paid_v2_component_is_refused_before_load_until_access_is_enforced() {
        let bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-context.wat"
        ))
        .unwrap();
        let (runtime, _temp, folder) = paid_folder("paid", &bytes).await;
        let error = runtime
            .start_local_with_signer(&folder, Vec::new(), None, None, None)
            .await
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Permission denied: {}", AccessDenial::PrincipalRequired)
        );
        let error = runtime
            .start_local_with_signer(
                &folder,
                Vec::new(),
                Some(BridgePrincipal::for_test("person:local:paid")),
                None,
                None,
            )
            .await
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Compute error: {}", AccessDenial::NotConfigured)
        );
        assert!(runtime.list_capsules().await.is_empty(), "nothing started");
    }

    /// The installed folder checks the signed item before a component load.
    #[cfg(unix)]
    #[tokio::test]
    async fn paid_folder_requires_a_person_and_ownership_before_load() {
        // The import parser accepts this module, but Wasmtime cannot compile it.
        let bytes = wat::parse_str(
            r#"(component
                (core module (func (result i32)))
                (instance $app)
                (export "elastos:core/lifecycle@0.1.0" (instance $app)))"#,
        )
        .unwrap();
        let (runtime, _temp, folder) = paid_folder("paid", &bytes).await;
        let error = runtime
            .run_local(&folder, Vec::new())
            .await
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(error, ElastosError::PermissionDenied(why)
            if why == "a paid app starts only for a signed-in person"));
        let error = open_paid_folder(&runtime, &folder, false)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Permission denied: this person does not hold the paid item"
        );
        let failure = open_paid_folder(&runtime, &folder, true)
            .await
            .unwrap_err()
            .to_string();
        assert!(failure.contains("Failed to compile component capsule"));
        assert!(runtime.list_capsules().await.is_empty(), "nothing started");
    }

    /// The guest returns both context records through Wasmtime's task result.
    /// Signed folder launches exercise run_signer's binding, including its
    /// existing/absent device identity and the v1 path's independence from it.
    #[cfg(unix)]
    #[tokio::test]
    async fn v2_runtime_launch_context_is_isolated() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let (runtime, temp) = component_runtime().await;
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        runtime
            .configure_capsule_admission(
                temp.path(),
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        let bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-context.wat"
        ))
        .unwrap();
        let mut folders = Vec::new();
        for name in ["first", "second"] {
            let folder = temp.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let mut manifest: CapsuleManifest =
                serde_json::from_str(&component_manifest_json(name)).unwrap();
            manifest.description = Some(name.to_string());
            elastos_common::name_app_interfaces(&mut manifest);
            elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(&bytes))
                .unwrap();
            std::fs::write(
                folder.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            std::fs::write(folder.join(&manifest.entrypoint), &bytes).unwrap();
            crate::setup::record_install_cid(temp.path(), &folder, &folder);
            let cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
            folders.push((folder, cid));
        }
        assert_ne!(folders[0].1, folders[1].1);
        // Neither launch creates identity files. Then both see the existing DID.
        for existing in [false, true] {
            let device = if existing {
                elastos_identity::store::load_or_create_did(temp.path())
                    .unwrap()
                    .1
            } else {
                "-".into()
            };
            let mut handles = Vec::new();
            let did = "did:key:profile";
            let person = || Some(BridgePrincipal::for_test_with_did("person:local:a", did));
            for (folder, _) in &folders {
                let (handle, _) = runtime
                    .run_local_with_signer(folder, Vec::new(), person())
                    .await
                    .unwrap();
                handles.push(handle);
            }
            if existing {
                use crate::bundle_admission::tests::signed;
                use crate::stage_cmd::{bundle_cid, stage_bundle};
                let dir = temp.path();
                let folder = dir.join("resident");
                std::fs::create_dir(&folder).unwrap();
                let manifest =
                    crate::bundle_start_tests::v2_manifest("agent-demo", serde_json::Value::Null);
                std::fs::write(folder.join("capsule.json"), manifest).unwrap();
                std::fs::write(folder.join("app.component.wasm"), &bytes).unwrap();
                let inventory = r#"{"external":{},"capsules":{},"profiles":{}}"#;
                std::fs::write(dir.join("components.json"), inventory).unwrap();
                let cid = bundle_cid(&folder).unwrap();
                let sig = dir.join("probe.sig.json");
                std::fs::write(&sig, signed(&cid, &key)).unwrap();
                stage_bundle(&runtime, dir, &folder, &sig).await.unwrap();
                let start = runtime.start_resident_by_bundle(dir, &cid, person());
                let (handle, _) = start.await.unwrap();
                assert_eq!(runtime.bridge_principal_did(&handle.id.0), Some(did.into()));
                folders.push((folder, cid));
                handles.push(handle);
            }
            assert_ne!(handles[0].id, handles[1].id);
            for handle in &handles {
                let row = wait_v2_status(&runtime, handle.id.as_str(), true).await;
                assert!(row.ended_at.is_none(), "{row:?}");
            }
            for handle in &handles {
                runtime
                    .component_provider
                    .as_ref()
                    .unwrap()
                    .deliver_grant_revoked(&handle.id, "context-probe")
                    .await
                    .unwrap();
            }
            for (handle, (_, cid)) in handles.iter().zip(&folders) {
                let ended = wait_v2_status(&runtime, handle.id.as_str(), false).await;
                // Nobody allowed this app to know who the person is.
                let report = format!("{cid}|{0}|{0}|{device}", handle.id.0);
                assert!(
                    ended.cause.as_deref().unwrap().contains(&report),
                    "{ended:?}"
                );
                runtime
                    .component_provider
                    .as_ref()
                    .unwrap()
                    .stop(handle)
                    .await
                    .unwrap();
            }
            assert_eq!(temp.path().join("identity").exists(), existing);
        }
        let identity = temp.path().join("identity");
        let device_key = identity.join("device.key");
        let lock = identity.join("identity.lock");
        let held_lock = temp.path().join("held-identity.lock");
        std::fs::rename(&lock, &held_lock).unwrap();
        assert!(runtime
            .run_local_with_signer(&folders[0].0, Vec::new(), None)
            .await
            .is_err());
        assert!(!lock.exists());
        std::fs::rename(&held_lock, &lock).unwrap();
        // A permissive key and a symlinked identity directory each fail closed.
        std::fs::set_permissions(&device_key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = runtime
            .run_local_with_signer(&folders[0].0, Vec::new(), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("owner-only"), "{error}");
        std::fs::set_permissions(&device_key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let held_identity = temp.path().join("held-identity");
        std::fs::rename(&identity, &held_identity).unwrap();
        symlink(&held_identity, &identity).unwrap();
        assert!(runtime
            .run_local_with_signer(&folders[0].0, Vec::new(), None)
            .await
            .is_err());
        // Bus v1 owns no launch device context, so the same unsafe path is irrelevant.
        let v1 = temp.path().join("legacy");
        signed_component_folder(&v1, "legacy", &key);
        crate::setup::record_install_cid(temp.path(), &v1, &v1);
        runtime
            .run_local_with_signer(&v1, Vec::new(), None)
            .await
            .unwrap();
        // A by-CID start consumes the narrow bundle manifest and its external signature.
        std::fs::write(v1.join("capsule.json"), component_manifest_json("legacy")).unwrap();
        let cid = crate::stage_cmd::bundle_cid(&v1).unwrap();
        let signature = temp.path().join("legacy-bundle.sig.json");
        std::fs::write(
            &signature,
            crate::bundle_admission::tests::signed(&cid, &key),
        )
        .unwrap();
        crate::stage_cmd::stage_bundle(&runtime, temp.path(), &v1, &signature)
            .await
            .unwrap();
        runtime
            .run_by_bundle(temp.path(), &cid, Vec::new(), None)
            .await
            .unwrap();
        std::fs::remove_file(&identity).unwrap();
        std::fs::rename(&held_identity, &identity).unwrap();
        // With agents built, the admitted path carries the walked CID and
        // resolves its device from this Runtime's Home, independent of folders.
        for (folder, _) in &folders {
            let mut manifest: CapsuleManifest =
                serde_json::from_slice(&std::fs::read(folder.join("capsule.json")).unwrap())
                    .unwrap();
            manifest.name = "agent-host".into();
            manifest.agent = Some(elastos_common::AgentDeclaration {
                kind: elastos_common::AgentKind::Agent,
            });
            elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash_content(&bytes))
                .unwrap();
            std::fs::write(
                folder.join("capsule.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            let cid = crate::stage_cmd::bundle_cid(folder).unwrap();
            let Some((home, agents)) = crate::agents::tests::home_with_agents_if_built(1, &cid)
            else {
                continue;
            };
            let device = elastos_identity::store::load_or_create_did(home.path())
                .unwrap()
                .1;
            let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
            let providers = Arc::new(ProviderRegistry::new());
            runtime
                .set_provider_registry(
                    providers.clone(),
                    Arc::new(elastos_runtime::capability::CapabilityManager::new(
                        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
                        audit.clone(),
                        Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
                    )),
                    Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit)),
                    home.path().to_path_buf(),
                )
                .await;
            let admission = crate::agent_admission::admit_launch(
                home.path(),
                home.path(),
                Some(crate::agents::tests::OWNER_ID),
                Some(&agents[0]),
                crate::agent_admission::walk_launch(folder).unwrap(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(admission.bundle_cid(), cid);
            let (handle, _) = runtime
                .run_local_admitted(folder, Vec::new(), admission)
                .await
                .unwrap();
            wait_v2_status(&runtime, handle.id.as_str(), true).await;
            runtime
                .component_provider
                .as_ref()
                .unwrap()
                .deliver_grant_revoked(&handle.id, "context-probe")
                .await
                .unwrap();
            let ended = wait_v2_status(&runtime, handle.id.as_str(), false).await;
            // An agent is told its own identity without asking for it.
            let did = crate::agents::live_agent_did(
                home.path(),
                crate::agents::tests::OWNER_ID,
                &agents[0],
            );
            let did = did.unwrap().unwrap();
            let report = format!("{cid}|{did}|{0}|{0}|{device}", handle.id.0);
            assert!(
                ended.cause.as_deref().unwrap().contains(&report),
                "{ended:?}"
            );
            runtime
                .component_provider
                .as_ref()
                .unwrap()
                .stop(&handle)
                .await
                .unwrap();
        }
    }

    /// Lima's host toolchain compiles these tests and does not install the
    /// guest target. A Mac toolchain already has it. The build uses that
    /// same sysroot, in its own directories, so the host test compile is left
    /// alone.
    #[cfg(unix)]
    pub(crate) fn build_guest_component(source: &Path, out_dir: &Path) {
        if let Some(program) = crate::binaries::Needs::Guest(source).handed_over() {
            std::fs::write(out_dir.join(entrypoint_of(source)), program).unwrap();
            return;
        }
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let sysroot = std::process::Command::new("rustc")
            .args(["--print", "sysroot"])
            .current_dir(&repo)
            .output()
            .expect("rustc prints its sysroot");
        assert!(
            sysroot.status.success(),
            "rustc --print sysroot failed: {}",
            String::from_utf8_lossy(&sysroot.stderr)
        );
        let root = String::from_utf8_lossy(&sysroot.stdout);
        let root = root.trim();
        let installed = Path::new(root)
            .join("lib/rustlib/wasm32-unknown-unknown")
            .is_dir();
        if !installed {
            let added = std::process::Command::new("rustup")
                .args(["target", "add", "wasm32-unknown-unknown"])
                .current_dir(&repo)
                .output()
                .expect("rustup target add");
            assert!(
                added.status.success(),
                "wasm32-unknown-unknown is missing from {root} and rustup could not add it\n{}",
                String::from_utf8_lossy(&added.stderr)
            );
        }
        let output = std::process::Command::new("bash")
            .arg(repo.join("scripts/build-component-capsule.sh"))
            .arg(source)
            .current_dir(&repo)
            .env("COMPONENT_CAPSULE_OUT_DIR", out_dir)
            .env("CARGO_TARGET_DIR", out_dir.join("cargo-target"))
            .env("CARGO_BUILD_BUILD_DIR", out_dir.join("cargo-build"))
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC")
            .output()
            .expect("start the component build");
        assert!(
            output.status.success(),
            "component build failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    fn entrypoint_of(source: &Path) -> String {
        let manifest = std::fs::read(source.join("capsule.json")).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
        manifest["entrypoint"].as_str().unwrap().to_owned()
    }

    /// The program of the app in this folder, compiled once per test process.
    #[cfg(unix)]
    pub(crate) fn guest_program(source: &Path) -> Vec<u8> {
        static BUILT: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Vec<u8>>> =
            std::sync::Mutex::new(std::collections::BTreeMap::new());
        let mut built_before = BUILT.lock().unwrap_or_else(|error| error.into_inner());
        let program = built_before.entry(source.into()).or_insert_with(|| {
            let built = tempfile::tempdir().unwrap();
            build_guest_component(source, built.path());
            std::fs::read(built.path().join(entrypoint_of(source))).unwrap()
        });
        program.clone()
    }

    /// Compile each shipped guest once per test process. Each caller reads its
    /// own manifest and admits a private copy of the bytes into its Runtime.
    #[cfg(unix)]
    pub(crate) fn shipped_guest(app: &str) -> (CapsuleManifest, Vec<u8>) {
        let source = crate::api::capsule_inventory::development_capsule_dir(app);
        let manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(source.join("capsule.json")).unwrap()).unwrap();
        let source_wasm = source.join(&manifest.entrypoint);
        let before = std::fs::read(&source_wasm).ok();
        let bytes = guest_program(&source);
        assert_eq!(
            std::fs::read(&source_wasm).ok(),
            before,
            "cargo test rewrote the source component"
        );
        (manifest, bytes)
    }

    /// Home names the page with the launch, and Sharing waits for it: it asks for
    /// the list once and shows that page, so nothing moves under the next press.
    #[cfg(unix)]
    #[tokio::test]
    async fn sharing_starts_on_the_page_that_was_opened_with_one_look() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/services");
        let built = tempfile::tempdir().unwrap();
        build_guest_component(&source, built.path());
        let manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(source.join("capsule.json")).unwrap()).unwrap();
        let bytes = std::fs::read(built.path().join(&manifest.entrypoint)).unwrap();
        for (view, title) in [
            ("mine", "What you share"),
            ("people", "What your contacts share"),
        ] {
            let component = ComponentProvider::new();
            let looks = Arc::new(AtomicUsize::new(0));
            let looked = looks.clone();
            component.set_bus_hostcall_async(Arc::new(move |line, _, _| {
                let look = line.contains(r#""operation":"list""#);
                looked.fetch_add(usize::from(look), Ordering::SeqCst);
                let response = match look {
                    true => serde_json::json!({"type": "resource_result", "audit": "a", "result": {
                        "status": "ok", "data": {"mine": [], "people": [], "page": 0, "pages": 1,
                        "set_up_here": []}}}),
                    false => serde_json::json!({"type": "capability_token", "token": "its-own"}),
                };
                let answer = serde_json::json!({"id": 1, "response": response}).to_string();
                Box::pin(async { Ok(answer) })
            }));
            let person = "person:local:sharing";
            let load = component.load_admitted(bytes.clone(), manifest.clone());
            let handle = load.await.unwrap();
            component
                .set_bridge_principal(&handle.id, Some(person.into()))
                .await;
            let page = serde_json::to_vec(&LaunchSelector::View(view.into())).unwrap();
            component
                .deliver_launch_selector(&handle.id, person, page)
                .await
                .unwrap();
            component.start(&handle).await.unwrap();
            let shown = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    let frame = component.read_v2_frame(Some(person), handle.id.as_str());
                    let shown = format!("{:?}", frame.await);
                    if shown.contains("Look again") && !shown.contains("One moment") {
                        break shown;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let heading = shown.split("Paragraph").next().unwrap();
            assert!(heading.contains(title), "{view}: {shown}");
            assert_eq!(looks.load(Ordering::SeqCst), 1, "{view}");
            component.stop(&handle).await.unwrap();
        }
    }

    /// A Runtime of this Home, and Archive's folder as the release ships it.
    #[cfg(unix)]
    pub(crate) async fn archive_runtime(
        dir: &Path,
        registry: Arc<ProviderRegistry>,
        component: Arc<ComponentProvider>,
    ) -> (Runtime, PathBuf) {
        let storage = LocalFSProvider::new(dir.join("storage")).await.unwrap();
        let runtime =
            Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), Some(component));
        runtime
            .configure_capsule_admission(dir, &[], true)
            .await
            .unwrap();
        let audit = Arc::new(AuditLog::new());
        let manager = CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        );
        let pending = elastos_runtime::capability::pending::PendingRequestStore::new(audit);
        runtime
            .set_provider_registry(
                registry,
                Arc::new(manager),
                Arc::new(pending),
                dir.to_owned(),
            )
            .await;
        let (manifest, bytes) = shipped_guest("archive-manager");
        let folder = dir.join("capsules/archive-manager");
        std::fs::write(folder.join(&manifest.entrypoint), bytes).unwrap();
        (runtime, folder)
    }

    /// Exercise the shipped guest against the real bridge and protected object
    /// storage, with the same per-document launch binding as Home.
    #[cfg(unix)]
    #[tokio::test]
    async fn documents_launch_reads_selected_text_and_refuses_other_file() {
        let temp = tempfile::tempdir().unwrap();
        let principal = "person:local:documents-reader";
        crate::auth::store_test_human_principal(temp.path(), principal);
        let root = crate::auth::store_test_principal_root_protection(temp.path(), principal)
            .localhost_root;
        let uri = format!("{root}/Documents/selected.md");
        let other = format!("{root}/Documents/other.md");
        let pattern = format!("{root}/Documents/selected*.md");
        for (name, body) in [
            (&uri, "# Real launched document\n\nThe selected body."),
            (&other, "Private sibling"),
            (&pattern, "A literal wildcard filename"),
        ] {
            let path = elastos_common::localhost::rooted_localhost_fs_path(
                temp.path(),
                name.strip_prefix("localhost://").unwrap(),
            )
            .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::auth::write_principal_root_object(
                temp.path(),
                principal,
                &root,
                name,
                &path,
                body.as_bytes(),
            )
            .unwrap();
        }
        assert!(crate::documents::authorize_launch_uri(temp.path(), principal, &uri).is_ok());
        assert!(crate::documents::authorize_launch_uri(temp.path(), principal, &pattern).is_err());
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let audit = Arc::new(AuditLog::new());
        let capabilities = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit));
        let registry = Arc::new(ProviderRegistry::new());
        runtime
            .set_provider_registry(
                registry.clone(),
                capabilities.clone(),
                pending.clone(),
                temp.path().into(),
            )
            .await;
        let (manifest, bytes) = shipped_guest("documents");
        assert!(manifest.resource_authority_bounds().is_empty());
        let probe = component
            .load_admitted(bytes.clone(), manifest.clone())
            .await
            .unwrap();
        component
            .set_launch_document(&probe.id, uri.clone())
            .await
            .unwrap();
        let probe_ctx = crate::resource_bridge::BridgeContext {
            provider_registry: registry.clone(),
            capability_manager: capabilities.clone(),
            pending_store: pending.clone(),
            capsule_id: probe.id.0.clone(),
            session_id: probe.id.0.clone(),
            principal_id: Some(principal.into()),
            principal_did: None,
            manifest_capabilities: vec![elastos_common::AuthorityBound {
                resource: uri.clone(),
                actions: Some(vec![elastos_common::AskAction::Read]),
            }],
            data_dir: Some(temp.path().into()),
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: Some(component.host_state()),
            plan_book: None,
        };
        // Nobody can sign the permission now, so the document is not used up.
        let signer = crate::saved_permission::SignerThatLeaves::here([7; 32]);
        signer.leaves(true);
        let away = signer.manager();
        let mut without_signer = probe_ctx.clone();
        without_signer.capability_manager = Arc::new(away);
        let refused = crate::resource_bridge::handle_component_resource_request_with_launch(
            &serde_json::json!({
                "id": 0,
                "request": {
                    "type": "request_capability",
                    "resource": &uri,
                    "action": "read",
                    "reason": "show this document"
                }
            })
            .to_string(),
            without_signer,
            Some(&component),
        )
        .await
        .unwrap();
        assert_eq!(refused["response"]["code"], "not_signed", "{refused}");
        assert!(component.launch_document(&probe.id).await.is_some());
        let first_grant = crate::resource_bridge::handle_component_resource_request_with_launch(
            &serde_json::json!({
                "id": 1,
                "request": {
                    "type": "request_capability",
                    "resource": &uri,
                    "action": "read",
                    "reason": "show this document"
                }
            })
            .to_string(),
            probe_ctx.clone(),
            Some(&component),
        )
        .await
        .unwrap();
        assert_eq!(
            first_grant["response"]["type"], "capability_token",
            "{first_grant}"
        );
        assert_eq!(first_grant["response"]["max_uses"], 1, "{first_grant}");
        assert!(component.launch_document(&probe.id).await.is_none());
        let second_grant = crate::resource_bridge::handle_component_resource_request_with_launch(
            &serde_json::json!({
                "id": 2,
                "request": {
                    "type": "request_capability",
                    "resource": &uri,
                    "action": "read",
                    "reason": "read it again"
                }
            })
            .to_string(),
            probe_ctx,
            Some(&component),
        )
        .await
        .unwrap();
        assert_eq!(
            second_grant["response"]["code"], "document_read_spent",
            "{second_grant}"
        );
        component.stop(&probe).await.unwrap();
        let mut handle = component
            .load_admitted(bytes.clone(), manifest.clone())
            .await
            .unwrap();
        component
            .set_launch_document(&handle.id, uri.clone())
            .await
            .unwrap();
        runtime
            .start_loaded(
                component.clone(),
                &mut handle,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            )
            .await
            .unwrap();
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component
                    .read_v2_frame(Some(principal), handle.id.as_str())
                    .await
                {
                    break frame;
                }
                if let Some(entry) = runtime.get_capsule(handle.id.as_str()).await {
                    assert!(
                        entry.ended_at.is_none(),
                        "guest ended before present: {entry:?}"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let shown = format!("{frame:?}");
        assert!(shown.contains("Real launched document"), "{shown}");
        assert!(shown.contains("The selected body."), "{shown}");
        assert!(!shown.contains("Private sibling"));
        for (resource, action) in [(&other, "read"), (&uri, "write")] {
            let ctx = crate::resource_bridge::BridgeContext {
                provider_registry: registry.clone(),
                capability_manager: capabilities.clone(),
                pending_store: pending.clone(),
                capsule_id: handle.id.0.clone(),
                session_id: handle.id.0.clone(),
                principal_id: Some(principal.into()),
                principal_did: None,
                manifest_capabilities: runtime
                    .bridge_bounds_for_capsule(handle.id.as_str())
                    .unwrap(),
                data_dir: Some(temp.path().into()),
                launch: None,
                model_token_ceiling: None,
                model_budget: None,
                stop: None,
                host_state: Some(component.host_state()),
                plan_book: None,
            };
            let answer = crate::resource_bridge::handle_component_resource_request_with_launch(
                &serde_json::json!({"id": 1, "request": {"type": "request_capability", "resource": resource, "action": action}}).to_string(), ctx, Some(&component),
            ).await.unwrap();
            assert_eq!(
                answer["response"]["code"], "manifest_capability_denied",
                "{answer}"
            );
        }
        let again = crate::resource_bridge::BridgeContext {
            provider_registry: registry.clone(),
            capability_manager: capabilities.clone(),
            pending_store: pending.clone(),
            capsule_id: handle.id.0.clone(),
            session_id: handle.id.0.clone(),
            principal_id: Some(principal.into()),
            principal_did: None,
            manifest_capabilities: runtime
                .bridge_bounds_for_capsule(handle.id.as_str())
                .unwrap(),
            data_dir: Some(temp.path().into()),
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: Some(component.host_state()),
            plan_book: None,
        };
        let spent = crate::resource_bridge::handle_component_resource_request_with_launch(
            &serde_json::json!({
                "id": 3,
                "request": {
                    "type": "request_capability",
                    "resource": &uri,
                    "action": "read"
                }
            })
            .to_string(),
            again,
            Some(&component),
        )
        .await
        .unwrap();
        assert_eq!(spent["response"]["code"], "document_read_spent", "{spent}");
        let write_doc = |name: &str, body: &str| {
            let object = format!("{root}/Documents/{name}");
            let path = elastos_common::localhost::rooted_localhost_fs_path(
                temp.path(),
                object.strip_prefix("localhost://").unwrap(),
            )
            .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::auth::write_principal_root_object(
                temp.path(),
                principal,
                &root,
                &object,
                &path,
                body.as_bytes(),
            )
            .unwrap();
            object
        };
        // Span bytes sit on the old 16,345 present limit. Paragraphs stay
        // under the 1,000-byte span cap, and the file stays inside the
        // 16,384-byte read, so the host delivers it and the guest must
        // truncate it into a frame.
        let marker = "LARGE DOCUMENT MARKER";
        let mut fitted = String::new();
        let mut span = 0usize;
        let target = 16_345usize;
        while span < target {
            let take = (target - span).min(962);
            if !fitted.is_empty() {
                fitted.push_str("\n\n");
            }
            if span == 0 {
                fitted.push_str(marker);
                fitted.push_str(&"b".repeat(take - marker.len()));
            } else {
                fitted.push_str(&"b".repeat(take));
            }
            span += take;
        }
        assert!(fitted.len() <= 16_384, "{}", fitted.len());
        let large_uri = write_doc("large.txt", &fitted);
        let mut second = component
            .load_admitted(bytes.clone(), manifest.clone())
            .await
            .unwrap();
        component
            .set_launch_document(&second.id, large_uri)
            .await
            .unwrap();
        runtime
            .start_loaded(
                component.clone(),
                &mut second,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            )
            .await
            .unwrap();
        let large = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component
                    .read_v2_frame(Some(principal), second.id.as_str())
                    .await
                {
                    break frame;
                }
                if let Some(entry) = runtime.get_capsule(second.id.as_str()).await {
                    assert!(
                        entry.ended_at.is_none(),
                        "guest ended before present: {entry:?}"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let large_shown = format!("{large:?}");
        assert!(
            large_shown.contains("LARGE DOCUMENT MARKER"),
            "{large_shown}"
        );
        assert!(
            large_shown.contains("more content is not shown"),
            "{large_shown}"
        );
        // Next shows what the first page left out, to the last byte.
        component
            .press_v2_frame(
                Some(principal),
                second.id.as_str(),
                large.revision,
                "document.2",
            )
            .await
            .unwrap();
        let first_page = large.revision;
        let large = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component
                    .read_v2_frame(Some(principal), second.id.as_str())
                    .await
                    .filter(|frame| frame.revision > first_page)
                {
                    break frame;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let last_shown = format!("{large:?}");
        assert!(
            !last_shown.contains("more content is not shown"),
            "{last_shown}"
        );
        let body = |shown: &str| -> usize {
            let runs = shown.split(|ch| ch != 'b').map(str::len);
            runs.filter(|run| *run > 8).sum()
        };
        assert_eq!(
            body(&large_shown) + body(&last_shown),
            target - marker.len(),
            "{last_shown}"
        );
        let running: Vec<_> = runtime
            .list_capsules()
            .await
            .into_iter()
            .filter(|capsule| {
                capsule.name == "documents"
                    && capsule.principal.as_deref() == Some(principal)
                    && capsule.ended_at.is_none()
                    && matches!(capsule.status.as_str(), "starting" | "running")
            })
            .collect();
        assert_eq!(running.len(), 1, "{running:?}");
        assert_eq!(running[0].id, second.id.0);
        assert!(runtime
            .get_capsule(handle.id.as_str())
            .await
            .unwrap()
            .ended_at
            .is_some());
        component
            .press_v2_frame(
                Some(principal),
                second.id.as_str(),
                large.revision,
                "view.outline",
            )
            .await
            .unwrap();
        let outline = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component
                    .read_v2_frame(Some(principal), second.id.as_str())
                    .await
                {
                    let shown = format!("{frame:?}");
                    if shown.contains("Document outline") {
                        break shown;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(outline.contains("Document outline"), "{outline}");
        let mut over_body = String::new();
        while over_body.len() < 20 * 1024 {
            let room = (20 * 1024 - over_body.len()).min(900);
            over_body.push_str(&"c".repeat(room));
            if over_body.len() < 20 * 1024 {
                over_body.push_str("\n\n");
            }
        }
        assert!(over_body.len() > 16_384, "{}", over_body.len());
        let over_uri = write_doc("over.txt", &over_body);
        let mut third = component.load_admitted(bytes, manifest).await.unwrap();
        component
            .set_launch_document(&third.id, over_uri)
            .await
            .unwrap();
        runtime
            .start_loaded(
                component.clone(),
                &mut third,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            )
            .await
            .unwrap();
        let refused = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component
                    .read_v2_frame(Some(principal), third.id.as_str())
                    .await
                {
                    let shown = format!("{frame:?}");
                    if shown.contains("is too large to show") {
                        break shown;
                    }
                }
                if let Some(entry) = runtime.get_capsule(third.id.as_str()).await {
                    assert!(
                        entry.ended_at.is_none(),
                        "guest ended on an over-cap read: {entry:?}"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            refused.contains("over.txt is too large to show"),
            "{refused}"
        );
        let still: Vec<_> = runtime
            .list_capsules()
            .await
            .into_iter()
            .filter(|capsule| {
                capsule.name == "documents"
                    && capsule.principal.as_deref() == Some(principal)
                    && capsule.ended_at.is_none()
                    && matches!(capsule.status.as_str(), "starting" | "running")
            })
            .collect();
        assert_eq!(still.len(), 1, "{still:?}");
        assert_eq!(still[0].id, third.id.0);
        assert!(runtime
            .get_capsule(second.id.as_str())
            .await
            .unwrap()
            .ended_at
            .is_some());
        let refused_frame = component
            .read_v2_frame(Some(principal), third.id.as_str())
            .await
            .unwrap();
        component
            .press_v2_frame(
                Some(principal),
                third.id.as_str(),
                refused_frame.revision,
                "view.outline",
            )
            .await
            .unwrap();
        runtime.stop_capsule_by_id(third.id.as_str()).await.unwrap();
        runtime
            .stop_capsule_by_id(second.id.as_str())
            .await
            .unwrap();
        runtime
            .stop_capsule_by_id(handle.id.as_str())
            .await
            .unwrap();
    }

    /// Its icon opens Documents without a file. The app says how to open one,
    /// asks for nothing, and may read nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn documents_without_a_file_says_how_to_open_one() {
        let principal = "person:local:reader";
        let (runtime, _temp) = component_runtime().await;
        let component = runtime.component_guests().unwrap();
        let (manifest, bytes) = shipped_guest("documents");
        let mut handle = component.load_admitted(bytes, manifest).await.unwrap();
        component
            .deliver_launch_selector(&handle.id, principal, Vec::new())
            .await
            .unwrap();
        runtime
            .start_loaded(
                component.clone(),
                &mut handle,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            )
            .await
            .unwrap();
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component
                    .read_v2_frame(Some(principal), handle.id.as_str())
                    .await
                {
                    break frame;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let shown = format!("{frame:?}");
        assert!(shown.contains("No document is open"), "{shown}");
        assert!(shown.contains("open it in Library"), "{shown}");
        let entry = runtime.get_capsule(handle.id.as_str()).await.unwrap();
        assert!(entry.ended_at.is_none(), "{entry:?}");
        let bounds = runtime.bridge_bounds_for_capsule(handle.id.as_str());
        assert!(bounds.unwrap().is_empty());
        runtime
            .stop_capsule_by_id(handle.id.as_str())
            .await
            .unwrap();
    }

    pub(crate) async fn people_runtime() -> (Runtime, tempfile::TempDir) {
        people_runtime_with_policy(Some(elastos_common::CapsuleWindowPolicy::Single)).await
    }

    /// [`people_runtime`] connected to its Home folder, as every shipped start
    /// connects it.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    pub(crate) async fn connected_people_runtime(
    ) -> (Runtime, tempfile::TempDir, Arc<ProviderRegistry>) {
        use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
        let (runtime, dir) = people_runtime().await;
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let manager = CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        );
        let pending = elastos_runtime::capability::pending::PendingRequestStore::new(audit);
        let providers = Arc::new(ProviderRegistry::new());
        runtime
            .set_provider_registry(
                providers.clone(),
                Arc::new(manager),
                Arc::new(pending),
                dir.path().to_path_buf(),
            )
            .await;
        (runtime, dir, providers)
    }

    async fn people_runtime_with_policy(
        policy: Option<elastos_common::CapsuleWindowPolicy>,
    ) -> (Runtime, tempfile::TempDir) {
        let (runtime, dir) = component_runtime().await;
        runtime
            .configure_capsule_admission(dir.path(), &[], true)
            .await
            .unwrap();
        let folder = dir.path().join("people");
        std::fs::create_dir(&folder).unwrap();
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("people")).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        manifest.window_policy = policy;
        let bytes = serde_json::to_vec(&manifest).unwrap();
        std::fs::write(folder.join("capsule.json"), bytes).unwrap();
        std::fs::write(folder.join(&manifest.entrypoint), v2_home_bytes("stay")).unwrap();
        (runtime, dir)
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn an_agent_start_is_refused_while_home_is_locked() {
        let (runtime, dir) = people_runtime().await;
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        crate::HomeKeyVault::unlock_for_test(dir.path()).unwrap();
        let locked = async || {
            matches!(
                runtime.open_start("agent:local:one", dir.path()).await,
                Err(ElastosError::InvalidManifest(reason)) if reason == "home_locked"
            )
        };
        assert!(!locked().await);
        crate::HomeKeyVault::lock(dir.path());
        assert!(locked().await);
    }

    /// A sign-out ends an app when its person is signed in nowhere, also when
    /// somebody else still is. A sign-in that is taken back ends what it
    /// opened, and not what another window opened as well.
    #[cfg(all(unix, feature = "passphrase-unlock", not(elastos_unsupported_os_check)))]
    #[tokio::test]
    async fn an_app_ends_with_its_person_or_with_a_removed_sign_in() {
        use crate::enclave::bridge::tests::{sign_in, signed_in};
        let runs = |fate: &'static str| async move {
            let (runtime, dir, _providers) = connected_people_runtime().await;
            let home = dir.path();
            for visit in ["laptop", "phone"] {
                sign_in(home, visit).unwrap();
            }
            // Another person stays signed in.
            let mut other = crate::auth::load_auth_state(home).unwrap().sessions[0]
                .grant
                .clone();
            let person = crate::auth::store_test_human_principal(home, "person:local:other");
            other.principal_id = person.principal_id;
            other.proof_binding_id = person.proof_binding_id;
            (other.session_id, other.grant_id) = ("auth:other".into(), "grant:other".into());
            crate::auth::store_session_grant(home, other).unwrap();
            let folder = home.join("people");
            let open = async |who: BridgePrincipal| {
                let start = runtime.start_local_with_signer(
                    &folder,
                    vec![],
                    Some(who),
                    Some("people"),
                    None,
                );
                let id = Box::pin(start).await.unwrap().0.id.0;
                wait_v2_status(&runtime, &id, true).await;
                id
            };
            if fate == "ran out" {
                let state = crate::auth::load_auth_state(home).unwrap();
                let mut laptops = state.sessions.into_iter().map(|stored| stored.grant);
                let mut grant = laptops.find(|g| g.session_id == "auth:laptop").unwrap();
                grant.expires_at = crate::auth::now_ts();
                crate::auth::store_session_grant(home, grant).unwrap();
            }
            let app = open(signed_in("laptop")).await;
            if fate == "joined" {
                assert_eq!(open(signed_in("phone")).await, app, "one window, one app");
            }
            let end = |session: &str, signed_out: bool| {
                crate::auth::revoke_session_grant(home, session, crate::auth::now_ts()).unwrap();
                if signed_out {
                    let row = elastos_runtime::auth::RuntimeAuditEventV1 {
                        schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.into(),
                        event_id: format!("audit:{session}"),
                        event_type: "auth.session.signed_out".into(),
                        principal_id: None,
                        proof_binding_id: None,
                        session_id: Some(session.into()),
                        challenge_id: None,
                        capsule_id: None,
                        result: "ok".into(),
                        reason: "test".into(),
                        occurred_at: crate::auth::now_ts(),
                        signer_did: None,
                        signature: None,
                    };
                    crate::auth::append_audit_event(home, row).unwrap();
                }
            };
            let cause = async || {
                let ended = wait_v2_status(&runtime, &app, false).await;
                ended.cause.unwrap()
            };
            if fate != "ran out" {
                end("auth:laptop", fate == "signed out");
            }
            if fate == "removed" {
                assert_eq!(
                    cause().await,
                    "stopped: the sign-in that opened it was removed"
                );
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            let running = runtime.get_capsule(&app).await.unwrap();
            assert_eq!(running.status, CAPSULE_RUNNING, "{fate}");
            end("auth:phone", true);
            let gone = "stopped: the person who opened it is no longer signed in";
            assert_eq!(cause().await, gone, "{fate}");
        };
        runs("removed").await;
        runs("joined").await;
        runs("signed out").await;
        runs("ran out").await;
    }

    /// An app that no sign-in opened does not end with one.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn an_app_without_a_sign_in_stays() {
        let (runtime, dir, _providers) = connected_people_runtime().await;
        let folder = dir.path().join("people");
        let who = BridgePrincipal::for_test("person:local:visitor");
        let start =
            runtime.start_local_with_signer(&folder, vec![], Some(who), Some("people"), None);
        let id = Box::pin(start).await.unwrap().0.id.0;
        wait_v2_status(&runtime, &id, true).await;
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let running = runtime.get_capsule(&id).await.unwrap();
        assert_eq!(running.status, CAPSULE_RUNNING);
        runtime.stop_capsule_by_id(&id).await.unwrap();
    }

    /// Says that a run is there, and that it has ended once it may.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[derive(Debug, Default)]
    struct OneRun(StdMutex<&'static str>);

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[async_trait::async_trait]
    impl elastos_runtime::provider::Provider for OneRun {
        async fn handle(
            &self,
            _: elastos_runtime::provider::ResourceRequest,
        ) -> std::result::Result<
            elastos_runtime::provider::ResourceResponse,
            elastos_runtime::provider::ProviderError,
        > {
            unreachable!("a model run is asked for as a raw request")
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["model"]
        }
        fn name(&self) -> &'static str {
            "one-run"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> std::result::Result<serde_json::Value, elastos_runtime::provider::ProviderError>
        {
            let ends = *self.0.lock().unwrap();
            Ok(match ends {
                "run_not_found" => serde_json::json!({"status": "error", "code": ends}),
                "cancelled" if request["op"] == "runs_cancel" => {
                    serde_json::json!({"status": "ok", "data": {"status": ends, "run_id": "run:1"}})
                }
                _ => serde_json::json!({
                    "status": "ok", "data": {"status": "running", "run_id": "run:1"},
                }),
            })
        }
    }

    /// A stop says that a run of the app may go on, and a lock does not hold
    /// before that run has ended.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_stop_and_a_lock_answer_for_the_model_runs() {
        for ends in ["cancelled", "run_not_found"] {
            let (runtime, dir, _providers) = connected_people_runtime().await;
            let folder = dir.path().join("people");
            let who = BridgePrincipal::for_test("person:local:visitor");
            let start =
                runtime.start_local_with_signer(&folder, vec![], Some(who), Some("people"), None);
            let id = Box::pin(start).await.unwrap().0.id.0;
            wait_v2_status(&runtime, &id, true).await;
            let model = Arc::new(OneRun::default());
            let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
            registry
                .register_sub_provider("model", model.clone())
                .await
                .unwrap();
            let stop = runtime.activation_stops.read().unwrap().get(&id).cloned();
            let binding = |name: &str| (name.to_string(), serde_json::json!("x"));
            let names = ["principal_id", "session_id", "capsule_id", "grant_id"];
            let mut bound: serde_json::Map<_, _> = names.map(binding).into_iter().collect();
            bound.extend([binding("request_id")]);
            let request = serde_json::json!({"op": "runs_create", "runtime_binding": bound});
            let runs = stop.unwrap().flag.model_runs.clone();
            let again_from = (registry.clone(), request.clone());
            runs.create(registry, request).await.unwrap();

            let row = runtime.stop_capsule_by_id(&id).await.unwrap().unwrap();
            assert!(row.has_a_run_left(), "{:?}", row.cause);
            assert!(!runtime.lock_active_home_state().await);
            // A second stop does not say "stopped" either.
            let again = async || {
                let agent = "person:local:visitor";
                let answer =
                    crate::api::routes::stop_collected_agent_rows(&runtime, agent, None).await;
                answer.status()
            };
            assert_eq!(again().await, axum::http::StatusCode::ACCEPTED);
            *model.0.lock().unwrap() = ends;
            assert_eq!(again().await, axum::http::StatusCode::NOT_FOUND);
            assert!(runtime.lock_active_home_state().await);
            // The lock looks after a run without an app's stop as well.
            *model.0.lock().unwrap() = "";
            let runs = crate::model_runs::of_pages(dir.path());
            let (registry, request) = again_from;
            runs.create(registry.clone(), request).await.unwrap();
            assert!(!runtime.lock_active_home_state().await);
            *model.0.lock().unwrap() = ends;
            assert!(runtime.lock_active_home_state().await);
        }
    }

    /// Delete of a capsule, and Stop of a later session, stay 202 while an
    /// earlier session of the same principal still has a model run going.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn stop_stays_open_while_a_model_run_may_still_go_on() {
        let (runtime, dir, _providers) = connected_people_runtime().await;
        let runtime = Arc::new(runtime);
        let folder = dir.path().join("people");
        let who = BridgePrincipal::for_test("person:local:visitor");
        let start =
            runtime.start_local_with_signer(&folder, vec![], Some(who), Some("people"), None);
        let id = Box::pin(start).await.unwrap().0.id.0;
        wait_v2_status(&runtime, &id, true).await;
        let model = Arc::new(OneRun::default());
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        registry
            .register_sub_provider("model", model.clone())
            .await
            .unwrap();
        let stop = runtime.activation_stops.read().unwrap().get(&id).cloned();
        let binding = |name: &str| (name.to_string(), serde_json::json!("x"));
        let names = ["principal_id", "session_id", "capsule_id", "grant_id"];
        let mut bound: serde_json::Map<_, _> = names.map(binding).into_iter().collect();
        bound.extend([binding("request_id")]);
        let request = serde_json::json!({"op": "runs_create", "runtime_binding": bound});
        stop.unwrap()
            .flag
            .model_runs
            .create(registry, request)
            .await
            .unwrap();

        let row = runtime.stop_capsule_by_id(&id).await.unwrap().unwrap();
        assert!(row.has_a_run_left(), "{:?}", row.cause);

        let deleted = crate::api::routes::stop_capsule(
            axum::Extension(runtime.clone()),
            axum::extract::Path(id.clone()),
            axum::body::Bytes::new(),
        )
        .await;
        assert_eq!(
            deleted.status(),
            axum::http::StatusCode::ACCEPTED,
            "Delete said stopped while a model run may still go on"
        );

        let later = "session-later";
        let agent = "person:local:visitor";
        runtime
            .register_capsule(RunningCapsuleInfo {
                bundle_cid: None,
                id: later.to_string(),
                name: "people".to_string(),
                status: CAPSULE_RUNNING.to_string(),
                capsule_type: elastos_common::CapsuleType::Wasm,
                handle: None,
                session_id: later.to_string(),
                principal: Some(agent.to_string()),
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
        runtime
            .insert_agent_session_for_test(AgentSessionRecord {
                agent_id: agent.to_string(),
                owner: agent.to_string(),
                host_cid: "people".to_string(),
                launch_id: later.to_string(),
                session_id: later.to_string(),
            })
            .await;
        let stopped = crate::api::routes::stop_collected_agent_rows(&runtime, agent, None).await;
        assert_eq!(
            stopped.status(),
            axum::http::StatusCode::ACCEPTED,
            "Stop of a later session said stopped while an earlier run may still go on"
        );
        *model.0.lock().unwrap() = "cancelled";
    }

    #[tokio::test]
    async fn launch_selector_requires_a_person_and_matching_v2_app() {
        let (runtime, dir) = people_runtime().await;
        let folder = dir.path().join("people");
        let path = folder.join("capsule.json");
        let person = || Some(BridgePrincipal::for_test("guest"));
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[1; 32]);
        let did = || LaunchSelector::Did(crate::crypto::encode_signing_key_did(&key));
        let refuse = async |principal, selector| {
            let input = Some(LaunchInput::Selector(selector));
            let result = runtime
                .start_local_with_signer(&folder, vec![], principal, Some("people"), input)
                .await;
            assert!(
                matches!(result, Err(LaunchError::Other(ElastosError::InvalidManifest(reason))) if reason == "invalid launch selector")
            );
        };
        refuse(None, did()).await;
        refuse(person(), LaunchSelector::NotificationId("42".into())).await;
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest["agent"] = serde_json::json!({"kind": "agent"});
        std::fs::write(&path, manifest.to_string()).unwrap();
        refuse(person(), did()).await;
        std::fs::write(path, component_manifest_json("people")).unwrap();
        refuse(person(), did()).await;
    }

    #[tokio::test]
    async fn a_reopen_starts_fresh_when_the_resident_cannot_take_a_selector() {
        let (runtime, dir) = people_runtime().await;
        let folder = dir.path().join("people");
        let person = BridgePrincipal::for_test("guest");
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[1; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let selector = || LaunchSelector::Did(did.clone());
        let (first, _) = runtime
            .start_local_with_signer(
                &folder,
                vec![],
                Some(person.clone()),
                Some("people"),
                Some(LaunchInput::Selector(selector())),
            )
            .await
            .expect("first open");
        let running = wait_v2_status(&runtime, first.id.as_str(), true).await;
        assert_eq!(running.status, CAPSULE_RUNNING);
        assert!(running.ended_at.is_none());
        let component = runtime.component_guests().expect("component provider");
        component.testing_close_selector_grants(&first.id).await;
        let still = runtime
            .get_capsule(first.id.as_str())
            .await
            .expect("the resident stays listed");
        assert_eq!(still.status, CAPSULE_RUNNING);
        assert!(
            still.ended_at.is_none(),
            "the refusal must happen while the resident is live"
        );
        let second = runtime
            .start_local_with_signer(
                &folder,
                vec![],
                Some(person),
                Some("people"),
                Some(LaunchInput::Selector(selector())),
            )
            .await;
        assert!(
            second.is_ok(),
            "a resident that cannot take a selector must open a new activation: {second:?}"
        );
        let (handle, _) = second.unwrap();
        assert_ne!(handle.id, first.id);
        let replaced = runtime
            .get_capsule(first.id.as_str())
            .await
            .expect("the replaced resident stays listed");
        assert!(
            replaced.ended_at.is_some(),
            "reopen must stop the resident that could not take the selector: {replaced:?}"
        );
        runtime
            .stop_capsule_by_id(handle.id.as_str())
            .await
            .unwrap();
        runtime
            .stop_capsule_by_id(first.id.as_str())
            .await
            .expect("the replaced resident is already ended");
    }

    #[tokio::test]
    async fn a_full_selector_queue_does_not_replace_a_stalled_resident() {
        let (runtime, dir) = people_runtime().await;
        let runtime = Arc::new(runtime);
        let folder = dir.path().join("people");
        let person = BridgePrincipal::for_test("guest");
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[3; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let selector = || LaunchSelector::Did(did.clone());
        let pause = runtime.arm_live_run_await("principal");
        let opening = {
            let runtime = Arc::clone(&runtime);
            let folder = folder.clone();
            let person = person.clone();
            tokio::spawn(async move {
                runtime
                    .start_local_with_signer(&folder, vec![], Some(person), Some("people"), None)
                    .await
            })
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), pause.entered.notified())
            .await
            .expect("the first open did not reach the principal pause");
        let component = runtime.component_guests().expect("component provider");
        let hold = component
            .testing_hold_loading_publish()
            .await
            .expect("the loading resident was not held");
        pause.release.notify_one();
        let (first, _) = tokio::time::timeout(std::time::Duration::from_secs(30), opening)
            .await
            .expect("the first open did not return")
            .expect("open task")
            .expect("first open");
        tokio::time::timeout(std::time::Duration::from_secs(30), hold.0.notified())
            .await
            .expect("the resident did not stall before it could read a selector");
        let stalled = runtime
            .get_capsule(first.id.as_str())
            .await
            .expect("the stalled resident is listed");
        assert!(stalled.ended_at.is_none(), "{stalled:?}");
        assert_eq!(stalled.status, CAPSULE_STARTING);
        for nth in 1..=8 {
            let (handle, signer) = runtime
                .start_local_with_signer(
                    &folder,
                    vec![],
                    Some(person.clone()),
                    Some("people"),
                    Some(LaunchInput::Selector(selector())),
                )
                .await
                .unwrap_or_else(|err| panic!("selector {nth} was refused: {err}"));
            assert_eq!(handle.id, first.id, "selector {nth} replaced the resident");
            assert!(
                matches!(signer, Signer::Reused(_)),
                "selector {nth} started a new activation: {signer:?}"
            );
        }
        let ninth = runtime
            .start_local_with_signer(
                &folder,
                vec![],
                Some(person),
                Some("people"),
                Some(LaunchInput::Selector(selector())),
            )
            .await;
        assert!(
            matches!(ninth, Err(LaunchError::Other(ElastosError::Compute(ref reason))) if reason == "launch selector queue full"),
            "a full queue replaced or hid the resident: {ninth:?}"
        );
        let still = runtime
            .get_capsule(first.id.as_str())
            .await
            .expect("the stalled resident stays listed");
        assert!(
            still.ended_at.is_none(),
            "a full queue ended the resident: {still:?}"
        );
        assert_eq!(still.status, CAPSULE_STARTING);
        let live = runtime.list_capsules().await;
        assert!(
            live.iter()
                .any(|info| info.id == first.id.0 && info.ended_at.is_none()),
            "a full queue dropped the live resident: {live:?}"
        );
        assert!(
            live.iter().all(|info| info.id == first.id.0),
            "a full queue started another activation: {live:?}"
        );
        hold.1.notify_one();
        let running = wait_v2_status(&runtime, first.id.as_str(), true).await;
        assert_eq!(running.id, first.id.0);
        runtime
            .stop_capsule_by_id(first.id.as_str())
            .await
            .expect("stop the stalled resident");
    }

    #[tokio::test]
    async fn a_selector_refusal_does_not_replace_the_resident() {
        let (runtime, dir) = people_runtime().await;
        let folder = dir.path().join("people");
        let person = BridgePrincipal::for_test("guest");
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[4; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let selector = || LaunchSelector::Did(did.clone());
        let (first, _) = runtime
            .start_local_with_signer(
                &folder,
                vec![],
                Some(person.clone()),
                Some("people"),
                Some(LaunchInput::Selector(selector())),
            )
            .await
            .expect("first open");
        let running = wait_v2_status(&runtime, first.id.as_str(), true).await;
        assert_eq!(running.status, CAPSULE_RUNNING);
        assert!(running.ended_at.is_none());
        let component = runtime.component_guests().expect("component provider");
        component.set_bridge_principal(&first.id, None).await;
        let again = runtime
            .start_local_with_signer(
                &folder,
                vec![],
                Some(person),
                Some("people"),
                Some(LaunchInput::Selector(selector())),
            )
            .await;
        assert!(
            matches!(again, Err(LaunchError::Other(ElastosError::Compute(ref reason))) if reason == "launch selector refused"),
            "a principal refusal did not come back as a refusal: {again:?}"
        );
        let still = runtime
            .get_capsule(first.id.as_str())
            .await
            .expect("the refused launch leaves the resident listed");
        assert!(still.ended_at.is_none(), "{still:?}");
        assert_eq!(still.status, CAPSULE_RUNNING);
        assert_eq!(still.id, first.id.0);
        runtime
            .stop_capsule_by_id(first.id.as_str())
            .await
            .expect("stop the resident");
    }

    #[tokio::test]
    async fn people_guest_without_single_policy_opens_a_new_window() {
        use elastos_common::CapsuleWindowPolicy::{Hybrid, Multiple};

        for policy in [None, Some(Multiple), Some(Hybrid)] {
            let (runtime, dir) = people_runtime_with_policy(policy).await;
            let folder = dir.path().join("people");
            let open = || {
                let launcher = Some(BridgePrincipal::for_test("guest"));
                runtime.start_local_with_signer(&folder, vec![], launcher, Some("people"), None)
            };
            let first = open().await.unwrap().0.id;
            let second = open().await.unwrap().0.id;
            assert_ne!(first, second, "{policy:?}");
            for id in [&first, &second] {
                assert_eq!(
                    wait_v2_status(&runtime, id.as_str(), true).await.status,
                    CAPSULE_RUNNING
                );
            }
            runtime.stop_capsule_by_id(second.as_str()).await.unwrap();
            runtime.stop_capsule_by_id(first.as_str()).await.unwrap();
        }
    }

    #[tokio::test]
    async fn people_guest_single_window_reuses_one_activation_per_person() {
        let (runtime, dir) = people_runtime().await;
        let folder = dir.path().join("people");
        let open = |person: &str| {
            let launcher = Some(BridgePrincipal::for_test(person));
            runtime.start_local_with_signer(&folder, vec![], launcher, Some("people"), None)
        };
        let (left, right) = tokio::join!(open("guest"), open("guest"));
        let id = left.unwrap().0.id;
        assert_eq!(id, right.unwrap().0.id);
        assert_eq!(
            wait_v2_status(&runtime, id.as_str(), true).await.status,
            CAPSULE_RUNNING
        );
        let other = open("other").await.unwrap().0.id;
        assert_ne!(id, other);
        assert_eq!(id, open("guest").await.unwrap().0.id);
        let runtime = Arc::new(runtime);
        assert_people_inputs(&runtime, id.as_str()).await;
        runtime.stop_capsule_by_id(other.as_str()).await.unwrap();
    }

    async fn assert_people_inputs(runtime: &Arc<Runtime>, id: &str) {
        use axum::{body::Body, http::Request};
        use elastos_compute::providers::bus2_ui::{Block, Choice};
        use elastos_runtime::session::{SessionRegistry, SessionType};
        use tower::ServiceExt;

        let nodes = vec![
            Block::Composer {
                action: "submit".into(),
                spans: vec![],
                grant: None,
                disabled: false,
            },
            Block::Button {
                action: "press".into(),
                spans: vec![],
                grant: None,
                disabled: false,
            },
            Block::Choice {
                action: "change".into(),
                spans: vec![],
                grant: None,
                disabled: false,
                state: Choice::Toggle(false),
            },
        ];
        let provider = runtime.component_guests().unwrap();
        provider.testing_store_v2_frame(id, Some("guest"), nodes);
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let shells = crate::api::handlers::attach::AttachShells::default();
        shells.note_frame(&shell.token, "guest");
        let app = crate::api::server::resident_frame_routes(runtime.clone(), sessions, shells);
        for (kind, body) in crate::api::routes::tests::PEOPLE_INPUTS {
            let req = Request::post(format!("/api/residents/frame/{kind}"))
                .header("authorization", format!("Bearer {}", shell.token))
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let answer = app.clone().oneshot(req).await.unwrap();
            assert_eq!(answer.status(), 200, "{kind}");
        }
        runtime.stop_capsule_by_id(id).await.unwrap();
        let missing = ("component-missing", "the app was not found");
        for (target, reason) in [(id, "the app is not running"), missing] {
            let press = serde_json::json!({"app": target, "revision": 1, "action": "press"});
            let req = Request::post("/api/residents/frame/press")
                .header("authorization", format!("Bearer {}", shell.token))
                .header("content-type", "application/json")
                .body(Body::from(press.to_string()))
                .unwrap();
            let reply = app.clone().oneshot(req).await.unwrap();
            assert_eq!(reply.status(), 409);
            let body = axum::body::to_bytes(reply.into_body(), 256).await.unwrap();
            assert_eq!(body, reason, "{target}");
        }
    }

    /// An app that is still there after its Home was locked shows nothing and
    /// hears nothing, on every one of its routes. What was asked just before the
    /// lock is not answered either.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn an_app_that_outlives_a_home_lock_shows_nothing() {
        use axum::{body::Body, http::Request};
        use elastos_compute::providers::bus2_ui::Block;
        use elastos_runtime::session::{SessionRegistry, SessionType};
        use tower::ServiceExt;

        let (runtime, dir) = people_runtime().await;
        let folder = dir.path().join("people");
        let launcher = Some(BridgePrincipal::for_test("guest"));
        let opened =
            runtime.start_local_with_signer(&folder, vec![], launcher, Some("people"), None);
        let id = opened.await.unwrap().0.id;
        let provider = runtime.component_guests().unwrap();
        let show = |text: &str| {
            provider.testing_store_v2_frame(id.as_str(), Some("guest"), vec![Block::text(text)]);
        };
        show("before");
        runtime.serve_a_home_with_a_passphrase(dir.path());
        let runtime = Arc::new(runtime);
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = sessions.create_session(SessionType::Shell, None).await;
        let shells = crate::api::handlers::attach::AttachShells::default();
        shells.note_frame(&shell.token, "guest");
        let app = crate::api::server::resident_frame_routes(runtime.clone(), sessions, shells);
        let ask = |method: &str, path: &str| {
            let request = Request::builder()
                .method(method)
                .uri(format!("/api/residents/{path}"))
                .header("authorization", format!("Bearer {}", shell.token))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap();
            let answer = app.clone().oneshot(request);
            async move {
                let answer = answer.await.unwrap();
                let status = answer.status().as_u16();
                let body = axum::body::to_bytes(answer.into_body(), 1 << 20)
                    .await
                    .unwrap();
                (status, String::from_utf8_lossy(&body).into_owned())
            }
        };
        let frame = format!("frame?app={id}&principal=guest");
        let (status, body) = ask("GET", &frame).await;
        assert!(status == 200 && body.contains("before"), "{status} {body}");

        // Only the vault locks here, so the app itself goes on. It locks while
        // this press is on its way in, after the first question.
        let home = dir.path().to_path_buf();
        let body = async move {
            crate::HomeKeyVault::lock(&home);
            Ok::<_, std::convert::Infallible>("{}")
        };
        let press = Request::post("/api/residents/press")
            .header("authorization", format!("Bearer {}", shell.token))
            .header("content-type", "application/json")
            .body(Body::from_stream(futures_util::stream::once(body)))
            .unwrap();
        let answer = app.clone().oneshot(press).await.unwrap();
        assert_eq!(answer.status().as_u16(), 423);
        show("after");
        for (method, path) in [
            ("GET", frame.as_str()),
            ("POST", "press"),
            ("POST", "frame/change"),
            ("POST", "frame/submit"),
            ("POST", "frame/picker"),
            ("POST", "frame/press"),
            ("GET", "desk?app=people&page=tab-1"),
            ("POST", "desk"),
        ] {
            let (status, body) = ask(method, path).await;
            assert_eq!(
                (status, body.as_str()),
                (423, "Unlock Home first."),
                "{path}"
            );
        }
        crate::HomeKeyVault::unlock_for_test(dir.path()).unwrap();
        let (status, body) = ask("GET", &frame).await;
        assert!(status == 200 && body.contains("after"), "{status} {body}");
        runtime.stop_capsule_by_id(id.as_str()).await.unwrap();
    }

    /// The page asks for a frame as soon as an app opens, before the app has
    /// painted. That read answers when the first frame exists, not on the
    /// page's next timer. It is bounded, and signing out ends it.
    #[tokio::test]
    async fn the_first_frame_read_waits_for_the_app_to_paint() {
        use axum::{body::Body, http::Request};
        use elastos_compute::providers::bus2_ui::{Block, Span};
        use elastos_runtime::session::{SessionRegistry, SessionType};
        use tokio::time::{pause, resume, Duration, Instant};
        use tower::ServiceExt;

        let (runtime, dir) = people_runtime().await;
        let folder = dir.path().join("people");
        let runtime = Arc::new(runtime);
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shells = crate::api::handlers::attach::AttachShells::default();
        let routes = crate::api::server::resident_frame_routes(
            runtime.clone(),
            sessions.clone(),
            shells.clone(),
        );
        let open = async |person: &str| {
            let launcher = Some(BridgePrincipal::for_test(person));
            let opened = runtime
                .start_local_with_signer(&folder, vec![], launcher, Some("people"), None)
                .await;
            let shell = sessions.create_session(SessionType::Shell, None).await;
            shells.note_frame(&shell.token, person);
            (opened.unwrap().0.id, shell.token.clone())
        };
        let read = |token: &str| {
            let request = Request::get("/api/residents/frame?app=people&principal=ignored")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let routes = routes.clone();
            tokio::spawn(async move {
                let answer = routes.oneshot(request).await.unwrap();
                let status = answer.status().as_u16();
                let body = axum::body::to_bytes(answer.into_body(), 4096)
                    .await
                    .unwrap();
                if status != 200 {
                    return (status, 0, 0);
                }
                let frame: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let nodes = frame["nodes"].as_array().unwrap().len();
                (status, frame["revision"].as_u64().unwrap(), nodes)
            })
        };
        let paint = |id: &CapsuleId, person: &str| {
            runtime.component_guests().unwrap().testing_store_v2_frame(
                id.as_str(),
                Some(person),
                vec![Block::Paragraph {
                    spans: vec![Span::Plain("first".into())],
                }],
            );
        };

        // The apps start in real time. The reads and what they are measured by
        // run on Tokio time, so a busy machine adds nothing to them.
        let (id, token) = open("guest").await;
        pause();
        let early = read(&token);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!early.is_finished(), "answered before the app painted");
        paint(&id, "guest");
        let painted = Instant::now();
        assert_eq!(early.await.unwrap(), (200, 1, 1));
        // Promptness only. The time from the click is for an installed Home to
        // prove.
        assert!(painted.elapsed() < Duration::from_millis(500));

        // Signing out during the wait gets no frame, even once one exists.
        resume();
        let (id, token) = open("leaver").await;
        pause();
        let left = read(&token);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(sessions.invalidate_session(&token).await.is_some());
        paint(&id, "leaver");
        assert_eq!(left.await.unwrap().0, 401);

        // An app that never paints answers empty inside the page's own limit.
        resume();
        let (_, token) = open("silent").await;
        pause();
        let asked = Instant::now();
        assert_eq!(read(&token).await.unwrap(), (200, 0, 0));
        assert!(asked.elapsed() < Duration::from_millis(1400));
        // An app that is not open has nothing to wait for.
        let stranger = sessions.create_session(SessionType::Shell, None).await;
        shells.note_frame(&stranger.token, "stranger");
        let asked = Instant::now();
        assert_eq!(read(&stranger.token).await.unwrap(), (200, 0, 0));
        assert!(asked.elapsed() < Duration::from_millis(500));
    }

    /// The paint itself ends the page's wait for it, not the next look. The
    /// clock of this test moves only when nothing else can happen.
    #[tokio::test(start_paused = true)]
    async fn the_first_paint_ends_the_wait_for_it_at_once() {
        let component = ComponentProvider::new();
        let host = component.host_state();
        let waiting = tokio::spawn({
            let host = host.clone();
            async move { host.painted_v2_frame("app").await }
        });
        tokio::task::yield_now().await;
        let asked = tokio::time::Instant::now();
        component.testing_store_v2_frame("another", None, Vec::new());
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "another app's paint");
        component.testing_store_v2_frame("app", None, Vec::new());
        let told = tokio::time::timeout(std::time::Duration::from_secs(5), waiting).await;
        told.expect("nobody said that the app has painted").unwrap();
        // One that has painted already is not waited for.
        host.painted_v2_frame("app").await;
        assert_eq!(asked.elapsed(), std::time::Duration::ZERO);
    }

    /// Two Documents opens at once keep one resident and a frame that presses.
    #[cfg(unix)]
    #[tokio::test]
    async fn documents_concurrent_opens_keep_one_resident_and_a_frame() {
        let temp = tempfile::tempdir().unwrap();
        let principal = "person:local:documents-concurrent";
        crate::auth::store_test_human_principal(temp.path(), principal);
        let root = crate::auth::store_test_principal_root_protection(temp.path(), principal)
            .localhost_root;
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let audit = Arc::new(AuditLog::new());
        let capabilities = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(MetricsManager::new()),
        ));
        let pending =
            Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit));
        let providers = Arc::new(ProviderRegistry::new());
        runtime
            .set_provider_registry(providers.clone(), capabilities, pending, temp.path().into())
            .await;
        let (manifest, bytes) = shipped_guest("documents");
        let write_doc = |name: &str, body: &str| {
            let object = format!("{root}/Documents/{name}");
            let path = elastos_common::localhost::rooted_localhost_fs_path(
                temp.path(),
                object.strip_prefix("localhost://").unwrap(),
            )
            .unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::auth::write_principal_root_object(
                temp.path(),
                principal,
                &root,
                &object,
                &path,
                body.as_bytes(),
            )
            .unwrap();
            object
        };
        let left_uri = write_doc("left.md", "# Left concurrent\n\nLeft body.\n");
        let right_uri = write_doc("right.md", "# Right concurrent\n\nRight body.\n");
        let mut left = component
            .load_admitted(bytes.clone(), manifest.clone())
            .await
            .unwrap();
        let mut right = component.load_admitted(bytes, manifest).await.unwrap();
        component
            .set_launch_document(&left.id, left_uri)
            .await
            .unwrap();
        component
            .set_launch_document(&right.id, right_uri)
            .await
            .unwrap();
        let _yield = DocumentsRegisterYieldGuard::arm();
        let (left_end, right_end) = tokio::join!(
            runtime.start_loaded(
                component.clone(),
                &mut left,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            ),
            runtime.start_loaded(
                component.clone(),
                &mut right,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            ),
        );
        left_end.unwrap();
        right_end.unwrap();
        let live = runtime.live_documents(principal).await;
        assert_eq!(live.len(), 1, "{live:?}");
        let survivor = live[0].id.clone();
        let left_id = left.id.0.clone();
        let right_id = right.id.0.clone();
        let (present, absent) = if survivor == left_id {
            ("Left concurrent", "Right concurrent")
        } else if survivor == right_id {
            ("Right concurrent", "Left concurrent")
        } else {
            panic!("survivor {survivor} is neither open");
        };
        let other = if survivor == left_id {
            right_id.as_str()
        } else {
            left_id.as_str()
        };
        let ended = runtime.get_capsule(other).await.unwrap();
        assert!(ended.ended_at.is_some(), "{ended:?}");
        // The window that showed this one says why it is gone.
        assert_eq!(
            crate::app_openers::why_it_ended(&ended).as_deref(),
            Some("Home runs this app once. It was opened again, so it ended here.")
        );
        assert_eq!(crate::app_openers::why_it_ended(&live[0]), None);
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(frame) = component.read_v2_frame(Some(principal), &survivor).await {
                    let shown = format!("{frame:?}");
                    if shown.contains(present) {
                        break frame;
                    }
                }
                if let Some(entry) = runtime.get_capsule(&survivor).await {
                    assert!(
                        entry.ended_at.is_none(),
                        "survivor ended before present: {entry:?}"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let shown = format!("{frame:?}");
        assert!(shown.contains(present), "{shown}");
        assert!(!shown.contains(absent), "{shown}");
        component
            .press_v2_frame(Some(principal), &survivor, frame.revision, "view.outline")
            .await
            .unwrap();
        let outline = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(next) = component.read_v2_frame(Some(principal), &survivor).await {
                    let text = format!("{next:?}");
                    if text.contains("Document outline") {
                        break text;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(outline.contains("Document outline"), "{outline}");
        runtime.stop_capsule_by_id(&survivor).await.unwrap();
        runtime.stop_capsule_by_id(other).await.unwrap();
    }

    /// The right to a person's wallet stays in the bounds of the release's own
    /// Wallet, and of no app that somebody else signed or that has another name.
    #[tokio::test]
    async fn only_homes_wallet_keeps_the_right_to_the_wallet() {
        let temp = tempfile::tempdir().unwrap();
        let storage = LocalFSProvider::new(temp.path().to_path_buf())
            .await
            .unwrap();
        let runtime = Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), None);
        let ask = |resource: String| elastos_common::ManifestAsk {
            resource,
            actions: vec![elastos_common::AskAction::Read],
        };
        let other = "elastos://home/contacts".to_string();
        let signed = Some("did:key:z6MkSomebody".to_string());
        for (name, publisher_did, keeps) in [
            ("wallet", None, true),
            ("wallet", signed.clone(), false),
            ("wallet-walletconnect", None, true),
            ("wallet-walletconnect", signed, false),
            ("purse", None, false),
        ] {
            let mut manifest: CapsuleManifest =
                serde_json::from_str(&component_manifest_json(name)).unwrap();
            let wallet = "elastos://home/wallet".to_string();
            manifest.asks = vec![ask(wallet.clone()), ask(other.clone())];
            let id = elastos_common::CapsuleId::new("run-1");
            let handle = CapsuleHandle {
                id,
                manifest,
                args: Vec::new(),
            };
            let running = RunningIdentity {
                publisher_did,
                ..Default::default()
            };
            runtime
                .hold_launch_context(&handle, None, running, None)
                .await;
            let bounds = runtime.bridge_bounds_for_capsule("run-1").unwrap();
            let holds = |resource: &str| bounds.iter().any(|bound| bound.resource == resource);
            assert_eq!(holds(&wallet), keeps, "{name}");
            assert!(holds(&other), "{name}");
        }
    }

    /// A Documents resident whose watcher is held before it records the end.
    /// The pause is armed before the watcher starts, so `ended_at` stays empty
    /// through a stop that is staged and then committed.
    #[cfg(unix)]
    async fn start_documents_resident_paused_at_outcome(
    ) -> (Arc<Runtime>, CapsuleHandle, tempfile::TempDir, WatchHold) {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().to_path_buf())
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let pause = runtime.arm_watch_pause_for_test("outcome");
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("documents")).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let handle = component
            .load_admitted(v2_home_bytes("stay"), manifest)
            .await
            .unwrap();
        let id = handle.id.0.clone();
        runtime
            .hold_launch_context(
                &handle,
                Some("person:local:resident".into()),
                Default::default(),
                None,
            )
            .await;
        runtime
            .register_capsule(RunningCapsuleInfo {
                bundle_cid: None,
                id: id.clone(),
                name: "documents".into(),
                status: CAPSULE_STARTING.to_string(),
                capsule_type: handle.manifest.capsule_type.clone(),
                handle: Some(handle.clone()),
                session_id: id,
                principal: Some("person:local:resident".into()),
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
        let held =
            ActivationContextHeld::new(&runtime, &handle, component.clone(), None, Arc::default());
        let opened = tokio::sync::watch::channel(None).0;
        runtime.watch_activation(handle.id.clone(), handle.clone(), component, held, opened);
        (Arc::new(runtime), handle, temp, pause)
    }

    /// A direct stop, staged and then committed, is not a resident Dock can
    /// launch. The row is still `running` with no `ended_at` in both windows.
    #[cfg(unix)]
    #[tokio::test]
    async fn reuse_documents_resident_refuses_a_stop_in_progress() {
        let principal = "person:local:resident";
        let (runtime, handle, _temp, pause) = start_documents_resident_paused_at_outcome().await;
        tokio::time::timeout(std::time::Duration::from_secs(5), pause.entered.notified())
            .await
            .expect("the watcher did not reach the outcome");
        let id = handle.id.0.clone();
        let running = runtime.get_capsule(&id).await.unwrap();
        assert_eq!(running.status, CAPSULE_RUNNING);
        assert!(running.ended_at.is_none());
        let person = BridgePrincipal::for_test(principal);
        let hold = runtime.arm_provider_stop_hold(&id);
        let gate = runtime.arm_committed_stop_gate(&id);
        let stopping = Arc::clone(&runtime);
        let stop_id = id.clone();
        let task =
            tokio::spawn(async move { stopping.stop_capsule_with_reason(&stop_id, "user").await });
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("the stop did not reach the provider");
        let staged = runtime.get_capsule(&id).await.unwrap();
        assert_eq!(staged.status, CAPSULE_RUNNING);
        assert!(staged.ended_at.is_none(), "{staged:?}");
        assert!(!runtime.activation_stop_requested_for_test(&id));
        let reused = runtime.reuse_documents_resident(&person).await.unwrap();
        assert!(reused.is_none(), "a staged stop was launched: {reused:?}");
        hold.release_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered())
            .await
            .expect("the stop did not commit");
        let committed = runtime.get_capsule(&id).await.unwrap();
        assert_eq!(committed.status, CAPSULE_RUNNING);
        assert!(committed.ended_at.is_none(), "{committed:?}");
        assert!(runtime.activation_stop_requested_for_test(&id));
        let reused = runtime.reuse_documents_resident(&person).await.unwrap();
        assert!(
            reused.is_none(),
            "a committed stop was launched: {reused:?}"
        );
        gate.release();
        pause.release.notify_one();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("the stop did not finish")
            .expect("the stop task")
            .expect("the stop")
            .expect("the entry");
        assert!(ended.ended_at.is_some(), "{ended:?}");
    }

    /// The showing frame belongs to a stopping resident. Reuse keeps the
    /// other running resident through both the staged and committed stop.
    #[cfg(unix)]
    #[tokio::test]
    async fn reuse_documents_resident_skips_stopping_frame_owner() {
        let principal = "person:local:resident";
        let (runtime, stopping, _temp, pause) = start_documents_resident_paused_at_outcome().await;
        tokio::time::timeout(std::time::Duration::from_secs(5), pause.entered.notified())
            .await
            .expect("the watcher did not reach the outcome");
        let component = runtime.component_provider.as_ref().unwrap().clone();
        let mut healthy = component
            .load_admitted(v2_home_bytes("stay"), stopping.manifest.clone())
            .await
            .unwrap();
        runtime
            .start_loaded(
                component.clone(),
                &mut healthy,
                Vec::new(),
                Some(principal.into()),
                None,
                LaunchMode::Detached,
            )
            .await
            .unwrap();
        assert_eq!(
            wait_v2_status(&runtime, healthy.id.as_str(), true)
                .await
                .status,
            CAPSULE_RUNNING
        );
        component.testing_store_v2_frame(
            stopping.id.as_str(),
            Some(principal),
            vec![elastos_compute::providers::bus2_ui::Block::text(
                "Stopping frame",
            )],
        );
        let hold = runtime.arm_provider_stop_hold(stopping.id.as_str());
        let gate = runtime.arm_committed_stop_gate(stopping.id.as_str());
        let stopping_runtime = runtime.clone();
        let stop_id = stopping.id.0.clone();
        let task = tokio::spawn(async move {
            stopping_runtime
                .stop_capsule_with_reason(&stop_id, "user")
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("the stop did not reach the provider");
        let person = BridgePrincipal::for_test(principal);
        let reused = runtime
            .reuse_documents_resident(&person)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reused.id, healthy.id.0);
        assert_eq!(reused.status, CAPSULE_RUNNING);
        hold.release_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered())
            .await
            .expect("the stop did not commit");
        let reused = runtime
            .reuse_documents_resident(&person)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reused.id, healthy.id.0);
        assert_eq!(reused.status, CAPSULE_RUNNING);
        gate.release();
        pause.release.notify_one();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .expect("the stopped resident");
        assert!(ended.ended_at.is_some(), "{ended:?}");
        runtime
            .stop_capsule_by_id(healthy.id.as_str())
            .await
            .unwrap();
    }

    /// Document A is open. The person asks for B and goes away while B waits
    /// for its turn. A stays as it is, and B is never registered.
    #[tokio::test]
    async fn a_cancelled_document_does_not_close_the_open_one() {
        let principal = "person:local:resident";
        let (runtime, component, first, _temp) =
            start_v2_home(v2_home_bytes("stay"), "documents", false).await;
        wait_v2_status(&runtime, first.id.as_str(), true).await;
        let runtime = Arc::new(runtime);
        let mut second = component
            .load_admitted(v2_home_bytes("stay"), first.manifest.clone())
            .await
            .unwrap();
        component
            .set_launch_document(&second.id, "localhost://documents/next.md".into())
            .await
            .unwrap();
        let turn = runtime.documents_resident_turn(&second, Some(principal));
        let turn = turn.expect("Documents has a turn").lock_owned().await;
        let second_id = second.id.0.clone();
        let start = runtime.start_loaded(
            component,
            &mut second,
            Vec::new(),
            Some(principal.to_string()),
            None,
            LaunchMode::Detached,
        );
        let mut request = Box::pin(Launch::of(&runtime, Box::pin(start)));
        let waits = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(std::future::Future::poll(request.as_mut(), cx).is_pending())
        });
        assert!(waits.await, "B waits for the turn");
        drop(request);
        drop(turn);
        let turn = runtime.documents_resident_turn(&first, Some(principal));
        drop(turn.unwrap().lock_owned().await);
        assert!(runtime.get_capsule(&second_id).await.is_none());
        let open = runtime.get_capsule(first.id.as_str()).await.unwrap();
        assert_eq!(open.status, CAPSULE_RUNNING);
        assert!(!runtime.activation_is_stopping(first.id.as_str()));
        runtime.stop_capsule_by_id(first.id.as_str()).await.unwrap();
    }

    /// A file open that is replacing resident A holds the Documents turn.
    /// Dock reuse waits for that turn and then returns the new resident.
    #[cfg(unix)]
    #[tokio::test]
    async fn reuse_documents_resident_waits_for_the_replacement() {
        let principal = "person:local:resident";
        let (runtime, component, first, _temp) =
            start_v2_home(v2_home_bytes("stay"), "documents", false).await;
        let running = wait_v2_status(&runtime, first.id.as_str(), true).await;
        assert_eq!(running.status, CAPSULE_RUNNING);
        let hold = runtime.arm_provider_stop_hold(first.id.as_str());
        let runtime = Arc::new(runtime);
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("documents")).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let mut second = component
            .load_admitted(v2_home_bytes("stay"), manifest)
            .await
            .unwrap();
        let second_id = second.id.0.clone();
        component
            .set_launch_document(&second.id, "localhost://documents/next.md".into())
            .await
            .unwrap();
        let replacing = Arc::clone(&runtime);
        let start = tokio::spawn(async move {
            replacing
                .start_loaded(
                    component,
                    &mut second,
                    Vec::new(),
                    Some(principal.to_string()),
                    None,
                    LaunchMode::Detached,
                )
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("the replacement did not stop the resident");
        let during = runtime.get_capsule(first.id.as_str()).await.unwrap();
        assert_eq!(during.status, CAPSULE_RUNNING);
        assert!(during.ended_at.is_none(), "{during:?}");
        let reusing = Arc::clone(&runtime);
        let reuse_task = tokio::spawn(async move {
            reusing
                .reuse_documents_resident(&BridgePrincipal::for_test(principal))
                .await
        });
        let answered = tokio::time::timeout(std::time::Duration::from_millis(300), async {
            while !reuse_task.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        if answered.is_ok() {
            let early = reuse_task.await;
            panic!("reuse returned while the replacement held the Documents turn: {early:?}");
        }
        hold.release_one();
        start
            .await
            .expect("the replacement task")
            .expect("the replacement");
        let reused = reuse_task
            .await
            .expect("the reuse task")
            .expect("the reuse");
        let kept = reused.expect("the replacement stays live");
        assert_eq!(kept.id, second_id);
        assert_ne!(kept.id, first.id.0);
        assert!(kept.ended_at.is_none(), "{kept:?}");
        assert!(matches!(
            kept.status.as_str(),
            CAPSULE_STARTING | CAPSULE_RUNNING
        ));
        let ended = runtime.get_capsule(first.id.as_str()).await.unwrap();
        assert!(ended.ended_at.is_some(), "{ended:?}");
        runtime.stop_capsule_by_id(&second_id).await.unwrap();
    }

    /// Loads a v2 guest, registers it, and lets the watcher start it.
    async fn start_v2_home(
        bytes: Vec<u8>,
        name: &str,
        panic_start: bool,
    ) -> (
        Runtime,
        Arc<ComponentProvider>,
        CapsuleHandle,
        tempfile::TempDir,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().to_path_buf())
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json(name)).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let handle = component.load_admitted(bytes, manifest).await.unwrap();
        let id = handle.id.0.clone();
        runtime
            .hold_launch_context(
                &handle,
                Some("person:local:resident".into()),
                Default::default(),
                None,
            )
            .await;
        runtime
            .register_capsule(RunningCapsuleInfo {
                bundle_cid: None,
                id: id.clone(),
                name: name.to_string(),
                status: CAPSULE_STARTING.to_string(),
                capsule_type: handle.manifest.capsule_type.clone(),
                handle: Some(handle.clone()),
                session_id: id.clone(),
                principal: Some("person:local:resident".into()),
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
        let held =
            ActivationContextHeld::new(&runtime, &handle, component.clone(), None, Arc::default());
        if panic_start {
            component.panic_next_v2.store(true, Ordering::Release);
        }
        let opened = tokio::sync::watch::channel(None).0;
        runtime.watch_activation(
            handle.id.clone(),
            handle.clone(),
            component.clone(),
            held,
            opened,
        );
        (runtime, component, handle, temp)
    }

    #[cfg(unix)]
    pub(crate) async fn start_watched_resident(
        runtime: &Runtime,
        handle: &mut CapsuleHandle,
        principal: &str,
    ) {
        runtime
            .start_loaded(
                runtime.component_guests().unwrap(),
                handle,
                Vec::new(),
                Some(principal.to_owned()),
                None,
                LaunchMode::Detached,
            )
            .await
            .unwrap();
        let row = wait_v2_status(runtime, handle.id.as_str(), true).await;
        assert_eq!(row.status, CAPSULE_RUNNING);
    }

    pub async fn wait_v2_status(runtime: &Runtime, id: &str, running: bool) -> RunningCapsuleInfo {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(entry) = runtime.get_capsule(id).await {
                    if running && entry.status == CAPSULE_RUNNING {
                        return entry;
                    }
                    if entry.ended_at.is_some() {
                        return entry;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("v2 resident did not reach its status: {id}"))
    }

    async fn assert_v2_home_cleared(
        runtime: &Runtime,
        component: &ComponentProvider,
        handle: &CapsuleHandle,
    ) {
        assert!(
            runtime
                .context_left_for_test(handle.id.as_str())
                .await
                .is_empty(),
            "tokens stay after the end"
        );
        assert!(!runtime.provider_entry_for_test(handle).await);
        assert!(runtime.provider_principal_for_test(handle).await.is_none());
        assert!(component
            .read_v2_frame(Some("person:local:resident"), handle.id.as_str())
            .await
            .is_none());
    }

    /// A detached v2 guest stays up, answers stop, and the end clears its
    /// tokens, frame, and events. The launch record names that stop.
    #[tokio::test]
    async fn a_v2_home_resident_stays_up_and_stops() {
        let (runtime, component, handle, _temp) =
            start_v2_home(v2_home_bytes("stay"), "stays", false).await;
        let running = wait_v2_status(&runtime, handle.id.as_str(), true).await;
        assert_eq!(running.status, CAPSULE_RUNNING);
        assert_eq!(running.session_id, handle.id.0);
        assert!(running.cause.is_none());
        assert!(running.ended_at.is_none());
        assert_eq!(
            component.status(&handle).await.unwrap(),
            CapsuleStatus::Running
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert_eq!(
            component.status(&handle).await.unwrap(),
            CapsuleStatus::Running,
            "the guest stays up"
        );
        let ended = runtime
            .stop_capsule_by_id(handle.id.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ended.status, CAPSULE_STOPPED);
        assert_eq!(ended.cause.as_deref(), Some("stopped: user"));
        assert!(ended.ended_at.is_some());
        assert_eq!(ended.session_id, handle.id.0);
        assert_v2_home_cleared(&runtime, &component, &handle).await;
    }

    fn parked_plan_guest() -> Vec<u8> {
        let resource = "elastos://inspect/submit_agent_plan";
        let operation = "submit_agent_plan";
        let len = format!("i32.const {} ;; resource length", resource.len());
        let mut source = include_str!("../../../tests/fixtures/components/v2-provider-invoke.wat")
            .replacen("elastos://object/stat", resource, 1)
            .replacen("i32.const 21 ;; resource length", &len, 1);
        let anchor = "(data (i32.const 224) \"{\\\"n\\\":1}\")";
        let planted = format!("{anchor}\n    (data (i32.const 320) \"{operation}\")");
        source = source
            .replacen(anchor, &planted, 1)
            .replacen(
                "i32.const 72 i32.const 200 i32.store",
                "i32.const 72 i32.const 320 i32.store",
                1,
            )
            .replacen(
                "i32.const 76 i32.const 5 i32.store",
                &format!("i32.const 76 i32.const {} i32.store", operation.len()),
                1,
            );
        wat::parse_str(&source).expect("parked plan guest")
    }

    /// A stop while a v2 guest is parked in providers.invoke returns the
    /// closed book as Denied. The Runtime records that end as stopped.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_during_a_parked_v2_invoke_is_recorded_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().to_path_buf())
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let parked = Arc::new(tokio::sync::Notify::new());
        let entered = parked.clone();
        component.set_bus_hostcall_async(Arc::new(move |_line, _capsule, _principal| {
            let entered = entered.clone();
            Box::pin(async move {
                entered.notify_one();
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                Ok(concat!(
                    r#"{"id":1,"response":{"type":"resource_result","result":{"status":"ok"},"#,
                    r#""audit":"w1","use_spent":true}}"#
                )
                .to_string())
            })
        }));
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("parked-plan")).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let handle = component
            .load_admitted(parked_plan_guest(), manifest)
            .await
            .unwrap();
        let resource = "elastos://inspect/submit_agent_plan";
        component
            .testing_hold_grant(&handle.id, "grant-token", resource, "submit_agent_plan")
            .await;
        let id = handle.id.0.clone();
        runtime
            .hold_launch_context(
                &handle,
                Some("person:local:resident".into()),
                Default::default(),
                None,
            )
            .await;
        runtime
            .register_capsule(RunningCapsuleInfo {
                bundle_cid: None,
                id: id.clone(),
                name: "parked-plan".to_string(),
                status: CAPSULE_STARTING.to_string(),
                capsule_type: handle.manifest.capsule_type.clone(),
                handle: Some(handle.clone()),
                session_id: id.clone(),
                principal: Some("person:local:resident".into()),
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
        let held =
            ActivationContextHeld::new(&runtime, &handle, component.clone(), None, Arc::default());
        let opened = tokio::sync::watch::channel(None).0;
        runtime.watch_activation(
            handle.id.clone(),
            handle.clone(),
            component.clone(),
            held,
            opened,
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), parked.notified())
            .await
            .expect("the parked invoke reaches the bridge");
        let ended = runtime
            .stop_capsule_with_reason(handle.id.as_str(), "user")
            .await
            .unwrap()
            .expect("the capsule is registered");
        assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
        assert_eq!(ended.cause.as_deref(), Some("stopped: user"), "{ended:?}");
    }

    /// A start task that panics, with no stop requested, is the guest's failure.
    #[tokio::test]
    async fn a_panic_in_the_v2_start_task_is_recorded_failed() {
        let (runtime, _component, handle, _temp) =
            start_v2_home(v2_home_bytes("stay"), "panics", true).await;
        let ended = wait_v2_status(&runtime, handle.id.as_str(), false).await;
        assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
        let cause = ended.cause.unwrap_or_default();
        assert!(cause.contains("ended without answering"), "{cause}");
        assert!(!cause.contains(STOPPED_DURING_START), "{cause}");
    }

    /// A stop while start is still in the publish gap is recorded stopped.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_in_the_v2_publish_gap_is_recorded_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(
            LocalFSProvider::new(temp.path().to_path_buf())
                .await
                .unwrap(),
        );
        let component = Arc::new(ComponentProvider::new());
        let runtime =
            Runtime::with_providers_and_component(storage, Vec::new(), Some(component.clone()));
        let mut manifest: CapsuleManifest =
            serde_json::from_str(&component_manifest_json("gap")).unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let handle = component
            .load_admitted(v2_home_bytes("stay"), manifest)
            .await
            .unwrap();
        let hold = component.testing_hold_publish(&handle.id).await;
        let id = handle.id.0.clone();
        runtime
            .hold_launch_context(
                &handle,
                Some("person:local:resident".into()),
                Default::default(),
                None,
            )
            .await;
        runtime
            .register_capsule(RunningCapsuleInfo {
                bundle_cid: None,
                id: id.clone(),
                name: "gap".into(),
                status: CAPSULE_STARTING.to_string(),
                capsule_type: handle.manifest.capsule_type.clone(),
                handle: Some(handle.clone()),
                session_id: id.clone(),
                principal: Some("person:local:resident".into()),
                cause: None,
                authority_settled: false,
                wipe_failed: false,
                ended_at: None,
            })
            .await;
        let held =
            ActivationContextHeld::new(&runtime, &handle, component.clone(), None, Arc::default());
        let opened = tokio::sync::watch::channel(None).0;
        runtime.watch_activation(
            handle.id.clone(),
            handle.clone(),
            component.clone(),
            held,
            opened,
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), hold.0.notified())
            .await
            .expect("start did not reach the publish gap");
        let stopping = tokio::spawn(async move { runtime.stop_capsule_by_id(&id).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if component.status(&handle).await.is_err() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the stop did not take the guest out of the publish gap");
        hold.1.notify_one();
        let ended = stopping
            .await
            .expect("stop task")
            .expect("stop")
            .expect("entry");
        assert_eq!(ended.status, CAPSULE_STOPPED);
        assert_eq!(ended.cause.as_deref(), Some("stopped: user"));
    }

    /// A trap finishes the resident and clears its tokens, frame, and provider entry.
    #[tokio::test]
    async fn a_v2_home_resident_trap_end_clears_it() {
        let (runtime, component, handle, _temp) =
            start_v2_home(v2_home_bytes("trap"), "traps", false).await;
        let ended = wait_v2_status(&runtime, handle.id.as_str(), false).await;
        assert_eq!(ended.status, CAPSULE_FAILED);
        let cause = ended.cause.unwrap();
        assert!(cause.contains("unreachable"), "{cause}");
        assert_eq!(ended.session_id, handle.id.0);
        assert_v2_home_cleared(&runtime, &component, &handle).await;
    }

    /// Dropping the runtime that watches the guest is a server shutdown. The
    /// owed end still runs, and it clears the same state.
    #[test]
    fn a_v2_home_resident_shutdown_ends_and_clears() {
        let local = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (runtime, component, handle, _temp) = local.block_on(async {
            let started = start_v2_home(v2_home_bytes("stay"), "shutdown", false).await;
            let running = wait_v2_status(&started.0, started.2.id.as_str(), true).await;
            assert_eq!(running.status, CAPSULE_RUNNING);
            started
        });
        drop(local);
        let poll = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        poll.block_on(async {
            let ended = wait_v2_status(&runtime, handle.id.as_str(), false).await;
            assert_eq!(ended.status, CAPSULE_FAILED);
            assert_eq!(ended.cause.as_deref(), Some(CAUSE_TASK_LOST));
            assert_v2_home_cleared(&runtime, &component, &handle).await;
        });
    }

    #[cfg(unix)]
    /// A3-R S3 fix 1. A guard dropped with its end owed hands the end to a
    /// task, and the runtime shuts down before it runs that task, as a
    /// runtime does with the tasks it has not run. The end still happens
    /// once: the entry ends `failed` with the lost-task cause, the session's
    /// pending request is denied and its grant revoked, and one
    /// `capsule_stop` is audited.
    #[test]
    fn a_lost_end_task_still_ends_the_activation_once() {
        use elastos_runtime::capability::manager::ValidationError;
        use elastos_runtime::capability::{Action, RequestStatus, ResourceId};
        use elastos_runtime::primitives::audit::StopReason;
        use elastos_runtime::session::SessionId;

        const ID: &str = "lost-end";
        let resource = ResourceId::new("elastos://content/publish");
        let shutting_down = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (runtime, audit_log, pending_store, manager, pending, token, _temp) = shutting_down
            .block_on(async {
                let temp = tempfile::tempdir().unwrap();
                let storage = LocalFSProvider::new(temp.path().join("storage"))
                    .await
                    .unwrap();
                let component = Arc::new(ComponentProvider::new());
                let runtime = Runtime::with_providers_and_component(
                    Arc::new(storage),
                    Vec::new(),
                    Some(component.clone()),
                );
                let audit_log = Arc::new(AuditLog::new());
                let manager = Arc::new(CapabilityManager::new(
                    Arc::new(CapabilityStore::new()),
                    audit_log.clone(),
                    Arc::new(MetricsManager::new()),
                ));
                let pending_store = Arc::new(
                    elastos_runtime::capability::pending::PendingRequestStore::new(
                        audit_log.clone(),
                    ),
                );
                let data_dir = temp.path().join("data");
                std::fs::create_dir_all(&data_dir).unwrap();
                runtime
                    .set_provider_registry(
                        Arc::new(ProviderRegistry::new()),
                        manager.clone(),
                        pending_store.clone(),
                        data_dir,
                    )
                    .await;

                let handle = CapsuleHandle {
                    id: CapsuleId::new(ID),
                    manifest: serde_json::from_str(&component_manifest_json(ID)).unwrap(),
                    args: Vec::new(),
                };
                runtime
                    .register_capsule(RunningCapsuleInfo {
                        bundle_cid: None,
                        id: ID.to_string(),
                        name: ID.to_string(),
                        status: CAPSULE_RUNNING.to_string(),
                        capsule_type: CapsuleType::Wasm,
                        handle: Some(handle.clone()),
                        session_id: ID.to_string(),
                        principal: None,
                        cause: None,
                        authority_settled: false,
                        wipe_failed: false,
                        ended_at: None,
                    })
                    .await;
                let session = || SessionId::from_string(ID);
                let pending = pending_store
                    .create_request(session(), resource.clone(), Action::Read)
                    .await
                    .id
                    .to_string();
                let granted = pending_store
                    .create_request(session(), resource.clone(), Action::Write)
                    .await
                    .id
                    .to_string();
                let constraints = TokenConstraints::default();
                let token = manager.grant(ID, resource.clone(), Action::Write, constraints, None);
                pending_store
                    .grant_request(&granted, token.clone(), GrantDuration::Session)
                    .await
                    .unwrap();

                drop(ActivationContextHeld::new(
                    &runtime,
                    &handle,
                    component,
                    None,
                    Arc::default(),
                ));
                (
                    runtime,
                    audit_log,
                    pending_store,
                    manager,
                    pending,
                    token,
                    temp,
                )
            });
        let entry = runtime.running_capsules.try_read().unwrap()[ID].clone();
        assert!(entry.ended_at.is_none(), "the end's task has not run");
        drop(shutting_down);

        let after = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        after.block_on(async {
            let entry = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    if let Some(entry) = runtime.get_capsule(ID).await {
                        if entry.ended_at.is_some() {
                            break entry;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the end still runs after its task was dropped");
            assert_eq!(entry.status, CAPSULE_FAILED);
            assert_eq!(entry.cause.as_deref(), Some(CAUSE_TASK_LOST));

            let RequestStatus::Denied { reason, settled_by } =
                pending_store.get_request(&pending).await.unwrap().status
            else {
                panic!("the pending request is not settled");
            };
            assert_eq!(reason, format!("instance ended: {CAUSE_TASK_LOST}"));
            assert_eq!(settled_by, Settler::Runtime);
            assert_eq!(
                manager
                    .validate(&token, ID, Action::Write, &resource, None)
                    .await,
                Err(ValidationError::TokenRevoked)
            );

            // Exactly once, also after the end had time to run again.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let stops: Vec<_> = audit_log
                .recent_events(usize::MAX)
                .into_iter()
                .filter_map(|event| match event {
                    AuditEvent::CapsuleStop {
                        capsule_id, reason, ..
                    } if capsule_id == ID => Some(reason),
                    _ => None,
                })
                .collect();
            assert!(
                matches!(stops.as_slice(), [StopReason::Error(cause)] if cause == CAUSE_TASK_LOST),
                "{stops:?}"
            );
        });
    }

    /// A v1 bridge future runs on the `spawn_blocking` thread that called it.
    /// That thread has a runtime handle entered, so a choice made by
    /// `Handle::try_current` would add a thread for the call.
    ///
    /// The thread count is for the whole process, and other tests start
    /// threads at any time. So the measurement runs in a fresh process of
    /// this test binary with only this test selected: every thread there
    /// belongs to this test, and any thread the bridge starts is counted.
    #[test]
    fn v1_bridge_on_a_blocking_thread_adds_no_thread() {
        const CHILD: &str = "ELASTOS_TEST_V1_BRIDGE_THREAD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let qualified = concat!(
                module_path!(),
                "::v1_bridge_on_a_blocking_thread_adds_no_thread"
            );
            let name = qualified.split_once("::").unwrap().1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--test-threads=1", "--color", "never"])
                .env(CHILD, "1")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed;"),
                "the measuring process failed or did not run the test\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(v1_bridge_on_a_blocking_thread_measured());
    }

    async fn v1_bridge_on_a_blocking_thread_measured() {
        let handle = tokio::runtime::Handle::current();
        let joined = tokio::task::spawn_blocking(move || {
            assert!(
                tokio::runtime::Handle::try_current().is_ok(),
                "a spawn_blocking worker has a runtime handle entered"
            );
            let caller = std::thread::current().id();
            let before = super::live_thread_count();
            let (ran_on, during) = Runtime::block_on_component_bridge(
                &handle,
                elastos_compute::providers::ComponentBridgeLeg::Caller,
                async move {
                    tokio::task::yield_now().await;
                    (std::thread::current().id(), super::live_thread_count())
                },
            );
            assert_eq!(
                during, before,
                "a v1 bridge on a blocking thread adds no thread"
            );
            assert_eq!(ran_on, caller, "a v1 bridge future stays on the caller");
        })
        .await;
        assert!(
            joined.is_ok(),
            "the blocking bridge call panicked: {joined:?}"
        );
    }

    #[cfg(unix)]
    async fn start_unsigned_quiet(runtime: &Runtime, dir: &std::path::Path) -> String {
        runtime
            .configure_capsule_admission(dir, &[], true)
            .await
            .unwrap();
        let folder = dir.join("quiet");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("capsule.json"),
            component_manifest_json("quiet"),
        )
        .unwrap();
        std::fs::write(folder.join("app.component.wasm"), quiet_component()).unwrap();
        let (handle, _) = runtime
            .start_local_with_signer(&folder, Vec::new(), None, None, None)
            .await
            .expect("the quiet guest starts");
        handle.id.0
    }

    #[cfg(unix)]
    async fn wait_capsule_cause(runtime: &Runtime, id: &str) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                if let Some(cause) = runtime.get_capsule(id).await.and_then(|info| info.cause) {
                    return cause;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the guest did not record an end")
    }

    /// The guest has already returned. A stop dropped inside the provider stop
    /// leaves no cause, so the watcher records the natural end.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_dropped_in_the_provider_records_a_natural_end() {
        let (runtime, dir) = component_runtime().await;
        let runtime = Arc::new(runtime);
        let pause = runtime.arm_watch_pause_for_test("outcome");
        let id = start_unsigned_quiet(&runtime, dir.path()).await;
        tokio::time::timeout(std::time::Duration::from_secs(60), pause.entered.notified())
            .await
            .expect("the watcher did not reach the outcome");
        let hold = runtime.arm_provider_stop_hold(&id);
        let stopping = Arc::clone(&runtime);
        let stop_id = id.clone();
        let task =
            tokio::spawn(async move { stopping.stop_capsule_with_reason(&stop_id, "owner").await });
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("the stop did not reach the provider");
        assert!(runtime.requested_stop_for_test(&id).is_none());
        task.abort();
        let _ = task.await;
        assert!(
            runtime.requested_stop_for_test(&id).is_none(),
            "the dropped stop left a cause"
        );
        pause.release.notify_one();
        assert_eq!(wait_capsule_cause(&runtime, &id).await, CAUSE_COMPLETED);
    }

    /// A stop that fails while the watcher has not started the guest does not
    /// become the guest's end. The guest still records a natural return.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_stop_during_start_does_not_end_the_run() {
        let (runtime, dir) = component_runtime().await;
        let runtime = Arc::new(runtime);
        let pause = runtime.arm_watch_pause_for_test("sees-stop");
        let id = start_unsigned_quiet(&runtime, dir.path()).await;
        tokio::time::timeout(std::time::Duration::from_secs(60), pause.entered.notified())
            .await
            .expect("the watcher did not reach the start");
        let hold = runtime.arm_provider_stop_hold(&id);
        runtime.arm_failing_capsule_stop(&id);
        let stopping = Arc::clone(&runtime);
        let stop_id = id.clone();
        let task =
            tokio::spawn(async move { stopping.stop_capsule_with_reason(&stop_id, "owner").await });
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("the stop did not reach the provider");
        assert!(runtime.requested_stop_for_test(&id).is_none());
        pause.release.notify_one();
        assert_eq!(wait_capsule_cause(&runtime, &id).await, CAUSE_COMPLETED);
        hold.release_one();
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("the stop did not return")
            .expect("the stop task");
        assert!(
            stopped.is_err(),
            "the failed stop ended the run: {stopped:?}"
        );
        let info = runtime.get_capsule(&id).await.expect("the ended row");
        assert_eq!(info.cause.as_deref(), Some(CAUSE_COMPLETED));
    }

    /// A component whose `run` loops until a stop interrupts it.
    #[cfg(unix)]
    fn spin_component() -> Vec<u8> {
        wat::parse_str(
            r#"(component
              (import "elastos:bus/types@1.0.0" (instance $types
                (type $error (variant
                  (case "denied" string) (case "not-found" string) (case "invalid" string)
                  (case "unavailable" string) (case "timeout" string) (case "internal" string)))
                (export "bus-error" (type (eq $error)))))
              (alias export $types "bus-error" (type $bus-error))
              (core module $m
                (memory (export "memory") 1)
                (func $spin (loop $again (br $again)))
                (func (export "run") (result i32) (call $spin) (i32.const 0)))
              (core instance $i (instantiate $m))
              (func $run (result (result (error $bus-error)))
                (canon lift (core func $i "run") (memory $i "memory")))
              (instance $lifecycle (export "run" (func $run)))
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .expect("component text")
    }

    #[cfg(unix)]
    async fn start_guest(
        runtime: &Runtime,
        dir: &std::path::Path,
        name: &str,
        bytes: &[u8],
    ) -> String {
        runtime
            .configure_capsule_admission(dir, &[], true)
            .await
            .unwrap();
        let folder = dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("capsule.json"), component_manifest_json(name)).unwrap();
        std::fs::write(folder.join("app.component.wasm"), bytes).unwrap();
        let (handle, _) = runtime
            .start_local_with_signer(&folder, Vec::new(), None, None, None)
            .await
            .expect("the guest starts");
        handle.id.0
    }

    /// A bounded app has no row for a Home lock to stop. The lock ends it all
    /// the same, long before its own time is up, and the start says why.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_home_lock_ends_an_app_without_a_row() {
        let (runtime, dir) = component_runtime().await;
        runtime.serve_a_home_with_a_passphrase(dir.path());
        runtime
            .configure_capsule_admission(dir.path(), &[], true)
            .await
            .unwrap();
        let folder = dir.path().join("busy");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("capsule.json"), component_manifest_json("busy")).unwrap();
        let busy = include_str!("../../../tests/fixtures/components/v1-long-running.wat");
        let busy = wat::parse_str(busy).unwrap();
        std::fs::write(folder.join("app.component.wasm"), busy).unwrap();
        let start = async {
            let started = runtime.run_local(&folder, Vec::new()).await;
            (started, std::time::Instant::now())
        };
        let lock = async {
            for _ in 0..1000 {
                if !runtime.unlisted_apps().is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            // Its guest code runs by now. A guest that is not there yet is
            // taken away, which ends the start too.
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let at = std::time::Instant::now();
            (runtime.lock_home_for_test().await, at)
        };
        let both = async { tokio::join!(start, lock) };
        let within = std::time::Duration::from_secs(60);
        let ((started, ended), (locked, at)) = tokio::time::timeout(within, both).await.unwrap();
        assert!(locked);
        let why = started.map(|_| ()).unwrap_err().to_string();
        assert!(why.contains("home_locked"), "{why}");
        let took = ended.duration_since(at);
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
        assert!(runtime.unlisted_apps().is_empty());
    }

    #[cfg(unix)]
    pub(crate) async fn component_entry_is_loaded(runtime: &Runtime, id: &str) -> bool {
        let provider = runtime
            .component_provider
            .as_ref()
            .expect("component provider");
        let manifest = serde_json::from_str(&component_manifest_json("guest")).unwrap();
        provider
            .status(&CapsuleHandle {
                id: CapsuleId(id.to_string()),
                manifest,
                args: Vec::new(),
            })
            .await
            .is_ok()
    }

    #[cfg(unix)]
    enum StopGuest {
        Loading,
        V1,
        V2,
    }

    /// Starts the guest, stops it as the owner, and parks the stop at the
    /// await that used to sit between the provider's `Ok` and the commit.
    /// The returned watch hold is the one the caller releases so the watcher
    /// can record the end: `sees-stop` for a loading guest, `outcome` for a
    /// running one.
    #[cfg(unix)]
    async fn owner_stop_at_the_old_await(
        kind: StopGuest,
    ) -> (
        Arc<Runtime>,
        tempfile::TempDir,
        String,
        &'static str,
        CommittedStopPause,
        tokio::task::JoinHandle<Result<Option<RunningCapsuleInfo>>>,
        WatchHold,
    ) {
        let (runtime, dir) = component_runtime().await;
        let runtime = Arc::new(runtime);
        let (agent, bytes, name) = match kind {
            StopGuest::Loading => ("agent:r8-loading", quiet_component(), "quiet"),
            StopGuest::V1 => ("agent:r8-v1", spin_component(), "spin"),
            StopGuest::V2 => ("agent:r8-v2", spin_component(), "spin"),
        };
        let early = runtime.arm_watch_pause_for_test("sees-stop");
        let outcome = if matches!(kind, StopGuest::Loading) {
            None
        } else {
            Some(runtime.arm_watch_pause_for_test("outcome"))
        };
        let id = start_guest(&runtime, dir.path(), name, &bytes).await;
        tokio::time::timeout(std::time::Duration::from_secs(60), early.entered.notified())
            .await
            .expect("the watcher did not reach the start");
        if let Some(outcome) = outcome {
            assert!(
                runtime
                    .component_provider
                    .as_ref()
                    .expect("component provider")
                    .prepare_stop_target_for_test(&CapsuleId(id.clone()), false)
                    .await,
                "the loading entry was already gone"
            );
            let v1_cleanup_hold = if matches!(kind, StopGuest::V1) {
                Some(
                    runtime
                        .component_provider
                        .as_ref()
                        .expect("component provider")
                        .hold_v1_cleanup_for_test(&CapsuleId(id.clone()))
                        .await
                        .expect("the v1 entry must exist before the worker starts"),
                )
            } else {
                None
            };
            drop(early);
            tokio::time::timeout(
                std::time::Duration::from_secs(60),
                outcome.entered.notified(),
            )
            .await
            .expect("the watcher did not reach the outcome");
            if matches!(kind, StopGuest::V2) {
                assert!(
                    runtime
                        .component_provider
                        .as_ref()
                        .expect("component provider")
                        .prepare_stop_target_for_test(&CapsuleId(id.clone()), true)
                        .await,
                    "the running entry was already gone"
                );
            }
            let parked = stop_parked(runtime, dir, id, agent, outcome).await;
            if let Some(hold) = v1_cleanup_hold {
                // The Runtime has committed the stop. Only the stop call
                // could have removed the entry while the worker is held.
                assert!(
                    component_entry_is_loaded(&parked.0, &parked.2).await,
                    "the v1 stop removed the running entry"
                );
                drop(hold);
            }
            parked
        } else {
            stop_parked(runtime, dir, id, agent, early).await
        }
    }

    #[cfg(unix)]
    async fn stop_parked(
        runtime: Arc<Runtime>,
        dir: tempfile::TempDir,
        id: String,
        agent: &'static str,
        watch: WatchHold,
    ) -> (
        Arc<Runtime>,
        tempfile::TempDir,
        String,
        &'static str,
        CommittedStopPause,
        tokio::task::JoinHandle<Result<Option<RunningCapsuleInfo>>>,
        WatchHold,
    ) {
        runtime
            .insert_agent_session_for_test(AgentSessionRecord {
                agent_id: agent.to_string(),
                owner: "person:owner".to_string(),
                host_cid: "cid".to_string(),
                launch_id: format!("launch:{id}"),
                session_id: id.clone(),
            })
            .await;
        let gate = runtime.arm_committed_stop_gate(&id);
        let stopping = Arc::clone(&runtime);
        let stop_id = id.clone();
        let task =
            tokio::spawn(async move { stopping.stop_capsule_with_reason(&stop_id, "owner").await });
        tokio::time::timeout(std::time::Duration::from_secs(30), gate.entered())
            .await
            .expect("the stop did not reach the old await");
        assert_eq!(
            runtime.requested_stop_for_test(&id).as_deref(),
            Some("stopped: owner"),
            "the cause was not committed before the old await"
        );
        assert!(
            runtime.stop_requested_for_test(agent),
            "the mark was not set before the old await"
        );
        (runtime, dir, id, agent, gate, task, watch)
    }

    #[cfg(unix)]
    async fn release_and_read_owner_stop(
        runtime: &Runtime,
        id: &str,
        watch: WatchHold,
        gate: CommittedStopPause,
    ) -> RunningCapsuleInfo {
        watch.release.notify_one();
        gate.release();
        let info = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if let Some(info) = runtime.get_capsule(id).await {
                    if info.ended_at.is_some() {
                        return info;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the guest did not record an end");
        assert_eq!(info.status, CAPSULE_STOPPED, "{info:?}");
        assert_eq!(info.cause.as_deref(), Some("stopped: owner"), "{info:?}");
        info
    }

    /// A loading guest the owner stops is recorded `stopped: owner`, even
    /// while the stop is parked at the old await.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_loading_guest_the_owner_stops_is_recorded_stopped_owner() {
        let (runtime, _dir, id, _agent, gate, task, watch) =
            owner_stop_at_the_old_await(StopGuest::Loading).await;
        assert!(
            !component_entry_is_loaded(&runtime, &id).await,
            "stop left the loading entry"
        );
        release_and_read_owner_stop(&runtime, &id, watch, gate).await;
        task.await.expect("the stop task").expect("the stop");
    }

    /// A running v1 guest the owner stops is recorded `stopped: owner`.
    /// The provider leaves the entry for the worker.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_v1_guest_the_owner_stops_is_recorded_stopped_owner() {
        let (runtime, _dir, id, _agent, gate, task, watch) =
            owner_stop_at_the_old_await(StopGuest::V1).await;
        release_and_read_owner_stop(&runtime, &id, watch, gate).await;
        task.await.expect("the stop task").expect("the stop");
    }

    /// A running v2 guest the owner stops is recorded `stopped: owner`.
    /// The provider removes that entry before the old await.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_v2_guest_the_owner_stops_is_recorded_stopped_owner() {
        let (runtime, _dir, id, _agent, gate, task, watch) =
            owner_stop_at_the_old_await(StopGuest::V2).await;
        assert!(
            !component_entry_is_loaded(&runtime, &id).await,
            "the v2 stop left the running entry"
        );
        release_and_read_owner_stop(&runtime, &id, watch, gate).await;
        task.await.expect("the stop task").expect("the stop");
    }

    /// A caller dropped at the old await has already committed. The guest
    /// ends and the mark stays set.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_dropped_at_the_old_await_ends_the_guest_and_keeps_the_mark() {
        let (runtime, _dir, id, agent, gate, task, watch) =
            owner_stop_at_the_old_await(StopGuest::Loading).await;
        task.abort();
        let _ = task.await;
        assert!(
            runtime.stop_requested_for_test(agent),
            "the dropped caller cleared the mark"
        );
        assert_eq!(
            runtime.requested_stop_for_test(&id).as_deref(),
            Some("stopped: owner"),
            "the dropped caller withdrew the cause"
        );
        release_and_read_owner_stop(&runtime, &id, watch, gate).await;
        assert!(
            runtime.stop_requested_for_test(agent),
            "the ended guest cleared the mark"
        );
    }

    #[cfg(unix)]
    async fn start_named(runtime: &Runtime, dir: &Path, name: &str, bytes: &[u8]) -> String {
        let folder = dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("capsule.json"), component_manifest_json(name)).unwrap();
        std::fs::write(folder.join("app.component.wasm"), bytes).unwrap();
        runtime
            .start_local_with_signer(&folder, Vec::new(), None, None, None)
            .await
            .expect("the guest starts")
            .0
            .id
            .0
    }

    #[cfg(unix)]
    async fn wait_running(runtime: &Runtime, id: &str) {
        let ended = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                if let Some(info) = runtime.get_capsule(id).await {
                    if info.status == CAPSULE_RUNNING {
                        return None;
                    }
                    if info.ended_at.is_some() {
                        return Some(format!(
                            "{} {}",
                            info.status,
                            info.cause.unwrap_or_default()
                        ));
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{id} did not reach running"));
        if let Some(ended) = ended {
            panic!("{id} ended before it stayed running: {ended}");
        }
    }

    /// The spin's default fuel is gone before a busy runtime can publish
    /// `running` and record the owner stop. Hold each watcher before
    /// `start_resident` copies that fuel, give it the stop-target budget,
    /// then wait until the row is actually `running`.
    #[cfg(unix)]
    async fn start_spins_running(
        runtime: &Arc<Runtime>,
        folder: &Path,
        bytes: &Arc<Vec<u8>>,
        names: &[String],
    ) -> Vec<String> {
        let mut holds = Vec::new();
        for _ in names {
            holds.push(runtime.arm_watch_pause_for_test("sees-stop"));
        }
        let mut starts = Vec::new();
        for name in names {
            let runtime = Arc::clone(runtime);
            let bytes = Arc::clone(bytes);
            let folder = folder.to_path_buf();
            let name = name.clone();
            starts.push(tokio::spawn(async move {
                start_named(&runtime, &folder, &name, &bytes).await
            }));
        }
        let mut ids = Vec::new();
        for start in starts {
            ids.push(start.await.expect("the spin start task"));
        }
        for hold in &holds {
            tokio::time::timeout(std::time::Duration::from_secs(30), hold.entered.notified())
                .await
                .expect("the watcher did not reach the start");
        }
        let provider = runtime
            .component_provider
            .as_ref()
            .expect("component provider");
        for id in &ids {
            assert!(
                provider
                    .prepare_stop_target_for_test(&CapsuleId(id.clone()), false)
                    .await,
                "{id} was gone before its fuel was set"
            );
        }
        for hold in &holds {
            hold.release.notify_one();
        }
        for id in &ids {
            wait_running(runtime, id).await;
        }
        ids
    }

    /// The watcher has entered the open-stop wait, and the row has no cause yet.
    #[cfg(unix)]
    async fn noted_while_the_stop_is_open(runtime: &Runtime, id: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            loop {
                if super::stop_ticket_wait_noted(id) {
                    let cause = runtime.get_capsule(id).await.and_then(|info| info.cause);
                    assert!(
                        cause.is_none(),
                        "{id} classified before the stop committed: {cause:?}"
                    );
                    return;
                }
                if let Some(cause) = runtime.get_capsule(id).await.and_then(|info| info.cause) {
                    panic!("{id} classified before the stop committed: {cause}");
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{id} did not wait for its open stop"));
    }

    #[cfg(unix)]
    async fn cause_is_owner_stop(runtime: &Runtime, id: &str) {
        let cause = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(info) = runtime.get_capsule(id).await {
                    if info.ended_at.is_some() {
                        return info.cause.unwrap_or_default();
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{id} did not record an end"));
        assert_eq!(cause, "stopped: owner", "{id}");
    }

    /// 4 starts overlap, 4 stops overlap, and each stop races its own watcher.
    /// The watcher is not paused after the outcome. Every end is
    /// `stopped: owner`. A ticket dropped before commit releases the wait.
    #[cfg(unix)]
    #[tokio::test]
    async fn overlapping_owner_stops_record_stopped_owner() {
        const STOPS: usize = 200;
        const WAVE: usize = 4;
        let (runtime, dir) = component_runtime().await;
        let runtime = Arc::new(runtime);
        runtime
            .configure_capsule_admission(dir.path(), &[], true)
            .await
            .unwrap();
        let quiet = Arc::new(quiet_component());
        let spin = Arc::new(spin_component());
        let folder = dir.path().to_path_buf();

        for wave in 0..(STOPS / WAVE) {
            let mut holds = Vec::new();
            for _ in 0..WAVE {
                holds.push(runtime.arm_watch_pause_for_test("sees-stop"));
            }
            let mut starts = Vec::new();
            for slot in 0..WAVE {
                let runtime = Arc::clone(&runtime);
                let bytes = Arc::clone(&quiet);
                let folder = folder.clone();
                let name = format!("load-{wave}-{slot}");
                starts.push(tokio::spawn(async move {
                    start_named(&runtime, &folder, &name, &bytes).await
                }));
            }
            let mut ids = Vec::new();
            for start in starts {
                ids.push(start.await.expect("the loading start task"));
            }
            for hold in &holds {
                tokio::time::timeout(std::time::Duration::from_secs(30), hold.entered.notified())
                    .await
                    .expect("the watcher did not reach the start");
            }
            let mut gates = Vec::new();
            let mut stops = Vec::new();
            for id in &ids {
                gates.push(runtime.arm_pre_commit_stop_gate(id));
                let stopping = Arc::clone(&runtime);
                let stop_id = id.clone();
                stops.push(tokio::spawn(async move {
                    stopping.stop_capsule_with_reason(&stop_id, "owner").await
                }));
            }
            for gate in &gates {
                tokio::time::timeout(std::time::Duration::from_secs(15), gate.entered())
                    .await
                    .expect("the loading stop did not pass the provider");
            }
            for hold in &holds {
                hold.release.notify_one();
            }
            for id in &ids {
                noted_while_the_stop_is_open(&runtime, id).await;
            }
            for gate in &gates {
                gate.release();
            }
            for (id, stop) in ids.iter().zip(stops) {
                cause_is_owner_stop(&runtime, id).await;
                stop.await
                    .expect("the loading stop task")
                    .expect("the stop");
            }
        }

        for wave in 0..(STOPS / WAVE) {
            let names: Vec<String> = (0..WAVE).map(|slot| format!("run-{wave}-{slot}")).collect();
            let ids = start_spins_running(&runtime, &folder, &spin, &names).await;
            let mut tasks = Vec::new();
            for id in ids {
                let runtime = Arc::clone(&runtime);
                tasks.push(tokio::spawn(async move {
                    let gate = runtime.arm_pre_commit_stop_gate(&id);
                    let stopping = Arc::clone(&runtime);
                    let stop_id = id.clone();
                    let stop = tokio::spawn(async move {
                        stopping.stop_capsule_with_reason(&stop_id, "owner").await
                    });
                    tokio::time::timeout(std::time::Duration::from_secs(15), gate.entered())
                        .await
                        .expect("the running stop did not pass the provider");
                    noted_while_the_stop_is_open(&runtime, &id).await;
                    gate.release();
                    cause_is_owner_stop(&runtime, &id).await;
                    stop.await
                        .expect("the running stop task")
                        .expect("the stop");
                }));
            }
            for task in tasks {
                task.await.expect("a running stop overlapped");
            }
        }

        let id = start_spins_running(&runtime, &folder, &spin, &[String::from("drop-ticket")])
            .await
            .into_iter()
            .next()
            .expect("the drop guest");
        let gate = runtime.arm_pre_commit_stop_gate(&id);
        let stopping = Arc::clone(&runtime);
        let stop_id = id.clone();
        let task =
            tokio::spawn(async move { stopping.stop_capsule_with_reason(&stop_id, "owner").await });
        tokio::time::timeout(std::time::Duration::from_secs(15), gate.entered())
            .await
            .expect("the dropped stop did not pass the provider");
        noted_while_the_stop_is_open(&runtime, &id).await;
        task.abort();
        let _ = task.await;
        let waited = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Some(waited) = super::stop_ticket_wait_done(&id) {
                    return waited;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the dropped ticket did not release the wait");
        assert!(
            waited < std::time::Duration::from_millis(1800),
            "the dropped ticket left the watcher on the 2s bound: {waited:?}"
        );
        let cause = cause_after_drop(&runtime, &id).await;
        assert_ne!(
            cause, "stopped: owner",
            "{id} recorded a stop that did not commit"
        );
        assert_eq!(cause, "stopped by request", "{id} {cause}");
        drop(gate);
    }

    #[cfg(unix)]
    async fn cause_after_drop(runtime: &Runtime, id: &str) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(info) = runtime.get_capsule(id).await {
                    if let Some(cause) = info.cause {
                        return cause;
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{id} did not record an end after the drop"))
    }
}
