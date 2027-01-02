//! Capsule resource bridge for stdio ↔ provider dispatch.
//!
//! The product bridge reads JSON-line requests from a Unix socket connected to
//! a microVM console, dispatches to providers, and writes responses back.
//!
//! Wire format: newline-delimited JSON matching `RequestEnvelope` / `ResponseEnvelope`
//! from `elastos-guest::runtime`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::Condvar;
use std::sync::RwLock as StdRwLock;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::access_gate::PaidLaunch;
use crate::local_http::LoopbackHttpBaseUrl;
use crate::model_budget::{AgentKey, ModelBudget, Refusal as BudgetRefusal, RunKey};
use crate::outside_services;
use crate::provider_resource::{
    build_capability_resource, ensure_generic_wallet_capability, is_opened_archive_operation,
    provider_operation_action, request_target, RequestTarget, BROWSER_INTERNET_DENIAL,
    OPENED_ARCHIVE_DENIAL, WALLET_STATUS_RESOURCE,
};
use anyhow::{Context, Result};
#[cfg(unix)]
use elastos_common::bounded_line::{
    AsyncFrameReader, AsyncRead, AsyncRuntime, AsyncWrite, CapMode, FrameInstant, FrameOutcome,
    FramePolicy, IdlePolicy, OversizePolicy,
};
use elastos_common::command_set;
use elastos_common::localhost::{
    canonical_resource_name, canonicalize_resource_uri, is_supported_resource_scheme,
    is_system_only_backend_resource, parse_local_service_uri, rooted_localhost_fs_path,
    rooted_localhost_uri, spelled_as,
};
use elastos_common::AuthorityBound;
use elastos_model_contract::{
    model_input_hash, RuntimeCreateBinding, RUNTIME_CREATE_BINDING_SCHEMA,
};
use elastos_runtime::auth::RuntimeAuditEventV1;
use elastos_runtime::capability::{Action, CapabilityManager, CapabilityToken, ResourceId};
use elastos_runtime::provider::ProviderRegistry;
use rand::RngCore;
use sha2::{Digest, Sha256};

pub(crate) mod capability_wait;
#[cfg(unix)]
use capability_wait::ask_the_door;
mod principal_file;
use capability_wait::{
    asked_beside_home, still_waits, validate_capability_request_bounds, PendingBridgeRequestGuard,
    RemoteCapabilityCancelGuard, WAIT_FOR_A_PERSON,
};
use principal_file::PrincipalFile;

const CAPABILITY_APPROVAL_POLL_MS: u64 = 100;
const MAX_RESOURCE_FRAME_BYTES: usize = 1_048_576;
/// The Runtime-owned Inspector operation an agent calls to submit a plan.
/// The Runtime answers it and it never reaches a provider.
const SUBMIT_AGENT_PLAN_OPERATION: &str = "submit_agent_plan";

/// The name a content launch binds for its program, and the pattern that
/// program asks for and is granted: a read of the bare name is the listing,
/// a read of a name under it is that file of the content.
pub const LAUNCH_CONTENT: &str = "localhost://launch/content/";
/// Every name of a launch starts so. The bridge answers each itself, at
/// once: none is put to the shell and none reaches a provider.
pub const LAUNCH_NAMES: &str = "localhost://launch/";

/// A launch name under either scheme is reserved before approval. Only exact
/// names can receive a grant.
pub(crate) fn is_launch_resource(resource: &str) -> bool {
    request_target(resource) == RequestTarget::Launch
}

const NOT_WALLET: &str = "only Home's own Wallet can show the wallet of a person";
/// The bridge's one answer where no launch binds the name for the caller.
const NO_LAUNCH: &str = "no content launch binds this name for this capsule";
pub const LAUNCH_CONTENT_PATTERN: &str = "localhost://launch/content/*";
/// The listing of a launch's content may be this long as text, no longer.
pub const LAUNCH_LISTING_MAX_BYTES: usize = 256 * 1024;
/// Where the program of a content launch writes what it makes for the
/// launch (the photo core, its playlist): names directly under this, kept
/// in the launch's memory and gone with it. The program asks for the
/// pattern, to write and to read.
pub const LAUNCH_OUTPUT: &str = "localhost://launch/output/";
pub const LAUNCH_OUTPUT_PATTERN: &str = "localhost://launch/output/*";
/// The game or the file that a viewer was opened with (`game_launch.rs`). The
/// app asks for exactly this name, to read.
pub const LAUNCH_OPENED: &str = "localhost://launch/opened";
/// The person's saved games, each named under this by the package of its game
/// and the checksum of the game. The app asks for the pattern.
pub const LAUNCH_SAVED: &str = "localhost://launch/saved/";
pub const LAUNCH_SAVED_PATTERN: &str = "localhost://launch/saved/*";
/// All of one launch's output together may be this large, no larger: each
/// name's bytes and the bytes of its contents count.
pub const LAUNCH_OUTPUT_MAX_BYTES: usize = 64 * 1024;
/// And it may hold this many names, no more.
pub const LAUNCH_OUTPUT_MAX_NAMES: usize = 16;

/// What one content launch lets its program read: the content bundle's
/// files exactly as the start's walk read them, and their listing, made
/// once. The store is not read again for either. The listing is the one
/// format the Runtime owns here: a schema name and, for each file in the
/// order of its path, `path` and `size`. And what the program writes for the
/// launch, its output, kept here and nowhere else: it goes when the launch
/// is over, with this value.
pub struct LaunchContent {
    /// Set for a paid app, which has no content and no output.
    paid: Option<PaidLaunch>,
    /// Set for a viewer, which has no content and no output either.
    viewer: Option<crate::game_launch::ViewerLaunch>,
    files: BTreeMap<String, Vec<u8>>,
    listing: Vec<u8>,
    /// What the program has written for the launch, by name.
    output: std::sync::Mutex<BTreeMap<String, Vec<u8>>>,
    /// The sha256 of a content file, by its path: made once, on the first
    /// digest asked for, and kept, so one launch hashes each file at most once.
    digests: std::sync::Mutex<HashMap<String, String>>,
    /// How many times this launch has hashed a file: a test's window onto
    /// the memo. It is not part of the product.
    #[cfg(test)]
    hashes: std::sync::atomic::AtomicUsize,
}

/// One plain name of a launch's output: letters, digits, `.`, `_` and `-`,
/// not `.` or `..`, at most 128 bytes. The writer keeps only such names, and
/// the gateway asks the Runtime for no other.
pub(crate) fn plain_output_name(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    !matches!(name, "" | "." | "..") && name.len() <= 128 && name.bytes().all(plain)
}

/// Why a write to a launch's output was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum OutputRefusal {
    /// The name is not one plain name directly under the output.
    Name,
    /// The output would be larger than a launch keeps.
    TooLarge,
}

impl LaunchContent {
    pub(crate) fn paid(paid: PaidLaunch) -> Self {
        let mut launch = Self::new(BTreeMap::new()).expect("an empty listing fits");
        launch.paid = Some(paid);
        launch
    }

    pub(crate) fn viewer(viewer: crate::game_launch::ViewerLaunch) -> Self {
        let mut launch = Self::new(BTreeMap::new()).expect("an empty listing fits");
        launch.viewer = Some(viewer);
        launch
    }

    #[cfg(all(test, unix))]
    pub(crate) fn holder(&self) -> Option<&str> {
        self.paid.as_ref().map(PaidLaunch::holder)
    }

    /// `Err` holds the listing's length when it would pass the cap.
    pub fn new(files: BTreeMap<String, Vec<u8>>) -> std::result::Result<Self, usize> {
        let entry = |(path, bytes): (&String, &Vec<u8>)| serde_json::json!({"path": path, "size": bytes.len()});
        let listed: Vec<_> = files.iter().map(entry).collect();
        let listing =
            serde_json::json!({"schema": "elastos.launch.content-listing/v1", "files": listed});
        let listing = listing.to_string().into_bytes();
        match listing.len() > LAUNCH_LISTING_MAX_BYTES {
            true => Err(listing.len()),
            false => Ok(Self {
                paid: None,
                viewer: None,
                files,
                listing,
                output: std::sync::Mutex::default(),
                digests: std::sync::Mutex::default(),
                #[cfg(test)]
                hashes: std::sync::atomic::AtomicUsize::new(0),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn paths(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    /// What a read of `name` gets: the listing for the bare name, and for a
    /// name under it the file with exactly that path. The path is looked up
    /// as text among the files the walk read; it is joined onto no folder.
    pub(crate) fn read(&self, name: &str) -> Option<Vec<u8>> {
        let name = canonicalize_resource_uri(name);
        if let Some(name) = name.strip_prefix(LAUNCH_OUTPUT) {
            let output = self.output.lock().unwrap_or_else(|it| it.into_inner());
            return output.get(name).cloned();
        }
        match name.strip_prefix(LAUNCH_CONTENT)? {
            "" => Some(self.listing.clone()),
            path => self.files.get(path).cloned(),
        }
    }

    /// The size of the content file at `path` and its sha256, as 64 lowercase
    /// hex digits, over the whole file: the bytes `read` serves, all of them.
    /// The digest is made on the first ask and kept for this launch. A name
    /// the content does not hold gets nothing.
    pub(crate) fn digest(&self, path: &str) -> Option<(usize, String)> {
        let bytes = self.files.get(path)?;
        let mut digests = self.digests.lock().unwrap_or_else(|it| it.into_inner());
        let sha256 = digests.entry(path.to_string()).or_insert_with(|| {
            #[cfg(test)]
            self.hashes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            format!("{:x}", Sha256::digest(bytes))
        });
        Some((bytes.len(), sha256.clone()))
    }

    /// Write `bytes` under `name` in the launch's output, in place of what
    /// was there. A name is one plain name directly under the output: letters,
    /// digits, `.`, `_` and `-`, not `.` or `..`, at most 128 bytes. All the
    /// output together, names and contents, stays within the byte cap, and it
    /// holds at most so many names; a write past either changes nothing.
    #[cfg(test)]
    pub(crate) fn write_for_test(
        &self,
        name: &str,
        bytes: Vec<u8>,
    ) -> std::result::Result<usize, OutputRefusal> {
        self.write(name, bytes)
    }

    fn write(&self, name: &str, bytes: Vec<u8>) -> std::result::Result<usize, OutputRefusal> {
        let name = canonicalize_resource_uri(name);
        let name = name
            .strip_prefix(LAUNCH_OUTPUT)
            .ok_or(OutputRefusal::Name)?;
        if !plain_output_name(name) {
            return Err(OutputRefusal::Name);
        }
        let mut output = self.output.lock().unwrap_or_else(|it| it.into_inner());
        let others: usize = output
            .iter()
            .filter(|(kept, _)| kept.as_str() != name)
            .map(|(kept, contents)| kept.len() + contents.len())
            .sum();
        let names = output.len() + usize::from(!output.contains_key(name));
        let bytes_after = others + name.len() + bytes.len();
        if names > LAUNCH_OUTPUT_MAX_NAMES || bytes_after > LAUNCH_OUTPUT_MAX_BYTES {
            return Err(OutputRefusal::TooLarge);
        }
        let size = bytes.len();
        output.insert(name.to_string(), bytes);
        Ok(size)
    }
}

/// The answer to a paid app's `elastos:access/proof` check: a proof that its
/// person holds the item now, signed over the app's challenge. The app names
/// nothing else, and only the app whose paid launch this is gets one.
async fn access_proof_response(
    ctx: &BridgeContext,
    request: &serde_json::Value,
) -> serde_json::Value {
    use elastos_common::access_proof::{
        MAX_ACCESS_PROOF_NONCE_BYTES as MAX, MIN_ACCESS_PROOF_NONCE_BYTES as MIN,
    };
    let paid = ctx.launch.as_ref().and_then(|launch| launch.paid.as_ref());
    let Some(paid) = paid.filter(|paid| {
        paid.is_session(&ctx.session_id)
            && ctx.session_id == ctx.capsule_id
            && !instance_has_ended(ctx)
    }) else {
        return resource_error_response("not_found", "this session has no paid launch");
    };
    let nonce = request["nonce"]
        .as_array()
        .filter(|v| (MIN..=MAX).contains(&v.len()))
        .and_then(|_| <Vec<u8> as serde::Deserialize>::deserialize(&request["nonce"]).ok());
    let Some(nonce) = nonce.filter(|v| v.iter().any(|b| *b != 0)) else {
        return resource_error_response(
            "invalid",
            "supply 16 to 64 challenge bytes with at least one nonzero byte",
        );
    };
    let Some(home) = principal_data_dir(ctx.data_dir.as_deref()) else {
        return resource_error_response("access_unavailable", "Home has no data folder");
    };
    match paid.prove(home, nonce).await {
        Ok(_) if instance_has_ended(ctx) => {
            resource_error_response("not_found", "this session has ended")
        }
        Ok(data) => serde_json::json!({"type": "ok", "data": data}),
        Err(why) => {
            let code = match crate::runtime::access_check_unavailable(&why) {
                true => "access_unavailable",
                false => "access_denied",
            };
            resource_error_response(code, &why.to_string())
        }
    }
}

/// The bridge's own answer to a launch name, for the caller whose launch this
/// is: a read gets the bytes, in the window asked for; a write to the output
/// is kept; anything else, or a caller with no launch, gets `not_found`. Its
/// caller has already held the request to the ceiling and to the token.
fn launch_response(
    launch: Option<&LaunchContent>,
    operation: &str,
    request: &serde_json::Value,
) -> serde_json::Value {
    let name = request["path"].as_str().unwrap_or_default();
    if let Some(viewer) = launch.and_then(|launch| launch.viewer.as_ref()) {
        return viewer.answer(operation, &canonicalize_resource_uri(name), request);
    }
    let Some(launch) = launch.filter(|it| it.paid.is_none()) else {
        return resource_error_response("not_found", NO_LAUNCH);
    };
    if matches!(operation, "load" | "keep") || canonicalize_resource_uri(name) == LAUNCH_OPENED {
        return resource_error_response("not_found", NO_LAUNCH);
    }
    // A digest names one file of the content, whole: `offset` and `length`
    // are no part of it, and neither the listing nor the output has one.
    if operation == "digest" {
        let canonical = canonicalize_resource_uri(name);
        let held = canonical
            .strip_prefix(LAUNCH_CONTENT)
            .filter(|path| !path.is_empty());
        return match held.and_then(|path| launch.digest(path)) {
            Some((size, sha256)) => provider_ok_result(serde_json::json!({
                "path": name, "size": size, "algorithm": "sha256", "sha256": sha256
            })),
            None => resource_error_response("not_found", NO_LAUNCH),
        };
    }
    if operation == "write" {
        let bytes = match request_content_bytes(request) {
            Ok(bytes) => bytes,
            Err(message) => return resource_error_response("invalid_content", &message),
        };
        return match launch.write(name, bytes) {
            Ok(size) => provider_ok_result(serde_json::json!({"size": size})),
            Err(OutputRefusal::Name) => resource_error_response(
                "invalid_name",
                "a launch's output is one plain name directly under it",
            ),
            Err(OutputRefusal::TooLarge) => resource_error_response(
                "output_too_large",
                "a launch's output may hold 64 KiB in all, names included, and 16 names",
            ),
        };
    }
    if request
        .get("ranged")
        .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
        || request.get("if_revision").is_some_and(|v| !v.is_null())
    {
        return resource_error_response("invalid", "launch reads use max_bytes");
    }
    let Some(bytes) = launch.read(name) else {
        return resource_error_response("not_found", NO_LAUNCH);
    };
    let window = |key: &str| request.get(key).and_then(|value| value.as_u64());
    let bytes = apply_read_window(bytes, window("offset"), window("length"));
    let binary = request
        .get("check_revision")
        .and_then(|value| value.as_bool())
        == Some(true);
    provider_ok_result(serde_json::json!({
        "content": read_content_value(&bytes, binary),
        "size": bytes.len()
    }))
}

/// A bridge principal: who a capsule runs for, after verification.
///
/// The seal is the private field plus the `pub(crate)` constructors: a
/// `BridgePrincipal` comes from a verified grant, an agent admission
/// or the fixed human id of an isolated preview, and
/// no string constructor, `From`, `Deref`, `Default`, `FromStr`, `Serialize`
/// or `Deserialize` exists. Reading the id (`principal_str`) gives no
/// authority. The guarantee ends at the two named conversion sites that hand
/// a `String` to `BridgeContext::principal_id` (supervisor.rs and runtime.rs),
/// and inside the witness modules' single pinned construction literals.
///
/// Its parts: the id, the session and grant a person opened the app with, and
/// the public identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgePrincipal(String, Option<(String, String)>, Option<String>);

impl BridgePrincipal {
    pub(crate) const DEV_ID: &'static str = "person:local:capsule-dev";

    pub(crate) fn for_ephemeral_dev() -> Self {
        Self(Self::DEV_ID.into(), None, None)
    }

    pub(crate) fn from_grant(
        grant: &crate::api::gateway::VerifiedLaunchGrant,
        session: &str,
        grant_id: &str,
    ) -> Self {
        Self(
            grant.principal_id().to_string(),
            Some((session.into(), grant_id.into())),
            grant.principal_did().map(ToString::to_string),
        )
    }

    // Only the verified launch supplies this binding. A new grant for the same person
    // cannot keep the previous guest's files alive.
    pub(crate) fn guest_session_active(&self, auth: &Path) -> bool {
        let now = crate::auth::now_ts();
        now != 0
            && self.1.as_ref().is_some_and(|(session, id)| {
                crate::auth::load_active_session_grant(auth, session, now)
                    .is_ok_and(|g| g.grant_id == *id && self.same_id(&g.principal_id))
            })
    }

    /// The sign-in that opened this app: its session and its grant.
    pub(crate) fn sign_in(&self) -> Option<(String, String)> {
        self.1.clone()
    }

    pub(crate) fn from_admission(actor: &crate::agent_admission::AdmittedActor) -> Self {
        let (id, did) = actor.identity();
        Self(id.to_string(), None, Some(did.to_string()))
    }

    /// A guest on a Home that its operator runs for visitors. On an ordinary
    /// Home a guest is somebody the owner let in, and keeps what they save.
    pub(crate) fn visitor(&self, home: &Path) -> anyhow::Result<bool> {
        Self::visitor_id(home, &self.0)
    }
    pub(crate) fn visitor_id(home: &Path, id: &str) -> anyhow::Result<bool> {
        let dir = crate::api::gateway::home_launch_auth_data_dir(home);
        Ok(crate::host_trust::hosts_visitors(&dir) && Self::foreign_id(home, id)?)
    }
    pub(crate) fn foreign_id(home: &Path, id: &str) -> anyhow::Result<bool> {
        let dir = crate::api::gateway::home_launch_auth_data_dir(home);
        match crate::auth::stored_principal_record(&dir, id)? {
            Some(p) => Ok(p.kind == crate::auth::PrincipalKind::Human
                && p.role == crate::auth::RuntimePrincipalRole::Guest),
            None if id.starts_with("device:") => Ok(false),
            None => anyhow::bail!(say!("server.guest_identity_is_unavailable")),
        }
    }

    pub(crate) fn principal_str(&self) -> &str {
        &self.0
    }

    /// Share the same per-person launch turn without exposing the principal id.
    pub(crate) fn turn_key(&self) -> [u8; 32] {
        Self::turn_key_for_id(&self.0)
    }

    pub(crate) fn turn_key_for_id(id: &str) -> [u8; 32] {
        Sha256::digest(id.as_bytes()).into()
    }

    /// Compare an id the Runtime already stored. This does not hand the id out.
    pub(crate) fn same_person(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    pub(crate) fn same_id(&self, id: &str) -> bool {
        self.0 == id
    }

    pub(crate) fn public_did(&self) -> Option<String> {
        self.2.clone()
    }

    pub(crate) fn into_bridge_principal_string(self) -> String {
        self.0
    }

    #[cfg(all(test, unix))]
    pub(crate) fn for_test_with_did(id: &str, did: &str) -> Self {
        Self(id.into(), None, Some(did.into()))
    }

    #[cfg(all(test, unix, not(elastos_unsupported_os_check)))]
    pub(crate) fn for_test_signed_in(id: &str, session: &str, grant: &str) -> Self {
        Self(id.into(), Some((session.into(), grant.into())), None)
    }

    #[cfg(test)]
    pub(crate) fn for_test(id: &str) -> Self {
        Self(id.to_string(), None, None)
    }
}

/// One activation's stop request, shared by its end and the bridge's wait
/// loop (M1-R A10-R). `requested` is set after that caller's provider stop
/// succeeds. `cancelled` is set when the wait leaves because of that flag.
#[derive(Default)]
pub struct ActivationStopFlag {
    pub(crate) guest: Option<Arc<crate::enclave::bridge::Guest>>,
    pub requested: std::sync::atomic::AtomicBool,
    pub cancelled: std::sync::atomic::AtomicBool,
    /// The app's name, when it came with this Home's own release. An app from a
    /// bundle that somebody published has none here, whatever it is called.
    pub(crate) release_app: Option<String>,
    /// The app of a signed bundle, by its publisher and its name.
    pub(crate) bundle_app: Option<crate::app_data::AppData>,
    /// The model runs it has open. They end with it.
    pub(crate) model_runs: Arc<crate::model_runs::ModelRuns>,
}

/// Resources needed by the bridge to handle requests.
#[derive(Clone)]
pub struct BridgeContext {
    pub provider_registry: Arc<ProviderRegistry>,
    pub capability_manager: Arc<CapabilityManager>,
    pub pending_store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    /// Capsule identity for token minting (session ID or capsule name)
    pub capsule_id: String,
    /// The Runtime session this activation runs in: the component activation
    /// id the Runtime's hostcall supplies, never the Bus identity field a
    /// guest sees.
    pub session_id: String,
    /// Runtime principal used to resolve capsule-facing `Users/self` aliases.
    pub principal_id: Option<String>,
    /// The public identity of whoever this app runs for. Its requests and
    /// grants are bound to it.
    pub principal_did: Option<String>,
    /// Manifest-declared resource ceilings for capsule-requestable authority:
    /// each a resource pattern and, for a manifest with asks, its actions.
    pub manifest_capabilities: Vec<AuthorityBound>,
    /// Runtime data directory used by protected principal-root storage helpers.
    pub data_dir: Option<PathBuf>,
    /// The content this capsule was launched with, when it is the program of
    /// a content launch that is still running. Nothing else has one.
    pub launch: Option<Arc<LaunchContent>>,
    /// Model-token ceiling admission recorded for this capsule. `None` is not
    /// an admitted agent, and the model rule does not apply.
    pub model_token_ceiling: Option<u64>,
    pub(crate) model_budget: Option<ModelDispatchBudget>,
    /// The stop requested for this activation, if any (M1-R A10-R). The wait
    /// loop reads it, so a guest held in a capability wait leaves at once
    /// instead of waiting out the shell's polls; it records that it left for
    /// the stop, and the activation's own end then denies the request.
    pub stop: Option<Arc<ActivationStopFlag>>,
    /// Home's grant projection, shared with capability listing and retirement.
    pub host_state: Option<Arc<elastos_compute::providers::HostState>>,
    /// The Runtime book this activation's plan steps decide against. `None`
    /// is an unbound dispatch, and an unbound dispatch is refused.
    pub(crate) plan_book: Option<Arc<std::sync::Mutex<crate::runtime::PlanBook>>>,
}

/// The admitted context that submitted a plan stays available until its one
/// claim. A process restart loses it and safely refuses an approved record.
/// It outlives the call that made it, so it does not keep Home's providers:
/// Home ends only when nobody does.
struct AgentPlanDispatchAuthority {
    owner_id: String,
    /// With no providers in it. The claim adds those of `registry`.
    context: BridgeContext,
    registry: Weak<ProviderRegistry>,
    scheme: String,
    operation: String,
    body_hash: Vec<u8>,
    /// What Home sends in place of the step, with everything in it that the
    /// earlier steps of the plan found. `None` sends the step as it stands.
    sent: Option<serde_json::Value>,
}

static AGENT_PLAN_DISPATCH_AUTHORITIES: OnceLock<
    Mutex<HashMap<String, AgentPlanDispatchAuthority>>,
> = OnceLock::new();

#[cfg(test)]
type AgentPlanOneUseTokens = Mutex<HashMap<String, (Arc<CapabilityManager>, CapabilityToken)>>;

#[cfg(test)]
static AGENT_PLAN_ONE_USE_TOKENS: OnceLock<AgentPlanOneUseTokens> = OnceLock::new();

#[cfg(unix)]
#[cfg(test)]
pub(crate) async fn own_root_token_replay_refused_for_test(request_id: &str) -> bool {
    let token = AGENT_PLAN_ONE_USE_TOKENS
        .get()
        .and_then(|tokens| tokens.lock().unwrap().remove(request_id));
    let Some((manager, token)) = token else {
        return false;
    };
    token.constraints().max_uses() == Some(1)
        && manager
            .validate_for_principal(
                &token,
                token.capsule(),
                token.principal_did(),
                token.action(),
                token.resource(),
                None,
            )
            .await
            .is_err()
}

/// The one-use grant was not counted. A later revoke of a refused effect
/// still leaves no successful use of that token.
#[cfg(unix)]
#[cfg(test)]
pub(crate) async fn own_root_token_is_unused_for_test(request_id: &str) -> bool {
    let held = AGENT_PLAN_ONE_USE_TOKENS
        .get()
        .and_then(|tokens| tokens.lock().unwrap().get(request_id).cloned());
    let Some((manager, token)) = held else {
        return false;
    };
    let token_id = token.id().to_string();
    !manager.audit_log().recent_events(400).iter().any(|event| {
        matches!(
            event,
            elastos_runtime::primitives::audit::AuditEvent::CapabilityUse {
                token_id: id,
                success: true,
                ..
            } if id == &token_id
        )
    })
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) async fn own_root_token_revoked_for_test(request_id: &str) -> bool {
    let held = AGENT_PLAN_ONE_USE_TOKENS
        .get()
        .and_then(|tokens| tokens.lock().unwrap().get(request_id).cloned());
    let Some((manager, token)) = held else {
        return false;
    };
    matches!(
        manager
            .validate_for_principal(
                &token,
                token.capsule(),
                token.principal_did(),
                token.action(),
                token.resource(),
                None,
            )
            .await,
        Err(elastos_runtime::capability::manager::ValidationError::TokenRevoked)
    )
}

fn plan_authorities() -> &'static Mutex<HashMap<String, AgentPlanDispatchAuthority>> {
    AGENT_PLAN_DISPATCH_AUTHORITIES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn retain_agent_plan_dispatch_authority(
    request_id: &str,
    owner_id: &str,
    context: &BridgeContext,
    step: &serde_json::Value,
) -> Result<()> {
    let body_hash = Sha256::digest(serde_json::to_vec(&step["request"])?).to_vec();
    let registry = Arc::downgrade(&context.provider_registry);
    let mut context = context.clone();
    context.provider_registry = Arc::default();
    let mut authorities = plan_authorities()
        .lock()
        .map_err(|_| anyhow::anyhow!("agent plan authority lock is poisoned"))?;
    authorities.insert(
        request_id.to_string(),
        AgentPlanDispatchAuthority {
            owner_id: owner_id.to_string(),
            context,
            registry,
            scheme: step["scheme"].as_str().unwrap_or_default().to_string(),
            operation: step["operation"].as_str().unwrap_or_default().to_string(),
            body_hash,
            sent: None,
        },
    );
    Ok(())
}

/// Notes what the approved step becomes, worked out by Home from the step and
/// from what the earlier steps of its plan found.
pub(crate) fn fill_in_agent_plan_step(request_id: &str, sent: serde_json::Value) {
    if let Ok(mut authorities) = plan_authorities().lock() {
        if let Some(held) = authorities.get_mut(request_id) {
            held.sent = Some(sent);
        }
    }
}

/// What the retained hostcall context can see for this step. A row uses it
/// to tell a missing book from a closed instance. Anything other than `open`
/// names the two books.
#[cfg(all(test, unix))]
pub(crate) fn retained_plan_instance_is_open(
    request_id: &str,
    session_id: &str,
    agent_id: &str,
    runtime_book: &Arc<std::sync::Mutex<crate::runtime::PlanBook>>,
) -> String {
    let Ok(authorities) = plan_authorities().lock() else {
        return "poison".to_string();
    };
    let Some(held) = authorities.get(request_id) else {
        return "no authority".to_string();
    };
    let principal = held.context.principal_id.as_deref().unwrap_or("");
    let Some(book) = held.context.plan_book.as_ref() else {
        return format!(
            "no book capsule={} session={} principal={principal}",
            held.context.capsule_id, held.context.session_id
        );
    };
    if crate::runtime::Runtime::plan_instance_is_open(book, session_id, agent_id) {
        return "open".to_string();
    }
    format!(
        "closed same_arc={} runtime_open={} runtime_book={} retained_book={} capsule={} ctx_session={} principal={principal}",
        Arc::ptr_eq(book, runtime_book),
        crate::runtime::Runtime::plan_instance_is_open(runtime_book, session_id, agent_id),
        crate::runtime::Runtime::plan_book_view(runtime_book, session_id),
        crate::runtime::Runtime::plan_book_view(book, session_id),
        held.context.capsule_id,
        held.context.session_id
    )
}

pub(crate) fn forget_agent_plan_dispatch_authority(data_dir: Option<&Path>, capsule_id: &str) {
    if let Ok(mut authorities) = plan_authorities().lock() {
        authorities.retain(|_, held| {
            if held.context.capsule_id != capsule_id {
                return true;
            }
            match (data_dir, held.context.data_dir.as_deref()) {
                (Some(dir), Some(held_dir)) => held_dir != dir,
                _ => true,
            }
        });
    }
}

pub(crate) fn forget_one_agent_plan_authority(request_id: &str) {
    if let Ok(mut authorities) = plan_authorities().lock() {
        authorities.remove(request_id);
    }
}

/// Drop authorities for plans that are no longer open on this Home.
pub(crate) fn drop_closed_plan_authorities(data_dir: &Path, open_ids: &[&str]) {
    if let Ok(mut authorities) = plan_authorities().lock() {
        authorities.retain(|id, held| {
            let Some(held_dir) = held.context.data_dir.as_deref() else {
                return true;
            };
            held_dir != data_dir || open_ids.contains(&id.as_str())
        });
    }
}

#[cfg(test)]
pub(crate) fn agent_plan_authority_is_held(request_id: &str) -> bool {
    plan_authorities()
        .lock()
        .map(|authorities| authorities.contains_key(request_id))
        .unwrap_or(false)
}

/// How many guests on one Home may sit in the host waiting for a plan
/// decision at once. A third Start on that Home is refused while two waits
/// are held. Another Home counts its own waits.
pub(crate) const MAX_CONCURRENT_PLAN_WAITS: usize = 2;
/// One park of the status read. The guest repeats it until the plan's own
/// 300s life, measured from `created_at`, runs out.
pub(crate) const PLAN_PARK_SECS: u64 = 30;
pub(crate) const PLAN_WAIT_FULL: &str = "too many agents are waiting for a plan decision";

/// One Home's parked plan waits: how many waits are held and how many
/// notifies this Home has seen. The state and its notification are
/// per Home, so a notify for another Home cannot wake this one.
struct HomePlanWaitState {
    held: usize,
    generation: u64,
}

struct HomePlanWait {
    state: Mutex<HomePlanWaitState>,
    notify: tokio::sync::Notify,
}

/// Live plan waits per Home. Entries hold `Weak` refs, so a Home with no
/// parked wait leaves no entry behind. A notify that outlives the last
/// permit can still leave a dead entry; every acquire prunes dead entries,
/// so a long Runtime that served many Homes keeps none. The map lock is
/// never held while a `HomePlanWait` state lock is taken.
static PLAN_WAITS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Weak<HomePlanWait>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, PartialEq, Eq, Hash)]
struct PlanUseKey {
    data_dir: PathBuf,
    capsule_id: String,
}

static PLAN_ONE_USE: OnceLock<
    Mutex<HashMap<PlanUseKey, Vec<elastos_runtime::capability::token::TokenId>>>,
> = OnceLock::new();

fn plan_one_use(
) -> &'static Mutex<HashMap<PlanUseKey, Vec<elastos_runtime::capability::token::TokenId>>> {
    PLAN_ONE_USE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn plan_waits() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Weak<HomePlanWait>>> {
    PLAN_WAITS.lock().unwrap_or_else(|err| err.into_inner())
}

pub(crate) fn plan_waits_block_another_start(home: &Path) -> bool {
    let key = crate::auth_state_files::home_key(home);
    let wait = {
        let map = plan_waits();
        map.get(&key).and_then(|weak| weak.upgrade())
    };
    let Some(wait) = wait else {
        return false;
    };
    let state = wait.state.lock().unwrap_or_else(|err| err.into_inner());
    state.held >= MAX_CONCURRENT_PLAN_WAITS
}

/// Wake the parked plan waits of one Home. `None` wakes every Home's waits,
/// for a caller that cannot name its Home.
pub(crate) fn notify_plan_waiters(home: Option<&Path>) {
    match home {
        Some(home) => {
            let key = crate::auth_state_files::home_key(home);
            let wait = {
                let map = plan_waits();
                map.get(&key).and_then(|weak| weak.upgrade())
            };
            if let Some(wait) = wait {
                wake_plan_wait(&wait);
            }
        }
        None => {
            let waits: Vec<Arc<HomePlanWait>> = {
                let map = plan_waits();
                map.values().filter_map(|weak| weak.upgrade()).collect()
            };
            for wait in &waits {
                wake_plan_wait(wait);
            }
        }
    }
}

fn wake_plan_wait(wait: &Arc<HomePlanWait>) {
    {
        let mut state = wait.state.lock().unwrap_or_else(|err| err.into_inner());
        state.generation = state.generation.wrapping_add(1);
    }
    wait.notify.notify_waiters();
}

struct PlanWaitPermit {
    key: PathBuf,
    wait: Arc<HomePlanWait>,
}

impl Drop for PlanWaitPermit {
    fn drop(&mut self) {
        {
            let mut state = self
                .wait
                .state
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            state.held = state.held.saturating_sub(1);
        }
        let mut map = plan_waits();
        // Holding the table lock keeps a concurrent try_acquire_plan_wait
        // from upgrading the entry while this drop decides. The wait Arc is
        // still alive here, so its strong count is at least one: a count of
        // one means this permit holds the last strong reference and the entry
        // dies with this drop.
        if map.contains_key(&self.key) && Arc::strong_count(&self.wait) == 1 {
            map.remove(&self.key);
        }
    }
}

fn try_acquire_plan_wait(home: &Path) -> Option<PlanWaitPermit> {
    let key = crate::auth_state_files::home_key(home);
    let wait = {
        let mut map = plan_waits();
        // A notify that outlives the last permit defers that entry's
        // removal, so the table can hold dead entries. Prune them here,
        // under the table lock, or a long Runtime that served many Homes
        // keeps one dead entry per Home until that same Home re-acquires.
        map.retain(|_, weak| weak.strong_count() > 0);
        match map.get(&key).and_then(|weak| weak.upgrade()) {
            Some(wait) => wait,
            None => {
                let wait = Arc::new(HomePlanWait {
                    state: Mutex::new(HomePlanWaitState {
                        held: 0,
                        generation: 0,
                    }),
                    notify: tokio::sync::Notify::new(),
                });
                map.insert(key.clone(), Arc::downgrade(&wait));
                wait
            }
        }
    };
    {
        let mut state = wait.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.held >= MAX_CONCURRENT_PLAN_WAITS {
            return None;
        }
        state.held += 1;
    }
    Some(PlanWaitPermit { key, wait })
}

#[cfg(test)]
pub(crate) struct PlanWaitHold {
    _permit: PlanWaitPermit,
}

#[cfg(test)]
pub(crate) fn hold_plan_wait_for_test(home: &Path) -> Option<PlanWaitHold> {
    try_acquire_plan_wait(home).map(|permit| PlanWaitHold { _permit: permit })
}

#[cfg(test)]
fn plan_park_waiting_homes() -> &'static Mutex<HashMap<PathBuf, usize>> {
    static WAITING: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    WAITING.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
static PLAN_PARK_WAITING_CV: Condvar = Condvar::new();

/// Wait until the park loop is inside its condition wait for this Home. The
/// limit only bounds a hang; the wait ends on the park itself.
#[cfg(all(test, unix))]
pub(crate) fn wait_for_plan_park(home: &Path, limit: Duration) -> bool {
    let key = crate::auth_state_files::home_key(home);
    let deadline = Instant::now() + limit;
    let mut homes = plan_park_waiting_homes()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    while homes.get(&key).copied().unwrap_or(0) == 0 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        homes = PLAN_PARK_WAITING_CV
            .wait_timeout(homes, remaining)
            .unwrap_or_else(|err| err.into_inner())
            .0;
    }
    true
}

#[cfg(test)]
fn set_plan_park_waiting(home: &Path, waiting: bool) {
    let key = crate::auth_state_files::home_key(home);
    let mut homes = plan_park_waiting_homes()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if waiting {
        *homes.entry(key).or_insert(0) += 1;
        PLAN_PARK_WAITING_CV.notify_all();
        return;
    }
    let left = homes.get(&key).copied().unwrap_or(0).saturating_sub(1);
    if left == 0 {
        homes.remove(&key);
    } else {
        homes.insert(key, left);
    }
}

fn plan_park_limit(data_dir: &Path) -> Duration {
    #[cfg(not(test))]
    let _ = data_dir;
    #[cfg(test)]
    if let Some(ms) = crate::api::gateway::seams::plan_park_ms(data_dir) {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(PLAN_PARK_SECS)
}

#[cfg(test)]
pub(crate) fn plan_one_use_count(data_dir: &Path, capsule_id: &str) -> usize {
    let key = PlanUseKey {
        data_dir: data_dir.to_path_buf(),
        capsule_id: capsule_id.to_string(),
    };
    plan_one_use()
        .lock()
        .ok()
        .and_then(|tokens| tokens.get(&key).map(|ids| ids.len()))
        .unwrap_or(0)
}

#[cfg(test)]
fn note_plan_one_use(data_dir: &Path, capsule_id: &str, token: &CapabilityToken) {
    let key = PlanUseKey {
        data_dir: data_dir.to_path_buf(),
        capsule_id: capsule_id.to_string(),
    };
    if let Ok(mut tokens) = plan_one_use().lock() {
        tokens.entry(key).or_default().push(*token.id());
    }
}

/// The instance end revokes the one-use token minted for a plan step on this
/// Home. A token whose effect has already run stays recorded; this only
/// stops a later use. Another Home's token for the same capsule id stays.
pub(crate) async fn revoke_plan_one_use_tokens(
    manager: &CapabilityManager,
    data_dir: &Path,
    capsule_id: &str,
) {
    let key = PlanUseKey {
        data_dir: data_dir.to_path_buf(),
        capsule_id: capsule_id.to_string(),
    };
    let ids = plan_one_use()
        .lock()
        .ok()
        .and_then(|mut tokens| tokens.remove(&key))
        .unwrap_or_default();
    for id in ids {
        let _ = manager.revoke(id, "instance ended").await;
    }
}

fn instance_has_ended(ctx: &BridgeContext) -> bool {
    ctx.stop
        .as_ref()
        .is_some_and(|flag| flag.requested.load(Ordering::Acquire))
}

/// The call in `dispatch`. The bridge adds its own `op` to a request. Any
/// other field that is not part of a message refuses it, a sender among them.
fn app_message_call(
    dispatch: &ResourceInvokeDispatch,
) -> Option<crate::collaboration_direct_messages::app_inbox::AppCall> {
    use crate::collaboration_direct_messages::app_inbox::AppCall;
    let mut request = dispatch.request.clone();
    request.as_object_mut()?.remove("op");
    match dispatch.operation.as_str() {
        "send" => serde_json::from_value(request).ok().map(AppCall::Send),
        "next_event" => serde_json::from_value(request).ok().map(AppCall::NextEvent),
        "look_up" => one_message(&request).map(AppCall::LookUp),
        "shown" => one_message(&request).map(AppCall::Shown),
        _ => None,
    }
}

fn one_message(request: &serde_json::Value) -> Option<String> {
    let id = request["message_id"].as_str().filter(|id| id.len() <= 128);
    id.filter(|_| request.as_object().is_some_and(|it| it.len() == 1))
        .map(str::to_owned)
}

/// An app waits while its person chooses a contact. One question at a time: the
/// answer is kept for the app, not for the question.
struct Choosing(String);

static CHOOSING: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

impl Choosing {
    fn begin(launch: &str) -> Option<Self> {
        let mut all = CHOOSING.lock().unwrap_or_else(|error| error.into_inner());
        all.insert(launch.to_owned())
            .then(|| Self(launch.to_owned()))
    }
}

impl Drop for Choosing {
    fn drop(&mut self) {
        let mut all = CHOOSING.lock().unwrap_or_else(|error| error.into_inner());
        all.remove(&self.0);
    }
}

/// Whether this app names a right that needs a person: one to messages, or the
/// one to ask an app of a contact. Only such an app may ask about people.
fn is_about_people(ctx: &BridgeContext) -> bool {
    use crate::principal_did::{
        connection_right, ConnectionRight, MESSAGING_NEXT_EVENT, MESSAGING_SEND,
    };
    let asks_people = |bound: &AuthorityBound| {
        let right = connection_right(&bound.resource);
        matches!(right, Some(ConnectionRight::Ask(_)))
            && bound.allows_action(&Action::Message.to_string())
    };
    if ctx.manifest_capabilities.iter().any(asks_people) {
        return true;
    }
    let auth_dir = principal_data_dir(ctx.data_dir.as_deref());
    [MESSAGING_SEND, MESSAGING_NEXT_EVENT].iter().any(|right| {
        manifest_allows_resource(
            &ctx.manifest_capabilities,
            right,
            &Action::Message.to_string(),
            ctx.principal_id.as_deref(),
            auth_dir.as_deref(),
        )
    })
}

/// The person of a conversation that this app had before.
async fn person_again(ctx: &BridgeContext, request: &serde_json::Value) -> serde_json::Value {
    use crate::collaboration_direct_messages::app_inbox::AppCall;
    if !is_about_people(ctx) {
        return resource_error_response("denied", NOT_ABOUT_PEOPLE);
    }
    let conversation = request["conversation"].as_str().unwrap_or_default();
    let call = AppCall::Again(conversation.chars().take(128).collect());
    let result = answer_message_call(ctx, Some(call)).await;
    serde_json::json!({ "type": "resource_result", "result": result })
}

/// Whether a grant for this would answer the question whom the app means, and
/// no other one. A pattern over more is refused by its own rule.
fn is_only_the_choice(resource: &str) -> bool {
    use crate::principal_did::{covers, MESSAGING_CHOOSE, MESSAGING_SEND};
    covers(resource, MESSAGING_CHOOSE) && !covers(resource, MESSAGING_SEND)
}

const NOT_ABOUT_PEOPLE: &str =
    "this app names no right to write to people or to ask them, so it cannot ask for a person";
const ASKED_ANOTHER_WAY: &str = "an app asks for a person with people.choose, and gets no right";

/// A call of an app about messages.
async fn answer_message_call(
    ctx: &BridgeContext,
    call: Option<crate::collaboration_direct_messages::app_inbox::AppCall>,
) -> serde_json::Value {
    let Some(call) = call else {
        return serde_json::json!({
            "status": "error", "code": "rejected", "message": "the message is not complete",
        });
    };
    #[cfg(unix)]
    {
        use crate::api::home_door::HomeCall;
        ask_the_door(ctx, HomeCall::Message(call)).await
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, call);
        serde_json::json!({
            "status": "error", "code": "unavailable",
            "message": "messages are not available on this system",
        })
    }
}

/// The scheme of a dispatch of `elastos:commands`. No resource name has it.
const COMMANDS: &str = "commands";

/// A command of `elastos:commands`, for the person this app runs for. The body
/// cannot name a sender.
async fn answer_command_call(
    ctx: &BridgeContext,
    dispatch: &ResourceInvokeDispatch,
) -> serde_json::Value {
    let command = dispatch.request["command"].clone();
    let command = serde_json::from_value::<command_set::Command>(command)
        .ok()
        .filter(|command| command.verb() == dispatch.operation);
    let reach = command_set::Reach::named(&dispatch.resource);
    let Some((reach, command)) = reach.zip(command) else {
        return serde_json::json!({
            "status": "error", "code": "rejected", "message": "the command is not complete",
        });
    };
    answer_people_call(ctx, reach, PeopleAsk::Command(command)).await
}

/// One frame, or a wait for one. It is no invoke: Home checks the right again
/// and records nothing, because there are many each second. The command that
/// opened the session is on record.
async fn media_response(ctx: &BridgeContext, request: &serde_json::Value) -> serde_json::Value {
    let uri = request["uri"].as_str().unwrap_or_default();
    let call = serde_json::from_value(request["call"].clone()).ok();
    let Some((reach, call)) = command_set::Reach::named(uri).zip(call) else {
        return resource_error_response("rejected", "the frame is not complete");
    };
    let auth_dir = principal_data_dir(ctx.data_dir.as_deref());
    let declared = manifest_allows_resource(
        &ctx.manifest_capabilities,
        uri,
        &Action::Message.to_string(),
        ctx.principal_id.as_deref(),
        auth_dir.as_deref(),
    );
    let visits = ctx.stop.as_ref().is_some_and(|stop| stop.guest.is_some());
    let token = crate::app_grant_id::grant_behind(request["token"].as_str().unwrap_or_default());
    let held = async || match &token {
        Ok(token) if declared && !visits => {
            token.action() == Action::Message
                && token.resource().as_str() == uri
                && ctx
                    .capability_manager
                    .can_still_validate_for_principal(
                        token,
                        &ctx.capsule_id,
                        ctx.principal_did.as_deref(),
                    )
                    .await
        }
        _ => false,
    };
    let refused = || resource_error_response("capability_denied", "Capability validation failed");
    if !held().await {
        return refused();
    }
    let result = answer_people_call(ctx, reach, PeopleAsk::Media(call)).await;
    // The answer can come after a wait, and the right can be gone by then.
    if !held().await {
        return refused();
    }
    serde_json::json!({"type": "resource_result", "result": result})
}

enum PeopleAsk {
    Command(command_set::Command),
    Media(command_set::MediaCall),
}

async fn answer_people_call(
    ctx: &BridgeContext,
    reach: command_set::Reach,
    asked: PeopleAsk,
) -> serde_json::Value {
    #[cfg(unix)]
    {
        use crate::api::home_door::HomeCall;
        use crate::collaboration_direct_messages::commands;
        let asked = match asked {
            PeopleAsk::Command(command) => commands::Asked::Command(command),
            PeopleAsk::Media(call) => commands::Asked::Media(call),
        };
        let call = commands::CommandCall { reach, asked };
        ask_the_door(ctx, HomeCall::Commands(call)).await
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, reach, asked);
        serde_json::json!({
            "status": "error", "code": "carrier-offline",
            "message": "this is not available on this system",
        })
    }
}

/// A question to an app of a contact, or the answer to one.
async fn answer_connection_call(
    ctx: &BridgeContext,
    dispatch: &ResourceInvokeDispatch,
) -> serde_json::Value {
    let refused = |code: &str, message: &str| serde_json::json!({"status": "error", "code": code, "message": message});
    let mut body = dispatch.request.clone();
    if let Some(body) = body.as_object_mut() {
        body.remove("op");
    }
    let call = serde_json::json!({ dispatch.operation.as_str(): body });
    let Ok(call) = serde_json::from_value(call) else {
        return refused("invalid", "this call is not complete");
    };
    #[cfg(unix)]
    {
        use crate::api::home_door::HomeCall;
        let answer = ask_the_door(ctx, HomeCall::Connection(call)).await;
        // An app that goes on hears that this one call ended.
        match answer["code"] == "stopped" {
            true => refused("unavailable", "this call has ended"),
            false => answer,
        }
    }
    #[cfg(not(unix))]
    {
        let _: (
            &BridgeContext,
            crate::collaboration_direct_messages::app_calls::ConnectionCall,
        ) = (ctx, call);
        refused("unavailable", "this is not available on this system")
    }
}

/// The right that an app asks for with `elastos://<service>:<number>`: the same
/// service for the person who has the number now. From here on the request, the
/// question in Inbox and the grant name that person, so a number that is passed
/// on takes no right along. `Ok(None)`: this is no such request, or one that the
/// manifest does not cover, and goes on as it is.
async fn person_asked_by_number(
    ctx: &BridgeContext,
    asked: &str,
    action: Action,
) -> Result<Option<String>, serde_json::Value> {
    let by_number = command_set::by_number(asked).filter(|_| command_set::is_on());
    let Some((service, number)) = by_number else {
        return Ok(None);
    };
    let anybody = format!("elastos://{}:*", service.name());
    let mut declared = ctx.manifest_capabilities.iter();
    if !declared.any(|bound| bound.resource == anybody) {
        return Ok(None);
    }
    // What nobody can be asked for is not looked up either.
    let denied = |why: &str| Err(resource_error_response("denied", why));
    if ctx.stop.as_ref().is_some_and(|stop| stop.guest.is_some()) {
        return denied("a visitor reaches nobody by a number");
    }
    let whom = command_set::Whom::Me;
    let like_it = command_set::Reach { service, whom }.uri();
    let agents = ctx.principal_id.as_deref();
    let why = crate::principal_did::why_an_agent_cannot_ask(agents, &like_it).or_else(|| {
        crate::principal_did::why_it_cannot_ask(&like_it, action, ctx.principal_did.as_deref())
    });
    if let Some(why) = why {
        return denied(why);
    }
    #[cfg(unix)]
    {
        use crate::api::home_door::HomeCall;
        use crate::collaboration_direct_messages::commands;
        let number = number.to_string();
        let call = commands::NumberCall { service, number };
        let answer = ask_the_door(ctx, HomeCall::Number(call)).await;
        if answer["status"] != "ok" {
            let word = |field: &str| answer[field].as_str().unwrap_or("denied");
            return Err(resource_error_response(word("code"), word("message")));
        }
        let right = command_set::held_after(asked, answer["data"].as_str());
        right.map(Some).ok_or_else(|| {
            resource_error_response("unreachable", "the number could not be looked up now")
        })
    }
    #[cfg(not(unix))]
    {
        let _ = number;
        denied("this is not available on this system")
    }
}

/// Whether this app has `name` from the moment it opens, because it is Home's
/// own and of this release. Opening such an app is the person's yes.
fn is_its_own_name(ctx: &BridgeContext, name: &str) -> bool {
    ctx.stop
        .as_ref()
        .and_then(|stop| stop.release_app.as_deref())
        .is_some_and(|app| {
            let its_own = crate::provider_resource::rights_of_home_app(app);
            its_own.iter().any(|own| own == name)
        })
}

/// A call of one of Home's own apps to Home itself. The process that runs apps
/// has no contacts and keeps nobody's choices, so Home answers.
async fn answer_home_app_call(
    ctx: &BridgeContext,
    dispatch: &ResourceInvokeDispatch,
) -> serde_json::Value {
    let unavailable = |code: &str, message: &str| serde_json::json!({"status": "error", "code": code, "message": message});
    let shares = dispatch.scheme == "services";
    let name = match shares {
        true => crate::provider_resource::SHARING_OFFERS,
        false => crate::provider_resource::SYSTEM_HOME,
    };
    if !is_its_own_name(ctx, name) {
        return unavailable("denied", ONLY_HOMES_OWN_APP);
    }
    #[cfg(unix)]
    {
        use crate::api::gateway::{SharingCall, SystemCall};
        use crate::api::home_door::{ask_home_or_own, HomeCall};
        let (operation, request) = (&dispatch.operation, &dispatch.request);
        let call = match shares {
            true => SharingCall::read(operation, request).map(HomeCall::Sharing),
            false => SystemCall::read(operation, request).map(HomeCall::System),
        };
        let Some(call) = call else {
            return unavailable("invalid", "this change is not complete");
        };
        let stopped = || instance_has_ended(ctx);
        let Some(home) = principal_data_dir(ctx.data_dir.as_deref()) else {
            return unavailable("unavailable", say!("server.home_is_not_ready_try_again"));
        };
        ask_home_or_own(&home, &ctx.session_id, call, stopped).await
    }
    #[cfg(not(unix))]
    {
        let _ = dispatch;
        unavailable("unavailable", "Home cannot answer apps on this system")
    }
}

const ONLY_HOMES_OWN_APP: &str = "only the app that comes with this Home can ask for this";

/// One of Home's own apps that Home answers itself.
#[derive(Clone, Copy)]
enum OwnApp {
    People,
    Chat,
}

/// What one of Home's own apps asks. Home knows which app it opened under that
/// name, and for whom. The call names neither. Without an app's `asked`, the
/// bridge itself asks whether this is that app.
async fn ask_own(
    ctx: &BridgeContext,
    app: OwnApp,
    asked: Option<&ResourceInvokeDispatch>,
) -> serde_json::Value {
    #[cfg(unix)]
    {
        let Some(call) = own_call(app, asked) else {
            return serde_json::json!({
                "status": "error", "code": "invalid", "message": say!("server.home_could_not_read_what_the_app_asked"),
            });
        };
        ask_the_door(ctx, call).await
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, app, asked);
        serde_json::json!({
            "status": "error", "code": "unavailable", "message": say!("server.this_is_not_available_on_this_system"),
        })
    }
}

/// The one right of Home's own app that owns `target`, that app, and the answer
/// for all others.
fn own_app_right(target: RequestTarget) -> Option<(&'static str, OwnApp, &'static str)> {
    use crate::provider_resource::{CHAT_APP_PATTERN, PEOPLE_APP_PATTERN};
    match target {
        RequestTarget::PeopleApp => Some((
            PEOPLE_APP_PATTERN,
            OwnApp::People,
            "only Home's own People app can ask for this",
        )),
        RequestTarget::ChatApp => Some((
            CHAT_APP_PATTERN,
            OwnApp::Chat,
            "only Home's own Chat app can ask for this",
        )),
        _ => None,
    }
}

/// Why nobody is asked for this when the asker is none of Home's own apps. Home
/// answers it for one of them alone, so a yes would open nothing.
pub(crate) fn only_for_homes_own_app(resource: &str) -> Option<&'static str> {
    if crate::principal_did::is_wallet_service(resource) {
        return Some(NOT_WALLET);
    }
    if crate::provider_resource::home_app_name(resource).is_some() {
        return Some(ONLY_HOMES_OWN_APP);
    }
    own_app_right(request_target(resource)).map(|(_, _, why)| why)
}

/// Whether Home opened this app with the right to do this with one of its
/// services: an own app of Home, which shows that service.
async fn has_from_the_start(
    ctx: &BridgeContext,
    service: elastos_compute::providers::screen::words::Service,
    action: elastos_runtime::capability::Action,
) -> bool {
    #[cfg(unix)]
    {
        use crate::api::home_door::{ask_home_or_own, HomeCall, ServiceKind};
        use elastos_runtime::capability::Action;
        let kind = match action {
            Action::Read => ServiceKind::Read,
            Action::Write => ServiceKind::Write,
            _ => return false,
        };
        let home = principal_data_dir(ctx.data_dir.as_deref()).unwrap_or_default();
        let call = HomeCall::FromTheStart(service, kind);
        let stopped = || instance_has_ended(ctx);
        ask_home_or_own(&home, &ctx.session_id, call, stopped).await["status"] == "ok"
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, service, action);
        false
    }
}

/// The call in `asked`, without the `op` that the bridge adds.
#[cfg(unix)]
fn own_call(
    app: OwnApp,
    asked: Option<&ResourceInvokeDispatch>,
) -> Option<crate::api::home_door::HomeCall> {
    use crate::api::{chat_app::ChatCall, home_door::HomeCall, people_app::PeopleCall};
    let Some(asked) = asked else {
        return Some(match app {
            OwnApp::People => HomeCall::People(PeopleCall::Opened {}),
            OwnApp::Chat => HomeCall::Chat(ChatCall::Opened {}),
        });
    };
    let mut request = asked.request.clone();
    request.as_object_mut()?.remove("op");
    match app {
        OwnApp::People => PeopleCall::read(&asked.operation, request).map(HomeCall::People),
        OwnApp::Chat => ChatCall::read(&asked.operation, request).map(HomeCall::Chat),
    }
}

/// What Archive asks about the file its person opened. Home has the file and
/// the record of who opened it, so the call goes on to Home.
async fn answer_archive_call(
    ctx: &BridgeContext,
    dispatch: &ResourceInvokeDispatch,
) -> serde_json::Value {
    let refused = |message: &str| serde_json::json!({"status": "error", "code": "rejected", "message": message});
    #[cfg(unix)]
    {
        use crate::api::{home_door::ask_about_archive, opened_archives::ArchiveAsk};
        let person = ctx.principal_id.as_deref().unwrap_or_default();
        let ask = ArchiveAsk::of(&dispatch.operation, person, &dispatch.request);
        let Some((ask, home)) = ask.zip(principal_data_dir(ctx.data_dir.as_deref())) else {
            return refused(say!("server.the_question_about_this_archive_is_not"));
        };
        ask_about_archive(&home, &ctx.session_id, ask, || instance_has_ended(ctx)).await
    }
    #[cfg(not(unix))]
    {
        let _ = (ctx, dispatch);
        refused(say!("server.archives_are_not_available_on_this_system"))
    }
}

/// A question of an app for a service of another maker. In an installed Home the
/// process that runs apps runs no services, so it goes on to the one that does.
async fn answer_service_call(
    ctx: &BridgeContext,
    dispatch: &ResourceInvokeDispatch,
) -> serde_json::Value {
    use outside_services::calls::{ask, error, ServiceCall};
    let question = dispatch.request.clone();
    let call = match ServiceCall::new(&dispatch.scheme, &dispatch.operation, question) {
        Ok(call) => call,
        Err(refusal) => return refusal,
    };
    #[cfg(unix)]
    {
        use crate::api::home_door::{ask_home, home_is_elsewhere, HomeCall};
        if home_is_elsewhere() {
            let stopped = || instance_has_ended(ctx);
            return ask_home(&ctx.session_id, HomeCall::Outside(call), stopped).await;
        }
    }
    let Some(home) = principal_data_dir(ctx.data_dir.as_deref()) else {
        return error("unavailable", "This service is not on this Home.");
    };
    ask(
        &ctx.provider_registry,
        &home,
        ctx.principal_id.as_deref(),
        &call,
    )
    .await
}

/// `localhost://did` in a process that Home started: the identity Home gave
/// it. Such a process has a key of its own, and nothing may answer or sign
/// with that one. `None` in a Runtime that holds the identity itself.
fn answer_identity_call(homes: Option<String>, operation: &str) -> Option<serde_json::Value> {
    let did = homes?;
    Some(if operation == "get_did" {
        serde_json::json!({"status": "ok", "data": {"did": did}})
    } else {
        serde_json::json!({
            "status": "error", "code": "unavailable",
            "message": "an app can only read this Home's identity",
        })
    })
}

#[cfg(test)]
#[test]
fn a_process_home_started_answers_with_homes_identity_only() {
    let answer = |operation| answer_identity_call(Some("did:key:home".into()), operation);
    let read = serde_json::json!({"status": "ok", "data": {"did": "did:key:home"}});
    assert_eq!(answer("get_did"), Some(read));
    for other in ["sign", "GET_DID", "get_did/more", ""] {
        assert_eq!(answer(other).unwrap()["code"], "unavailable", "{other}");
    }
    assert_eq!(answer_identity_call(None, "get_did"), None);
}

fn stopped_before_send() -> serde_json::Value {
    resource_error_response("stopped", "the agent was stopped before this step was sent")
}

#[cfg(test)]
#[tokio::test]
async fn an_ended_instance_revokes_its_one_use_plan_token() {
    let dir = tempfile::tempdir().expect("temp dir");
    let manager = std::sync::Arc::new(elastos_runtime::capability::CapabilityManager::new(
        std::sync::Arc::new(elastos_runtime::capability::CapabilityStore::new()),
        std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
        std::sync::Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    ));
    let capsule = "capsule:one-use";
    let token = manager.grant(
        capsule,
        ResourceId::new("localhost://UsersAI/notes/journal"),
        elastos_runtime::capability::Action::Write,
        elastos_runtime::capability::TokenConstraints::new(0, false, None, Some(1)),
        None,
    );
    note_plan_one_use(dir.path(), capsule, &token);
    assert_eq!(plan_one_use_count(dir.path(), capsule), 1);
    revoke_plan_one_use_tokens(&manager, dir.path(), capsule).await;
    assert_eq!(plan_one_use_count(dir.path(), capsule), 0);
    assert!(!manager.can_still_validate(&token).await);
}

/// Two waits on one Home fill the cap. A third wait on that Home is refused.
/// Another Home still takes a wait. Dropping the first two frees the cap.
#[cfg(test)]
#[test]
fn two_plan_waits_refuse_a_third_start() {
    let home = std::path::Path::new("/two-plan-waits");
    let other = std::path::Path::new("/another-home");
    let first = hold_plan_wait_for_test(home).expect("first wait");
    let second = hold_plan_wait_for_test(home).expect("second wait");
    assert!(plan_waits_block_another_start(home));
    assert!(hold_plan_wait_for_test(home).is_none());
    assert!(
        hold_plan_wait_for_test(other).is_some(),
        "another Home's Start is not this Home's wait"
    );
    drop(first);
    drop(second);
    assert!(!plan_waits_block_another_start(home));
}

/// The notify generation this Home's parked waits sit behind. The helper
/// follows the `PLAN_WAITS` invariant above: the map lock is never held
/// while a `HomePlanWait` state lock is taken, so it releases the table
/// lock before it touches the wait state.
#[cfg(test)]
fn plan_wait_generation_for_test(home: &Path) -> u64 {
    let key = crate::auth_state_files::home_key(home);
    let wait = {
        let map = plan_waits();
        map.get(&key).and_then(|weak| weak.upgrade())
    };
    wait.map(|wait| {
        wait.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .generation
    })
    .unwrap_or(0)
}

/// Whether the plan-wait table still holds an entry for this Home, live or
/// not. A concurrent Home-less notify can transiently hold a strong
/// reference while the last permit drops, which defers the entry's removal;
/// apart from that window the table must be empty once the last permit is
/// gone.
#[cfg(test)]
fn plan_wait_entry_present_for_test(home: &Path) -> bool {
    let key = crate::auth_state_files::home_key(home);
    plan_waits().contains_key(&key)
}

/// Homes that acquired and dropped their waits leave no dead entries in the
/// table. A Home-less notify holds a strong reference while the last permit
/// drops, which defers that entry's removal; the next acquire prunes the
/// dead entry instead of keeping it until the same Home re-acquires. A
/// parallel acquire may prune earlier, so only the state after this test's
/// own acquire is asserted. The test serializes against the notify tests
/// with the plan-wait serial lock, and a foreign Home-less notify that
/// lands in a trial is detected by the burst watch and retried; only a
/// clean trial decides.
#[cfg(test)]
#[test]
fn dropped_plan_waits_leave_no_dead_entries() {
    let _serial = plan_wait_notify_all_test_lock();
    const HOMES: [&str; 3] = [
        "/plan-wait-dead-entry-prune-a",
        "/plan-wait-dead-entry-prune-b",
        "/plan-wait-dead-entry-prune-c",
    ];
    let watch_home = std::path::Path::new("/plan-wait-dead-entry-prune-watch");
    let mut clean_trial = false;
    for _ in 0..PLAN_WAIT_NOTIFY_TRIES {
        let watch = PlanWaitBurstWatch::hold(watch_home);
        for home in HOMES {
            let home = std::path::Path::new(home);
            let permit = hold_plan_wait_for_test(home).expect("wait acquired");
            // Hold the strong reference a Home-less notify would hold across
            // the last permit's drop.
            let transient = {
                let map = plan_waits();
                map.get(&crate::auth_state_files::home_key(home))
                    .and_then(|weak| weak.upgrade())
                    .expect("live entry")
            };
            drop(permit);
            drop(transient);
        }
        // These Homes never re-acquire; any later acquire prunes their dead
        // entries.
        let trigger = std::path::Path::new("/plan-wait-dead-entry-prune-trigger");
        let _trigger = hold_plan_wait_for_test(trigger).expect("trigger acquire");
        if watch.burst_fired() {
            drop(watch);
            continue; // a foreign burst may have deferred a prune
        }
        for home in HOMES {
            assert!(
                !plan_wait_entry_present_for_test(std::path::Path::new(home)),
                "a dead entry stayed in the table for {home}"
            );
        }
        drop(watch);
        clean_trial = true;
        break;
    }
    assert!(clean_trial, "every dead-entry trial was burst-tainted");
}

/// The generation helper releases the table lock before it waits for the
/// wait state, per the `PLAN_WAITS` invariant that the map lock is never
/// held while a `HomePlanWait` state lock is taken. This test holds the
/// state lock and checks the table stays reachable while the helper waits
/// on it.
#[cfg(test)]
#[test]
fn plan_wait_generation_helper_releases_the_map_lock() {
    // This test holds a live entry's wait state lock, so it serializes
    // against the notify tests with the lock they take: a concurrent trial
    // would block on this state lock for the whole probe window.
    let _serial = plan_wait_notify_all_test_lock();
    const MAP_PROBE_WINDOW: Duration = Duration::from_secs(2);
    const MAP_STUCK_LIMIT: Duration = Duration::from_millis(500);
    const READER_PROBE_WINDOW: Duration = Duration::from_millis(750);
    const CHANNEL_LIMIT: Duration = Duration::from_secs(30);
    let home = std::path::Path::new("/plan-wait-generation-lock-order");
    let _permit = hold_plan_wait_for_test(home).expect("permit holds the entry");
    let key = crate::auth_state_files::home_key(home);
    let (state_held_tx, state_held_rx) = std::sync::mpsc::channel();
    let (probe_tx, probe_rx) = std::sync::mpsc::channel();
    let (generation_tx, generation_rx) = std::sync::mpsc::channel();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    // Hold the wait state lock while the reader waits on it: if the helper
    // held the table lock across that wait, the table would stay locked
    // for the whole wait.
    let holder = std::thread::spawn(move || {
        let wait = {
            let map = plan_waits();
            map.get(&key)
                .and_then(|weak| weak.upgrade())
                .expect("live entry")
        };
        let _state = wait.state.lock().unwrap_or_else(|err| err.into_inner());
        state_held_tx.send(()).expect("state held");
        let mut stuck_since: Option<Instant> = None;
        let mut deadline = Instant::now() + MAP_PROBE_WINDOW;
        let held = loop {
            match PLAN_WAITS.try_lock() {
                Ok(_) => stuck_since = None,
                Err(_) => {
                    let since = stuck_since.get_or_insert(Instant::now());
                    if since.elapsed() >= MAP_STUCK_LIMIT {
                        break true;
                    }
                }
            }
            // Once the reader is on its way into the helper the probe only
            // needs the stuck limit to decide, so the state hold ends
            // earlier and a foreign Home-less notify stalls for less.
            if entered_rx.try_recv().is_ok() {
                deadline = deadline.min(Instant::now() + READER_PROBE_WINDOW);
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // The probe decision is made, so release the state lock before
        // reporting: the reader only needs the state lock free.
        drop(_state);
        probe_tx.send(held).expect("probe result");
    });
    state_held_rx
        .recv_timeout(CHANNEL_LIMIT)
        .expect("the state lock was held");
    let reader = std::thread::spawn(move || {
        entered_tx.send(()).expect("reader entered");
        generation_tx
            .send(plan_wait_generation_for_test(home))
            .expect("generation read");
    });
    let held = probe_rx
        .recv_timeout(CHANNEL_LIMIT)
        .expect("the table probe decided");
    // The helper can only finish once the state lock is free again, which
    // also proves it really waited for the state lock.
    generation_rx
        .recv_timeout(CHANNEL_LIMIT)
        .expect("the helper read the generation");
    reader.join().expect("the helper thread");
    holder.join().expect("the state holder thread");
    assert!(
        !held,
        "the helper held the table lock while it waited for the wait state"
    );
    drop(_permit);
}

/// A control Home that detects the wake-everyone bursts of foreign tests.
/// Runtime tests in this binary stop guests whose Runtime has no instance
/// authority, and each such stop fires a Home-less notify that wakes every
/// Home's wait in the process. While the control holds a permit its entry
/// sits in the table, so such a burst moves its generation too, and a moved
/// generation marks the trial it landed in.
#[cfg(test)]
struct PlanWaitBurstWatch {
    home: &'static Path,
    _permit: PlanWaitHold,
    before: u64,
}

#[cfg(test)]
impl PlanWaitBurstWatch {
    fn hold(home: &'static Path) -> Self {
        let _permit = hold_plan_wait_for_test(home).expect("control Home permit");
        let before = plan_wait_generation_for_test(home);
        Self {
            home,
            _permit,
            before,
        }
    }

    /// Whether a wake-everyone burst has fired since `baseline`. A burst's
    /// table walk takes a moment to reach this control, so the check lets
    /// one that just fired finish before trusting a clean reading.
    fn burst_fired_since(&self, baseline: u64) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(25));
        plan_wait_generation_for_test(self.home) != baseline
    }

    fn burst_fired(&self) -> bool {
        self.burst_fired_since(self.before)
    }
}

/// How many times a notify trial restarts when a wake-everyone burst lands
/// in it. The bursts come from foreign tests and are rare and short, so a
/// handful of restarts always finds a clean window.
#[cfg(test)]
const PLAN_WAIT_NOTIFY_TRIES: usize = 8;

/// What a test waiter's park ended with.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
enum TestParkOutcome {
    WokenByNotify,
    TimedOut,
}

/// A notify for another Home leaves this Home's wait alone; a notify for
/// this Home wakes a parked waiter, and the last dropped permit leaves no
/// plan-wait entry for the Home.
#[cfg(test)]
#[test]
fn a_notify_for_another_home_leaves_this_homes_wait_alone() {
    // The wake-everyone test below is itself a Home-less notify producer,
    // and the two tests therefore serialize. Foreign Runtime tests in this
    // binary stop guests without an instance authority and each such stop
    // fires a Home-less notify that would wake this Home's parked waiter,
    // so a trial one lands in is detected by the burst watch and retried;
    // only a clean trial decides.
    let _serial = plan_wait_notify_all_test_lock();
    let home = std::path::Path::new("/plan-notify-home");
    let other = std::path::Path::new("/plan-notify-other");
    let watch_home = std::path::Path::new("/plan-notify-watch");
    let mut clean_trial = false;
    for _ in 0..PLAN_WAIT_NOTIFY_TRIES {
        let watch = PlanWaitBurstWatch::hold(watch_home);
        let permit = hold_plan_wait_for_test(home).expect("held wait");

        // The negative half needs no parked waiter: wake_plan_wait bumps
        // this Home's generation under the same state lock a parked waiter
        // holds, so a foreign notify that would wake one moves the
        // generation first, and an unchanged generation proves no wake was
        // targeted at this Home.
        let before = plan_wait_generation_for_test(home);
        notify_plan_waiters(Some(other));
        if plan_wait_generation_for_test(home) != before {
            if watch.burst_fired() {
                continue; // a wake-everyone burst stole this trial
            }
            panic!("another Home's notify must not wake this Home's wait");
        }

        // Enable the notification before signalling that the waiter is ready.
        // A notify between that signal and the await remains registered.
        let (parked_tx, parked_rx) = std::sync::mpsc::channel();
        let waiter = {
            let wait = Arc::clone(&permit._permit.wait);
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async {
                        let notified = wait.notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        parked_tx.send(()).expect("parked signal");
                        match tokio::time::timeout(Duration::from_secs(5), notified).await {
                            Ok(()) => TestParkOutcome::WokenByNotify,
                            Err(_) => TestParkOutcome::TimedOut,
                        }
                    })
            })
        };
        parked_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the waiter reached its park");
        notify_plan_waiters(Some(home));
        if waiter.join().expect("the waiter thread") == TestParkOutcome::TimedOut {
            panic!("this Home's notify must wake its own wait");
        }
        if watch.burst_fired() {
            drop(permit);
            continue; // a burst may have caused the wake
        }

        // The last permit's drop must leave no plan-wait entry. A
        // wake-everyone burst holding a transient clone while this permit
        // drops defers the prune past this point, so a burst around the
        // drop taints the trial; anything else means the prune is broken.
        let watch_before_drop = plan_wait_generation_for_test(watch_home);
        drop(permit);
        if plan_wait_entry_present_for_test(home) {
            if watch.burst_fired_since(watch_before_drop) {
                continue; // the burst's transient clone deferred the prune
            }
            panic!("the last dropped permit must leave no plan-wait entry");
        }
        drop(watch);
        clean_trial = true;
        break;
    }
    assert!(clean_trial, "every notify trial was burst-tainted");
}

/// A notify that cannot name a Home wakes every Home's wait, and the last
/// dropped permit leaves no plan-wait entry for either Home.
#[cfg(test)]
#[test]
fn a_notify_without_a_home_wakes_every_homes_wait() {
    // This test is itself the Home-less notify producer the test above
    // serializes against; it takes the same lock so its wake-everyone burst
    // cannot land inside the other test's trial. A burst from a foreign
    // Runtime test that lands in one of this test's own trials is detected
    // by the burst watch and the trial is retried.
    let _serial = plan_wait_notify_all_test_lock();
    let home = std::path::Path::new("/plan-notify-all-home");
    let other = std::path::Path::new("/plan-notify-all-other");
    let watch_home = std::path::Path::new("/plan-notify-all-watch");
    let mut clean_trial = false;
    for _ in 0..PLAN_WAIT_NOTIFY_TRIES {
        let watch = PlanWaitBurstWatch::hold(watch_home);
        let first = hold_plan_wait_for_test(home).expect("first held wait");
        let second = hold_plan_wait_for_test(other).expect("second held wait");
        let before = (
            plan_wait_generation_for_test(home),
            plan_wait_generation_for_test(other),
        );
        notify_plan_waiters(None);
        // This test's own notify moved the control too; the prune check
        // below only cares about bursts that fire after it.
        let watch_after_own_notify = plan_wait_generation_for_test(watch_home);
        // A concurrent foreign Home-less notify can add wakes, never take
        // them, so this one must have advanced each generation by at least
        // one.
        assert!(
            plan_wait_generation_for_test(home) >= before.0.wrapping_add(1),
            "a Home-less notify wakes this Home's wait"
        );
        assert!(
            plan_wait_generation_for_test(other) >= before.1.wrapping_add(1),
            "a Home-less notify wakes the other Home's wait too"
        );
        drop(first);
        drop(second);
        if plan_wait_entry_present_for_test(home) || plan_wait_entry_present_for_test(other) {
            if watch.burst_fired_since(watch_after_own_notify) {
                continue; // a burst's transient clone deferred a prune
            }
            panic!("the last dropped permits must leave no plan-wait entries");
        }
        drop(watch);
        clean_trial = true;
        break;
    }
    assert!(clean_trial, "every notify trial was burst-tainted");
}

/// Serializes the two notify tests: the wake-everyone test is itself a
/// Home-less notify producer, and the other test's trial would catch it.
#[cfg(test)]
fn plan_wait_notify_all_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

fn plan_result_value(
    data_dir: &Path,
    request_id: &str,
    owner_id: &str,
    requester_id: &str,
    capsule_id: &str,
    session_id: &str,
) -> serde_json::Value {
    match crate::api::gateway::agent_plan_result_for_requester(
        data_dir,
        request_id,
        owner_id,
        requester_id,
        capsule_id,
        session_id,
    ) {
        Ok(receipt) => serde_json::json!({
            "type": "resource_result",
            "result": {"status": "ok", "data": receipt},
        }),
        Err(err) if err.to_string() == "agent plan has no settled result" => serde_json::json!({
            "type": "resource_result",
            "result": {"status": "pending", "message": "agent plan has no settled result"},
        }),
        Err(err) => resource_error_response("agent_plan_result_refused", &err.to_string()),
    }
}

fn plan_result_is_unsettled(value: &serde_json::Value) -> bool {
    value["result"]["status"] == "pending"
        && value["result"]["message"] == "agent plan has no settled result"
}

/// Read and expire plan files on a file worker. Cancellation owns no wait permit.
async fn read_agent_plan_result(
    bridge_ctx: &BridgeContext,
    data_dir: &Path,
    request_id: &str,
    owner_id: &str,
    requester_id: &str,
    expire: bool,
) -> serde_json::Value {
    let data_dir = data_dir.to_path_buf();
    let request_id = request_id.to_string();
    let owner_id = owner_id.to_string();
    let requester_id = requester_id.to_string();
    let capsule_id = bridge_ctx.capsule_id.clone();
    let session_id = bridge_ctx.session_id.clone();
    tokio::task::spawn_blocking(move || {
        if expire {
            let _ = crate::api::gateway::expire_pending_agent_plans(&data_dir);
        }
        plan_result_value(
            &data_dir,
            &request_id,
            &owner_id,
            &requester_id,
            &capsule_id,
            &session_id,
        )
    })
    .await
    .unwrap_or_else(|_| {
        resource_error_response(
            "agent_plan_result_refused",
            "agent plan result worker failed",
        )
    })
}

#[cfg(test)]
struct PlanParkWaiting<'a>(&'a Path);

#[cfg(test)]
impl<'a> PlanParkWaiting<'a> {
    fn new(home: &'a Path) -> Self {
        set_plan_park_waiting(home, true);
        Self(home)
    }
}

#[cfg(test)]
impl Drop for PlanParkWaiting<'_> {
    fn drop(&mut self) {
        set_plan_park_waiting(self.0, false);
    }
}

/// Park a status read until the row changes, the guest stops, or the bound
/// passes. The async wait lets the guest's Bus timeout cancel this call.
async fn park_for_agent_plan_result(
    bridge_ctx: &BridgeContext,
    data_dir: &Path,
    request_id: &str,
    owner_id: &str,
    requester_id: &str,
) -> serde_json::Value {
    let read = |expire| {
        read_agent_plan_result(
            bridge_ctx,
            data_dir,
            request_id,
            owner_id,
            requester_id,
            expire,
        )
    };
    let first = read(true).await;
    if !plan_result_is_unsettled(&first) {
        return first;
    }
    if instance_has_ended(bridge_ctx) {
        let settled = read(false).await;
        if !plan_result_is_unsettled(&settled) {
            return settled;
        }
        return resource_error_response("stopped", "the agent was stopped");
    }
    let Some(permit) = try_acquire_plan_wait(data_dir) else {
        return resource_error_response("plan_wait_full", PLAN_WAIT_FULL);
    };
    let wait = &permit.wait;
    let deadline = Instant::now() + plan_park_limit(data_dir);
    loop {
        let notified = wait.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let generation = wait
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .generation;
        let current = read(false).await;
        if !plan_result_is_unsettled(&current) {
            return current;
        }
        if instance_has_ended(bridge_ctx) {
            let settled = read(false).await;
            if !plan_result_is_unsettled(&settled) {
                return settled;
            }
            return resource_error_response("stopped", "the agent was stopped");
        }
        let after_expiry = read(true).await;
        if !plan_result_is_unsettled(&after_expiry) {
            return after_expiry;
        }
        let now = Instant::now();
        if now >= deadline {
            return current;
        }
        let remaining = deadline.saturating_duration_since(now);
        if wait
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .generation
            != generation
        {
            continue;
        }
        let timed_out = {
            #[cfg(test)]
            let _waiting = PlanParkWaiting::new(data_dir);
            tokio::time::timeout(remaining, notified).await.is_err()
        };
        if timed_out {
            return read(false).await;
        }
    }
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) async fn grant_agent_plan_capability_for_test(
    request_id: &str,
    step: &serde_json::Value,
) {
    let (manager, store, capsule_id, principal_id, principal_did, data_dir) = {
        let authorities = plan_authorities().lock().unwrap();
        let held = authorities.get(request_id).unwrap();
        (
            held.context.capability_manager.clone(),
            held.context.pending_store.clone(),
            held.context.capsule_id.clone(),
            held.context.principal_id.clone(),
            held.context.principal_did.clone(),
            held.context.data_dir.clone(),
        )
    };
    let scheme = step["scheme"].as_str().unwrap();
    let operation = step["operation"].as_str().unwrap();
    let body = &step["request"];
    let uri = build_capability_resource(scheme, operation, body).unwrap();
    let dispatch = resource_invoke_dispatch(
        &serde_json::json!({"uri": uri, "operation": operation, "body": body}),
        principal_id.as_deref(),
        data_dir.as_deref(),
    )
    .unwrap();
    let resource = ResourceId::new(&dispatch.resource);
    let pending = store
        .create_request_with_context(
            elastos_runtime::session::SessionId(capsule_id.clone()),
            principal_did.clone(),
            resource.clone(),
            dispatch.required_action,
            String::new(),
        )
        .await;
    let token = manager.grant_for_principal_did(
        &capsule_id,
        principal_did,
        resource,
        dispatch.required_action,
        elastos_runtime::capability::TokenConstraints::default(),
        None,
    );
    store
        .grant_request(
            pending.id.as_str(),
            token,
            elastos_runtime::capability::pending::GrantDuration::Session,
        )
        .await
        .unwrap();
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn narrow_agent_plan_manifest_for_test(request_id: &str) {
    let mut authorities = plan_authorities().lock().unwrap();
    authorities
        .get_mut(request_id)
        .unwrap()
        .context
        .manifest_capabilities = vec![AuthorityBound {
        resource: "elastos://did/*".to_string(),
        actions: None,
    }];
}

/// The owner's record shows this code when a plan step is refused because
/// its instance has ended or is stopping.
const PLAN_INSTANCE_ENDED: &str = "instance ended";

#[derive(Clone)]
struct PlanStep {
    request_id: String,
    owner_id: String,
    requester_id: String,
    capsule_id: String,
    data_dir: PathBuf,
    book: Option<Arc<std::sync::Mutex<crate::runtime::PlanBook>>>,
    /// The step asks the owner's model: the one that stood there for their yes.
    asks_model: Option<String>,
    /// Its plan names a file of the owner.
    private: bool,
}

tokio::task_local! {
    static PLAN_STEP: PlanStep;
}

fn current_plan_step() -> Option<PlanStep> {
    PLAN_STEP.try_with(Clone::clone).ok()
}

#[cfg(all(test, unix))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PlanDispatchPoint {
    BeforeCheck,
    AfterToken,
    InEffect,
    /// The effect has returned and the record is still `dispatching`.
    /// The flight is still held: settlement has not released it.
    BeforeSettle,
    /// The effect has returned and the one-use grant is still in its guard.
    /// The revoke of that grant has not run.
    Revoke,
}

#[cfg(all(test, unix))]
struct PlanHold {
    request_id: String,
    point: PlanDispatchPoint,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static PLAN_HOLDS: Mutex<Vec<PlanHold>> = Mutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) struct PlanDispatchPause {
    pub entered: Arc<tokio::sync::Notify>,
    pub release: Arc<tokio::sync::Notify>,
}

/// Hold the dispatch at `point` until the test releases it. The mutex is
/// dropped before the wait.
#[cfg(all(test, unix))]
pub(crate) fn arm_plan_dispatch_hold(
    request_id: &str,
    point: PlanDispatchPoint,
) -> PlanDispatchPause {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    PLAN_HOLDS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(PlanHold {
            request_id: request_id.to_string(),
            point,
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
    PlanDispatchPause { entered, release }
}

#[cfg(all(test, unix))]
async fn pause_plan_dispatch(request_id: &str, point: PlanDispatchPoint) {
    let hold = {
        let mut holds = PLAN_HOLDS.lock().unwrap_or_else(|err| err.into_inner());
        let pos = holds
            .iter()
            .rposition(|hold| hold.request_id == request_id && hold.point == point);
        pos.map(|pos| holds.swap_remove(pos))
    };
    if let Some(hold) = hold {
        hold.entered.notify_one();
        hold.release.notified().await;
    }
}

/// The dispatch task waits here, after the effect and before the record is settled.
#[cfg(all(test, unix))]
pub(crate) async fn pause_plan_dispatch_for_test(request_id: &str, point: PlanDispatchPoint) {
    pause_plan_dispatch(request_id, point).await;
}

/// The flight of a plan step that has returned and has not been settled.
/// Settlement takes it and releases it only after the record is written.
fn parked_plan_guards() -> &'static Mutex<HashMap<String, crate::runtime::PlanEffectGuard>> {
    static PARKED: OnceLock<Mutex<HashMap<String, crate::runtime::PlanEffectGuard>>> =
        OnceLock::new();
    PARKED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn park_plan_guard(request_id: &str, guard: crate::runtime::PlanEffectGuard) {
    if request_id.is_empty() {
        guard.release();
        return;
    }
    parked_plan_guards()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(request_id.to_string(), guard);
}

/// Takes the flight parked for `request_id`. The caller releases it after the
/// record is written. Dropping it without [`PlanEffectGuard::release`] keeps
/// the flight, which is what a failed settle and an unknown outcome do.
pub(crate) fn take_parked_plan_guard(request_id: &str) -> Option<crate::runtime::PlanEffectGuard> {
    parked_plan_guards()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(request_id)
}

#[cfg(all(test, unix))]
pub(crate) fn park_plan_guard_for_test(request_id: &str, guard: crate::runtime::PlanEffectGuard) {
    park_plan_guard(request_id, guard);
}

#[cfg(all(test, unix))]
pub(crate) fn parked_plan_guard_is_held(request_id: &str) -> bool {
    parked_plan_guards()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains_key(request_id)
}

fn instance_ended_response() -> serde_json::Value {
    resource_error_response(PLAN_INSTANCE_ENDED, PLAN_INSTANCE_ENDED)
}

fn home_locked_response() -> serde_json::Value {
    resource_error_response("home_locked", say!("server.unlock_home_first"))
}

/// Why the plan of this agent may begin nothing more. A lock ends every plan,
/// also one of an agent that did not stop, and one that finds Home open again.
fn plan_is_over(ctx: &BridgeContext) -> Option<&'static str> {
    let home = ctx.data_dir.as_deref();
    if home.is_some_and(crate::shared_files::home_is_locked) {
        return Some("home_locked");
    }
    let closed = ctx.plan_book.as_ref().is_some_and(|book| {
        let agent = ctx.principal_id.as_deref().unwrap_or_default();
        !crate::runtime::Runtime::plan_instance_is_open(book, &ctx.capsule_id, agent)
    });
    (closed || instance_has_ended(ctx)).then_some("stopped")
}

/// The same for a step that Home has not begun. What Home cannot send any more
/// is over too: the end of an agent takes this away also when its record stays.
pub(crate) fn kept_plan_step_is_over(request_id: &str) -> bool {
    // The files and the plan book are read without holding the authorities.
    let context = {
        let authorities = plan_authorities().lock();
        let authorities = authorities.unwrap_or_else(|err| err.into_inner());
        let held = authorities.get(request_id);
        let held = held.filter(|held| held.registry.strong_count() > 0);
        held.map(|held| held.context.clone())
    };
    context.is_none_or(|context| plan_is_over(&context).is_some())
}

/// Refuses the step that runs now when Home was locked since it was let in, also
/// when Home is open again. An ordinary stop waits for such a step instead.
fn locked_since_admission() -> Option<serde_json::Value> {
    let step = current_plan_step()?;
    if crate::shared_files::home_is_locked(&step.data_dir) {
        return Some(home_locked_response());
    }
    let saw_a_lock = crate::runtime::Runtime::plan_saw_a_lock(&step.book?, &step.capsule_id);
    saw_a_lock.then(instance_ended_response)
}

fn plan_step_refusal(
    data_dir: &Path,
    owner_id: &str,
    requester_id: &str,
    capsule_id: &str,
    book: Option<&Arc<std::sync::Mutex<crate::runtime::PlanBook>>>,
) -> Option<serde_json::Value> {
    let open = book.is_some_and(|book| {
        crate::runtime::Runtime::plan_instance_is_open(book, capsule_id, requester_id)
    });
    if !open {
        return Some(instance_ended_response());
    }
    match acting_agent_owner(data_dir, requester_id) {
        Ok(owner) if owner == owner_id => None,
        _ => Some(resource_error_response(
            "agent_inactive",
            "agent can no longer dispatch",
        )),
    }
}

/// Proof that the effect branches ran after the one check-and-mark. Only
/// [`AdmittedEffect::admit`] builds one, and only [`admit_plan_effect`] calls it.
struct AdmittedEffect {
    _private: (),
}

impl AdmittedEffect {
    fn admit() -> Self {
        AdmittedEffect { _private: () }
    }
}

async fn register_one_use_grant(
    ctx: &BridgeContext,
    token: &CapabilityToken,
    resource: &str,
    action: Action,
    request_id: &str,
) -> Result<String, ()> {
    let pending = ctx
        .pending_store
        .create_request_with_context(
            elastos_runtime::session::SessionId(ctx.capsule_id.clone()),
            ctx.principal_did.clone(),
            ResourceId::new(resource),
            action,
            String::new(),
        )
        .await;
    let id = pending.id.as_str().to_string();
    #[cfg(all(test, unix))]
    wait_one_use_grant_race(request_id, &id).await;
    #[cfg(not(all(test, unix)))]
    let _ = request_id;
    if ctx
        .pending_store
        .grant_request(
            &id,
            token.clone(),
            elastos_runtime::capability::pending::GrantDuration::Session,
        )
        .await
        .is_err()
    {
        let _ = ctx
            .pending_store
            .deny_request_by(
                &id,
                "grant not registered",
                elastos_runtime::capability::pending::Settler::Runtime,
            )
            .await;
        ctx.pending_store
            .revoke_request_by(
                &id,
                "grant not registered",
                elastos_runtime::capability::pending::Settler::Runtime,
            )
            .await;
        return Err(());
    }
    Ok(id)
}

#[cfg(all(test, unix))]
struct OneUseGrantRace {
    request_id: String,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    pending_id: Arc<Mutex<Option<String>>>,
}

/// One race per request. A second plant's arm does not replace the first.
#[cfg(all(test, unix))]
static ONE_USE_GRANT_RACE: Mutex<Vec<OneUseGrantRace>> = Mutex::new(Vec::new());

/// Lets a test grant the pending record before this registration does.
#[cfg(all(test, unix))]
pub(crate) struct OneUseGrantPause {
    pub(crate) entered: Arc<tokio::sync::Notify>,
    pub(crate) release: Arc<tokio::sync::Notify>,
    pending_id: Arc<Mutex<Option<String>>>,
}

#[cfg(all(test, unix))]
impl OneUseGrantPause {
    pub(crate) fn pending_id(&self) -> Option<String> {
        self.pending_id
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }
}

#[cfg(all(test, unix))]
impl Drop for OneUseGrantPause {
    fn drop(&mut self) {
        self.release.notify_one();
        let mut races = ONE_USE_GRANT_RACE
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(pos) = races
            .iter()
            .rposition(|race| Arc::ptr_eq(&race.pending_id, &self.pending_id))
        {
            races.swap_remove(pos);
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) fn arm_one_use_grant_race(request_id: &str) -> OneUseGrantPause {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let pending_id = Arc::new(Mutex::new(None));
    ONE_USE_GRANT_RACE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(OneUseGrantRace {
            request_id: request_id.to_string(),
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            pending_id: Arc::clone(&pending_id),
        });
    OneUseGrantPause {
        entered,
        release,
        pending_id,
    }
}

#[cfg(all(test, unix))]
async fn wait_one_use_grant_race(request_id: &str, pending_id: &str) {
    let race = {
        let mut races = ONE_USE_GRANT_RACE
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(pos) = races.iter().rposition(|race| race.request_id == request_id) else {
            return;
        };
        races.swap_remove(pos)
    };
    *race
        .pending_id
        .lock()
        .unwrap_or_else(|err| err.into_inner()) = Some(pending_id.to_string());
    race.entered.notify_one();
    race.release.notified().await;
}

struct AbandonedPlanGrant {
    manager: Arc<CapabilityManager>,
    store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    token: CapabilityToken,
    pending_id: String,
    /// Set when the dispatch is dropped. The spend path refuses this token
    /// until the revoke below removes the entry.
    refused: bool,
    revoking: bool,
    ready: Arc<tokio::sync::watch::Sender<u8>>,
}

/// The one-use grant for a dispatch that has not finished. Dropping the
/// dispatch, including a panic or the 120 s timeout, leaves it here. The
/// caller revokes it before it records the outcome. A finished dispatch
/// calls [`HeldPlanGrant::keep`] and leaves nothing.
struct HeldPlanGrant {
    request_id: String,
    grant: Option<AbandonedPlanGrant>,
}

impl HeldPlanGrant {
    fn keep(mut self) {
        self.grant.take();
    }
}

impl Drop for HeldPlanGrant {
    fn drop(&mut self) {
        let Some(mut grant) = self.grant.take() else {
            return;
        };
        grant.refused = true;
        abandoned_plan_grants()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(self.request_id.clone(), grant);
    }
}

fn abandoned_plan_grants() -> &'static Mutex<HashMap<String, AbandonedPlanGrant>> {
    static GRANTS: OnceLock<Mutex<HashMap<String, AbandonedPlanGrant>>> = OnceLock::new();
    GRANTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn abandoned_grants() -> std::sync::MutexGuard<'static, HashMap<String, AbandonedPlanGrant>> {
    abandoned_plan_grants()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

async fn revoke_plan_grant(
    manager: &CapabilityManager,
    store: &elastos_runtime::capability::pending::PendingRequestStore,
    token: &CapabilityToken,
    pending_id: &str,
    reason: &str,
) {
    let _ = manager.revoke(*token.id(), reason).await;
    store
        .revoke_request_by(
            pending_id,
            reason,
            elastos_runtime::capability::pending::Settler::Runtime,
        )
        .await;
}

/// Revoke the grant a dropped or panicked dispatch left behind. A dispatch
/// that finished revokes its own, or keeps it, and this finds nothing.
#[cfg(all(test, unix))]
pub(crate) fn park_abandoned_grant_for_test(
    request_id: &str,
    manager: Arc<CapabilityManager>,
    store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    token: CapabilityToken,
    pending_id: String,
) {
    abandoned_plan_grants()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(
            request_id.to_string(),
            AbandonedPlanGrant {
                manager,
                store,
                token,
                pending_id,
                refused: false,
                revoking: false,
                ready: Arc::new(tokio::sync::watch::channel(0).0),
            },
        );
}

/// The dispatch is gone. A spend of this grant is refused before the revoke runs.
pub(crate) fn refuse_abandoned_plan_grant(request_id: &str) {
    if let Some(grant) = abandoned_plan_grants()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get_mut(request_id)
    {
        grant.refused = true;
    }
}

fn plan_grant_spend_is_refused(token_id: &elastos_runtime::capability::token::TokenId) -> bool {
    abandoned_plan_grants()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .values()
        .any(|grant| grant.refused && grant.token.id() == token_id)
}

#[cfg(all(test, unix))]
struct AbandonedRevokeGate {
    entered: Arc<std::sync::atomic::AtomicUsize>,
    waiting: Arc<std::sync::atomic::AtomicUsize>,
    progress: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
static ABANDONED_REVOKE_GATE: Mutex<Vec<(String, AbandonedRevokeGate)>> = Mutex::new(Vec::new());

/// Holds the first revoke open so a second caller is measured against it.
#[cfg(all(test, unix))]
pub(crate) struct AbandonedRevokePause {
    pub(crate) entered: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) waiting: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) progress: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
impl AbandonedRevokePause {
    pub(crate) fn release_for_test(&self) {
        self.release.notify_waiters();
    }
}

#[cfg(all(test, unix))]
pub(crate) fn arm_abandoned_revoke_overlap(request_id: &str) -> AbandonedRevokePause {
    let entered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let progress = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    ABANDONED_REVOKE_GATE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push((
            request_id.to_string(),
            AbandonedRevokeGate {
                entered: Arc::clone(&entered),
                waiting: Arc::clone(&waiting),
                progress: Arc::clone(&progress),
                release: Arc::clone(&release),
            },
        ));
    AbandonedRevokePause {
        entered,
        waiting,
        progress,
        release,
    }
}

#[cfg(all(test, unix))]
impl Drop for AbandonedRevokePause {
    fn drop(&mut self) {
        self.release.notify_waiters();
    }
}

#[cfg(all(test, unix))]
fn note_abandoned_revoke_waiting(request_id: &str) {
    let gates = ABANDONED_REVOKE_GATE
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if let Some((_, gate)) = gates.iter().find(|(id, _)| id == request_id) {
        gate.waiting
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        gate.progress.notify_waiters();
    }
}

#[cfg(all(test, unix))]
async fn pause_abandoned_revoke(request_id: &str) {
    let (entered, progress, release) = {
        let gates = ABANDONED_REVOKE_GATE
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some((_, gate)) = gates.iter().find(|(id, _)| id == request_id) else {
            return;
        };
        (
            Arc::clone(&gate.entered),
            Arc::clone(&gate.progress),
            Arc::clone(&gate.release),
        )
    };
    let waiting = release.notified();
    entered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    progress.notify_waiters();
    waiting.await;
}

struct ClearRevoking(String, Arc<tokio::sync::watch::Sender<u8>>);

impl Drop for ClearRevoking {
    fn drop(&mut self) {
        if let Some(grant) = abandoned_grants().get_mut(&self.0) {
            grant.revoking = false;
        }
        let next = self.1.borrow().wrapping_add(1);
        let _ = self.1.send(next);
    }
}

pub(crate) async fn revoke_abandoned_plan_grant(request_id: &str) {
    let (held, ready) = loop {
        let (mut watch, seen) = {
            let mut grants = abandoned_grants();
            let Some(grant) = grants.get_mut(request_id) else {
                return;
            };
            if !grant.revoking {
                grant.revoking = true;
                grant.refused = true;
                let held = (
                    Arc::clone(&grant.manager),
                    Arc::clone(&grant.store),
                    grant.token.clone(),
                    grant.pending_id.clone(),
                );
                let ready = Arc::clone(&grant.ready);
                break (held, ready);
            }
            let watch = grant.ready.subscribe();
            let seen = *watch.borrow();
            (watch, seen)
        };
        #[cfg(all(test, unix))]
        note_abandoned_revoke_waiting(request_id);
        let _ = watch.wait_for(|value| *value != seen).await;
    };
    let _mark = ClearRevoking(request_id.to_string(), ready);
    #[cfg(all(test, unix))]
    pause_abandoned_revoke(request_id).await;
    revoke_plan_grant(
        &held.0,
        &held.1,
        &held.2,
        &held.3,
        "plan dispatch abandoned",
    )
    .await;
    abandoned_grants().remove(request_id);
}

/// Whether this right is over for a reason that its token does not know.
fn ended_before_use(caller: &str, token: &CapabilityToken) -> bool {
    plan_grant_spend_is_refused(token.id())
        || crate::app_answers::ended_unused(caller, token.id(), crate::auth::now_ts())
}

/// The product spend of a bridge token. A dropped dispatch's grant is refused
/// here before `validate_for_principal` counts a use.
async fn spend_invoked_capability(
    manager: &CapabilityManager,
    token: &CapabilityToken,
    caller: &str,
    expected_principal_did: Option<&str>,
    action: Action,
    resource: &ResourceId,
) -> Result<(), elastos_runtime::capability::manager::ValidationError> {
    let now = crate::auth::now_ts();
    if ended_before_use(caller, token) {
        return Err(elastos_runtime::capability::manager::ValidationError::TokenRevoked);
    }
    manager
        .validate_for_principal(
            token,
            caller,
            expected_principal_did,
            action,
            resource,
            None,
        )
        .await?;
    crate::app_answers::used(caller, token.id(), now);
    Ok(())
}

#[cfg(all(test, unix))]
pub(crate) async fn spend_plan_grant_for_test(
    manager: &CapabilityManager,
    token: &CapabilityToken,
) -> Result<(), elastos_runtime::capability::manager::ValidationError> {
    spend_invoked_capability(
        manager,
        token,
        token.capsule(),
        token.principal_did(),
        token.action(),
        token.resource(),
    )
    .await
}

fn plan_effect_succeeded(response: &serde_json::Value) -> bool {
    response.get("type").and_then(|value| value.as_str()) == Some("resource_result")
        && response
            .pointer("/result/status")
            .and_then(|value| value.as_str())
            .is_none_or(|status| status == "ok")
}

/// One check-and-mark for every effect of an approved step. A step that is
/// not a plan takes an idle guard. The mark stays until [`PlanEffectGuard::release`]
/// or, when the future is dropped first, until settlement records unknown.
async fn admit_plan_effect(
) -> Result<(crate::runtime::PlanEffectGuard, AdmittedEffect), serde_json::Value> {
    let Some(step) = current_plan_step() else {
        return Ok((
            crate::runtime::PlanEffectGuard::idle(),
            AdmittedEffect::admit(),
        ));
    };
    match acting_agent_owner(&step.data_dir, &step.requester_id) {
        Ok(owner) if owner == step.owner_id => {}
        _ => {
            return Err(resource_error_response(
                "agent_inactive",
                "agent can no longer dispatch",
            ));
        }
    }
    // The lock can have come since the step was taken up.
    if crate::shared_files::home_is_locked(&step.data_dir) {
        return Err(home_locked_response());
    }
    let Some(book) = step.book.clone() else {
        return Err(instance_ended_response());
    };
    let guard = match crate::runtime::Runtime::try_enter_plan_effect(
        &book,
        &step.capsule_id,
        &step.requester_id,
        &step.request_id,
    ) {
        Ok(guard) => guard,
        Err(()) => return Err(instance_ended_response()),
    };
    #[cfg(test)]
    if take_plan_panic(&step.request_id) {
        panic!("plan dispatch panic seam");
    }
    #[cfg(all(test, unix))]
    pause_plan_dispatch(&step.request_id, PlanDispatchPoint::InEffect).await;
    Ok((guard, AdmittedEffect::admit()))
}

#[cfg(test)]
static PLAN_PANIC: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) fn arm_plan_dispatch_panic(request_id: &str) {
    PLAN_PANIC
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(request_id.to_string());
}

#[cfg(test)]
fn take_plan_panic(request_id: &str) -> bool {
    let mut armed = PLAN_PANIC.lock().unwrap_or_else(|err| err.into_inner());
    let Some(pos) = armed.iter().rposition(|id| id == request_id) else {
        return false;
    };
    armed.swap_remove(pos);
    true
}

/// Submit an approved stored step through the same normalization, authority
/// checks and dispatch as an agent's ordinary resource invoke.
pub(crate) async fn dispatch_agent_plan_step(
    request_id: &str,
    owner_id: &str,
    requester_id: &str,
    capsule_id: &str,
    session_id: &str,
    data_dir: &Path,
    step: &serde_json::Value,
) -> serde_json::Value {
    let held = plan_authorities()
        .lock()
        .ok()
        .and_then(|mut authorities| authorities.remove(request_id));
    let held = held.and_then(|held| Some((held.registry.upgrade()?, held)));
    let Some((registry, held)) = held else {
        return resource_error_response("admission_missing", "agent plan admission is unavailable");
    };
    let mut ctx = held.context;
    ctx.provider_registry = registry;
    if let Some(book) = ctx.plan_book.as_ref() {
        crate::runtime::wire_home_runtime(data_dir, book);
    }
    // The book is read before the stop flag. Once the instance is marked
    // ending, the refusal is `instance ended`. The flag is the earlier
    // window, while the instance is still open: the step was stopped before
    // it was sent, and this check still runs before a mint. An effect that
    // has already entered the provider is still tracked to its outcome. The
    // same flag is read again under the one-use lock, immediately before
    // the mint.
    if ctx.plan_book.as_ref().is_some_and(|book| {
        !crate::runtime::Runtime::plan_instance_is_open(book, capsule_id, requester_id)
    }) {
        return instance_ended_response();
    }
    if instance_has_ended(&ctx) {
        return stopped_before_send();
    }
    if held.owner_id != owner_id
        || ctx.principal_id.as_deref() != Some(requester_id)
        || ctx.capsule_id != capsule_id
        || ctx.session_id != session_id
        || ctx.data_dir.as_deref() != Some(data_dir)
    {
        return resource_error_response("admission_mismatch", "agent plan admission changed");
    }
    // The lock closes Home first and then ends the apps. A plan in between, or of
    // an agent that could not be stopped, sends nothing more.
    if crate::shared_files::home_is_locked(data_dir) {
        return home_locked_response();
    }
    let scheme = step["scheme"].as_str().unwrap_or_default();
    let operation = step["operation"].as_str().unwrap_or_default();
    let body = &step["request"];
    if scheme != held.scheme
        || operation != held.operation
        || Sha256::digest(serde_json::to_vec(body).unwrap_or_default()).as_slice() != held.body_hash
    {
        return resource_error_response("admission_mismatch", "agent plan step changed");
    }
    // The checks above are about the step that the owner approved. From here on
    // it is what Home sends for it: its own words, or those with the texts of
    // earlier steps in them, or one run of the model that the card named.
    let asks_model = scheme == "model" && operation == crate::api::gateway::ASK_MODEL;
    let sent = held.sent.as_ref();
    if asks_model && sent.is_none() {
        return resource_error_response("invalid_step", "agent plan step is invalid");
    }
    let step = sent.unwrap_or(step);
    let scheme = step["scheme"].as_str().unwrap_or_default();
    let operation = step["operation"].as_str().unwrap_or_default();
    let body = &step["request"];
    // The admission is already removed. Refuse unless this instance is still
    // running and not stopping. The same check runs again immediately before
    // the write.
    #[cfg(all(test, unix))]
    pause_plan_dispatch(request_id, PlanDispatchPoint::BeforeCheck).await;
    if let Some(refusal) = plan_step_refusal(
        data_dir,
        owner_id,
        requester_id,
        capsule_id,
        ctx.plan_book.as_ref(),
    ) {
        return refusal;
    }
    let (owner_file, private) = match crate::api::gateway::open_named_owner_file(
        data_dir,
        owner_id,
        request_id,
        step,
        &mut ctx.principal_id,
        &mut ctx.principal_did,
        &mut ctx.manifest_capabilities,
    ) {
        Ok(opened) => opened,
        Err(code) => return resource_error_response(code, "this plan cannot open that file"),
    };
    let uri = match build_capability_resource(scheme, operation, body) {
        Ok(uri) => uri,
        Err(_) => return resource_error_response("invalid_step", "agent plan step is invalid"),
    };
    let request = serde_json::json!({"uri": uri, "operation": operation, "body": body});
    let dispatch = match resource_invoke_dispatch(
        &request,
        ctx.principal_id.as_deref(),
        ctx.data_dir.as_deref(),
    ) {
        Ok(dispatch) if dispatch.scheme == scheme && dispatch.operation == operation => dispatch,
        Ok(_) => return resource_error_response("invalid_step", "agent plan step is invalid"),
        Err(_) => {
            return resource_error_response(
                "invalid_resource_invoke",
                "agent plan resource invoke was refused",
            )
        }
    };
    let own_root = crate::auth::principal_stored_localhost_root(Some(data_dir), requester_id)
        .ok()
        .is_some_and(|root| {
            dispatch.scheme == "localhost"
                && (dispatch.resource == root || dispatch.resource.starts_with(&format!("{root}/")))
        });
    // The owner's yes to a question is for one run of that one model.
    let one_use = own_root || owner_file || asks_model;
    if private && (!one_use || ctx.stop.as_ref().is_some_and(|stop| stop.guest.is_some())) {
        return resource_error_response("plan_file_not_named", "this plan cannot open that file");
    }
    let token = if one_use {
        // The retained record binds this one-use grant to its exact approved
        // scheme, operation and body hash; the bridge consumes it on send.
        // The stop flag is read while this lock is held, and the token id is
        // noted before the lock is released. end_instance raises that flag
        // before it takes the same lock to revoke, so an ended instance
        // cannot mint a token this revoke misses.
        let mut one_use = plan_one_use().lock().unwrap_or_else(|err| err.into_inner());
        if instance_has_ended(&ctx) {
            return stopped_before_send();
        }
        let token = ctx.capability_manager.issue_for_principal_did(
            &ctx.capsule_id,
            ctx.principal_did.clone(),
            ResourceId::new(&dispatch.resource),
            dispatch.required_action,
            elastos_runtime::capability::TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        let token = match token {
            Ok(token) => token,
            Err(_) => return resource_error_response("not_signed", NOBODY_SIGNED),
        };
        if let Some(dir) = ctx.data_dir.as_deref() {
            let key = PlanUseKey {
                data_dir: dir.to_path_buf(),
                capsule_id: ctx.capsule_id.clone(),
            };
            one_use.entry(key).or_default().push(*token.id());
        }
        drop(one_use);
        #[cfg(test)]
        AGENT_PLAN_ONE_USE_TOKENS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap()
            .insert(
                request_id.to_string(),
                (ctx.capability_manager.clone(), token.clone()),
            );
        if instance_has_ended(&ctx) {
            return stopped_before_send();
        }
        token
    } else {
        let mut granted = None;
        for request in ctx.pending_store.list_requests().await {
            if request.session_id.0 != ctx.capsule_id {
                continue;
            }
            let Some(token) = request.granted_token() else {
                continue;
            };
            if token.action() == dispatch.required_action
                && ResourceId::new(&dispatch.resource).matches(token.resource())
                && ctx
                    .capability_manager
                    .can_still_validate_for_principal(
                        token,
                        &ctx.capsule_id,
                        ctx.principal_did.as_deref(),
                    )
                    .await
            {
                granted = Some(token.clone());
                break;
            }
        }
        let Some(token) = granted else {
            return resource_error_response(
                "needs_admin_grant",
                "agent needs an admin capability grant for this resource",
            );
        };
        token
    };
    let registered = if one_use {
        match register_one_use_grant(
            &ctx,
            &token,
            &dispatch.resource,
            dispatch.required_action,
            request_id,
        )
        .await
        {
            Ok(pending_id) => Some((token.clone(), pending_id)),
            Err(()) => {
                let _ = ctx
                    .capability_manager
                    .revoke(*token.id(), "grant not registered")
                    .await;
                return resource_error_response(
                    "capability_denied",
                    "agent plan grant was not registered",
                );
            }
        }
    } else {
        None
    };
    // Held across the dispatch. A return revokes it when the effect did not
    // succeed. A drop, from the timeout or a panic, leaves it to be revoked
    // when that outcome is recorded.
    let held = registered.map(|(token, pending_id)| HeldPlanGrant {
        request_id: request_id.to_string(),
        grant: Some(AbandonedPlanGrant {
            manager: Arc::clone(&ctx.capability_manager),
            store: Arc::clone(&ctx.pending_store),
            token,
            pending_id,
            refused: false,
            revoking: false,
            ready: Arc::new(tokio::sync::watch::channel(0).0),
        }),
    });
    #[cfg(all(test, unix))]
    pause_plan_dispatch(request_id, PlanDispatchPoint::AfterToken).await;
    let request = serde_json::json!({
        "uri": uri,
        "operation": operation,
        "body": body,
        "token": encode_bridge_capability_token(&token),
    });
    let step = PlanStep {
        request_id: request_id.to_string(),
        owner_id: owner_id.to_string(),
        requester_id: requester_id.to_string(),
        capsule_id: capsule_id.to_string(),
        data_dir: data_dir.to_path_buf(),
        book: ctx.plan_book.clone(),
        asks_model: asks_model.then(|| step["revision"].as_str().unwrap_or_default().into()),
        private,
    };
    let response = PLAN_STEP
        .scope(step, authorize_and_dispatch_resource_invoke(&request, &ctx))
        .await;
    if let Some(held) = held {
        // The grant stays in the guard across this await. A timeout or abort
        // while it is running still drops the guard, so the grant is abandoned
        // and revoked once.
        if let Some(grant) = held.grant.as_ref() {
            #[cfg(all(test, unix))]
            pause_plan_dispatch(request_id, PlanDispatchPoint::Revoke).await;
            if plan_effect_succeeded(&response) {
                // The token was counted by validate. The pending record must
                // leave Granted: Stop's settle writes every still-granted
                // token into a list of 256, and a longer run fills it.
                grant
                    .store
                    .revoke_request_by(
                        &grant.pending_id,
                        "one-use plan grant spent",
                        elastos_runtime::capability::pending::Settler::Runtime,
                    )
                    .await;
            } else {
                let reason = response
                    .get("code")
                    .and_then(|value| value.as_str())
                    .filter(|code| !code.is_empty())
                    .unwrap_or("plan effect did not succeed");
                revoke_plan_grant(
                    &grant.manager,
                    &grant.store,
                    &grant.token,
                    &grant.pending_id,
                    reason,
                )
                .await;
            }
        }
        held.keep();
    }
    response
}

#[derive(Clone)]
pub(crate) struct ModelOfferBound {
    tokens: u64,
    revision: String,
}

#[derive(Clone)]
pub(crate) struct ModelDispatchBudget {
    pub(crate) agent: AgentKey,
    pub(crate) account: Arc<ModelBudget>,
    pub(crate) offers: Arc<StdRwLock<HashMap<String, ModelOfferBound>>>,
}

/// Spawn a resource bridge handler for a microVM capsule.
///
/// Listens on a Unix socket that crosvm serial port 2 connects to.
/// Must be called BEFORE starting the VM so the socket exists when crosvm launches.
/// Reads `RequestEnvelope` JSON lines, dispatches to providers,
/// writes `ResponseEnvelope` JSON lines back.
#[cfg(unix)]
pub async fn spawn_resource_bridge(
    socket_path: &Path,
    _provider_registry: Arc<ProviderRegistry>,
    _session_token: String,
    bridge_ctx: Option<BridgeContext>,
) -> Result<()> {
    // Remove stale socket and create a listener BEFORE crosvm starts.
    // crosvm --serial type=unix-stream connects to this socket on launch.
    let _ = tokio::fs::remove_file(socket_path).await;
    let listener = tokio::net::UnixListener::bind(socket_path)
        .context("Failed to bind microVM resource bridge socket")?;

    let socket_display = socket_path.display().to_string();
    let ctx = bridge_ctx;

    // Accept one bidirectional connection in background — crosvm connects when
    // the VM boots. The supported contract is a single `unix-stream` socket
    // with `input-unix-stream` enabled on the crosvm side.
    tokio::spawn(async move {
        let (stream, _) = match listener.accept().await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("Resource bridge accept failed: {}", e);
                return;
            }
        };
        tracing::info!(
            "Resource microVM bridge: bidirectional connection accepted for {}",
            socket_display
        );
        serve_resource_connection(stream, ctx).await;
        tracing::info!("Resource bridge closed for {}", socket_display);
    });

    Ok(())
}

#[cfg(unix)]
async fn serve_resource_connection(stream: tokio::net::UnixStream, ctx: Option<BridgeContext>) {
    let (reader, writer) = stream.into_split();
    serve_guest_frames(reader, writer, &ctx, GUEST_FRAME_TIMEOUT).await;
}

/// Time a guest has to finish a frame, counted from the moment the bridge
/// first sees a byte of it. The wait for that first byte is not limited when
/// nothing is buffered: between frames the bridge keeps no frame buffer.
#[cfg(unix)]
const GUEST_FRAME_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(unix)]
fn guest_policy(frame_timeout: Duration) -> FramePolicy {
    FramePolicy {
        max_bytes: MAX_RESOURCE_FRAME_BYTES,
        cap_mode: CapMode::WireIncludingNewline,
        frame_timeout,
        idle_policy: IdlePolicy::WaitWithoutDeadline,
        oversize_policy: OversizePolicy::FailImmediately,
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TokioInstant(tokio::time::Instant);

#[cfg(unix)]
impl FrameInstant for TokioInstant {
    fn now() -> Self {
        Self(tokio::time::Instant::now())
    }

    fn add(self, timeout: Duration) -> Self {
        Self(self.0 + timeout)
    }
}

#[cfg(unix)]
struct TokioRt;

#[cfg(unix)]
impl AsyncRuntime for TokioRt {
    type Instant = TokioInstant;

    async fn timeout_at<F: std::future::Future>(
        deadline: Self::Instant,
        fut: F,
    ) -> Result<F::Output, ()> {
        tokio::time::timeout_at(deadline.0, fut)
            .await
            .map_err(|_| ())
    }

    async fn yield_now() {
        tokio::task::yield_now().await;
    }
}

#[cfg(unix)]
struct TokioRead<R>(R);

#[cfg(unix)]
impl<R: tokio::io::AsyncRead + Unpin> AsyncRead for TokioRead<R> {
    fn poll_read(
        &mut self,
        cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let mut read_buf = tokio::io::ReadBuf::new(buf);
        match std::pin::Pin::new(&mut self.0).poll_read(cx, &mut read_buf) {
            std::task::Poll::Ready(Ok(())) => std::task::Poll::Ready(Ok(read_buf.filled().len())),
            std::task::Poll::Ready(Err(error)) => std::task::Poll::Ready(Err(error)),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

#[cfg(unix)]
struct TokioWrite<W>(W);

#[cfg(unix)]
impl<W: tokio::io::AsyncWrite + Unpin> AsyncWrite for TokioWrite<W> {
    fn poll_write(
        &mut self,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
}

#[cfg(unix)]
enum GuestFrame {
    Line,
    TooLarge,
    Incomplete,
    Timeout,
    Closed,
}

#[cfg(unix)]
async fn read_guest_frame<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut AsyncFrameReader<TokioRead<R>, TokioInstant>,
    line: &mut Vec<u8>,
    frame_timeout: Duration,
) -> GuestFrame {
    *line = Vec::new();
    match reader
        .next_frame::<TokioRt>(&guest_policy(frame_timeout))
        .await
    {
        FrameOutcome::Frame(bytes) => {
            *line = bytes;
            GuestFrame::Line
        }
        FrameOutcome::TooLarge => GuestFrame::TooLarge,
        FrameOutcome::Timeout => GuestFrame::Timeout,
        FrameOutcome::Incomplete => GuestFrame::Incomplete,
        FrameOutcome::Eof | FrameOutcome::Io(_) => GuestFrame::Closed,
    }
}

#[cfg(unix)]
async fn write_guest_reply<W: AsyncWrite + Send>(
    writer: &mut W,
    bytes: &[u8],
) -> std::io::Result<()> {
    writer.write_all(bytes).await?;
    writer.flush().await
}

#[cfg(unix)]
async fn serve_guest_frames(
    reader: impl tokio::io::AsyncRead + Unpin,
    writer: impl tokio::io::AsyncWrite + Unpin + Send,
    ctx: &Option<BridgeContext>,
    frame_timeout: Duration,
) {
    let mut frame = Vec::new();
    serve_guest_frames_with_buf(reader, writer, ctx, frame_timeout, &mut frame).await;
}

#[cfg(unix)]
async fn serve_guest_frames_with_buf(
    reader: impl tokio::io::AsyncRead + Unpin,
    writer: impl tokio::io::AsyncWrite + Unpin + Send,
    ctx: &Option<BridgeContext>,
    frame_timeout: Duration,
    frame: &mut Vec<u8>,
) {
    let mut reader = AsyncFrameReader::<_, TokioInstant>::new(TokioRead(reader));
    let mut writer = TokioWrite(writer);
    loop {
        let read = read_guest_frame(&mut reader, frame, frame_timeout).await;
        let response = match read {
            GuestFrame::Line => {
                let Ok(line) = std::str::from_utf8(frame) else {
                    tracing::warn!("Resource bridge: invalid UTF-8 frame, closing");
                    break;
                };
                match reader
                    .watch_while::<TokioRt, _>(handle_request(line, ctx))
                    .await
                {
                    Ok(resp) => {
                        tracing::debug!(
                            "[serial-bridge] handled request id={}",
                            resp.get("id").and_then(|value| value.as_u64()).unwrap_or(0)
                        );
                        resp
                    }
                    Err(e) => {
                        tracing::warn!("[serial-bridge] error: {}", e);
                        serde_json::json!({
                            "id": 0,
                            "response": {"type": "error", "code": "bridge_error", "message": e.to_string()}
                        })
                    }
                }
            }
            GuestFrame::Closed => break,
            refused => {
                let error = match refused {
                    GuestFrame::TooLarge => request_too_large_envelope(),
                    GuestFrame::Incomplete => bridge_error_envelope(
                        0,
                        "incomplete_request",
                        "Resource frame ended before the newline",
                    ),
                    _ => bridge_error_envelope(
                        0,
                        "request_timeout",
                        "Resource frame was not finished in time",
                    ),
                };
                tracing::warn!("Resource bridge: frame refused, closing");
                let error = serialize_bridge_response(error);
                let _ = write_guest_reply(&mut writer, &error).await;
                break;
            }
        };
        *frame = Vec::new();

        let bytes = serialize_bridge_response(response);
        let sent = reader
            .watch_while::<TokioRt, _>(write_guest_reply(&mut writer, &bytes))
            .await;
        if sent.is_err() {
            break;
        }
    }
}

#[cfg(all(test, unix))]
mod guest_frame_tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::ReadBuf;
    use tokio::time::Instant;

    // The bridge measures a frame on Tokio time. A test whose peer waits on it
    // too stops that clock, so a busy machine adds nothing to any wait. Only
    // the two readers that hold their thread to be late keep real time.
    const SHORT: Duration = Duration::from_millis(300);

    /// Five seconds for `work`. Tokio time stands still while a broken bridge
    /// reads on without a wait, so its turns are counted too.
    async fn in_time<T>(work: impl Future<Output = T>) -> Result<T, tokio::time::error::Elapsed> {
        let mut work = std::pin::pin!(work);
        let mut turns = 0;
        let counted = std::future::poll_fn(|cx| {
            turns += 1;
            assert!(turns <= 1000, "the bridge reads on without an end");
            work.as_mut().poll(cx)
        });
        tokio::time::timeout(Duration::from_secs(5), counted).await
    }

    /// Always Ready: each read sleeps, then returns the next chunk, then `fill`
    /// bytes forever once the chunks run out (or EOF when `fill` is None).
    struct ReadyReader {
        chunks: std::collections::VecDeque<&'static [u8]>,
        fill: Option<u8>,
        pause: Duration,
        total: usize,
    }

    impl tokio::io::AsyncRead for ReadyReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            std::thread::sleep(self.pause);
            let n = match (self.chunks.pop_front(), self.fill) {
                (Some(chunk), _) => {
                    buf.put_slice(chunk);
                    chunk.len()
                }
                (None, Some(byte)) => {
                    let n = buf.remaining();
                    buf.initialize_unfilled().fill(byte);
                    buf.advance(n);
                    n
                }
                (None, None) => 0,
            };
            self.total += n;
            Poll::Ready(Ok(()))
        }
    }

    async fn read_with(
        reader: &mut AsyncFrameReader<TokioRead<impl tokio::io::AsyncRead + Unpin>, TokioInstant>,
        line: &mut Vec<u8>,
    ) -> GuestFrame {
        in_time(read_guest_frame(reader, line, SHORT))
            .await
            .expect("frame read must end at its own deadline")
    }

    fn frame_reader<R: tokio::io::AsyncRead + Unpin>(
        reader: R,
    ) -> AsyncFrameReader<TokioRead<R>, TokioInstant> {
        AsyncFrameReader::new(TokioRead(reader))
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_refuses_one_byte_over_without_storing_it() {
        let mut input = vec![b'a'; MAX_RESOURCE_FRAME_BYTES - 1];
        input.push(b'\n');
        input.extend(vec![b'b'; MAX_RESOURCE_FRAME_BYTES]);
        input.extend(b"\nok\n");
        let mut reader = frame_reader(input.as_slice());
        let mut line = Vec::new();
        assert!(matches!(
            read_with(&mut reader, &mut line).await,
            GuestFrame::Line
        ));
        assert_eq!(line.len(), MAX_RESOURCE_FRAME_BYTES);
        let over = read_with(&mut reader, &mut line).await;
        assert!(matches!(over, GuestFrame::TooLarge));
        assert!(line.capacity() <= MAX_RESOURCE_FRAME_BYTES);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_endless_line_is_refused_at_the_limit() {
        let source = ReadyReader {
            chunks: Default::default(),
            fill: Some(b'x'),
            pause: Duration::from_millis(1),
            total: 0,
        };
        let mut reader = frame_reader(source);
        let mut line = Vec::new();
        let frame = in_time(read_guest_frame(
            &mut reader,
            &mut line,
            Duration::from_secs(1),
        ))
        .await
        .expect("an endless line must be refused");
        assert!(matches!(frame, GuestFrame::TooLarge));
        let read = reader.get_mut().0.total;
        let limit = MAX_RESOURCE_FRAME_BYTES + 2 * elastos_common::bounded_line::READ_BUF_BYTES;
        assert!(read > MAX_RESOURCE_FRAME_BYTES && read <= limit, "{read}");
        assert!(line.capacity() <= MAX_RESOURCE_FRAME_BYTES);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_silent_peer_times_out() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(64);
        tx.write_all(b"{\"id\":1").await.unwrap();
        let mut reader = frame_reader(rx);
        let mut line = Vec::new();
        let start = Instant::now();
        let frame = read_with(&mut reader, &mut line).await;
        let elapsed = start.elapsed();
        assert!(matches!(frame, GuestFrame::Timeout));
        assert!(elapsed >= SHORT, "timed out too soon: {elapsed:?}");
        assert!(elapsed < SHORT * 5, "timed out too late: {elapsed:?}");
        drop(tx);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_trickle_cannot_extend_deadline() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(64);
        let trickle = tokio::spawn(async move {
            for _ in 0..60 {
                if tx.write_all(b"a").await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        let mut reader = frame_reader(rx);
        let mut line = Vec::new();
        let start = Instant::now();
        let frame = read_with(&mut reader, &mut line).await;
        let elapsed = start.elapsed();
        drop(reader);
        trickle.await.unwrap();
        assert!(matches!(frame, GuestFrame::Timeout));
        assert!(
            elapsed < SHORT * 3,
            "trickle extended the deadline: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn guest_frame_finished_after_deadline_is_refused() {
        // Each chunk takes 200 ms and the reader never returns Pending, so the
        // newline lands after the 300 ms frame deadline.
        let source = ReadyReader {
            chunks: [&b"{"[..], &b"}"[..], &b"\n"[..]].into_iter().collect(),
            fill: None,
            pause: Duration::from_millis(200),
            total: 0,
        };
        let mut reader = frame_reader(source);
        let mut line = Vec::new();
        let frame = read_with(&mut reader, &mut line).await;
        assert!(matches!(frame, GuestFrame::Timeout));
    }

    /// Writer whose first write waits `pause`, like a slow first request.
    struct SlowFirstWrite {
        out: Vec<u8>,
        pause: Duration,
        sleep: Option<Pin<Box<tokio::time::Sleep>>>,
        waited: bool,
    }

    impl tokio::io::AsyncWrite for SlowFirstWrite {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            if !self.waited {
                let pause = self.pause;
                let sleep = self
                    .sleep
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(pause)));
                std::task::ready!(sleep.as_mut().poll(cx));
                self.waited = true;
            }
            self.out.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    const REQUEST: &[u8] =
        b"{\"id\":7,\"request\":{\"type\":\"launch_capsule\",\"cid\":\"QmExample\",\"config\":{}}}\n";

    /// Serve until the bridge closes. The first reply takes PAUSE; the next
    /// frame starts during it and then stalls, so its deadline must be counted
    /// from when its bytes arrived, not from after that reply.
    async fn next_frame_deadline(second_write_after: Option<Duration>) {
        use tokio::io::AsyncWriteExt;
        const PAUSE: Duration = Duration::from_millis(1000);
        const FRAME: Duration = Duration::from_millis(600);
        let (mut tx, rx) = tokio::io::duplex(1 << 12);
        let feed = tokio::spawn(async move {
            match second_write_after {
                None => tx
                    .write_all(&[REQUEST, b"{\"id\":8"].concat())
                    .await
                    .unwrap(),
                Some(after) => {
                    tx.write_all(REQUEST).await.unwrap();
                    tokio::time::sleep(after).await;
                    tx.write_all(b"{\"id\":8").await.unwrap();
                }
            }
            tx
        });
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: PAUSE,
            sleep: None,
            waited: false,
        };
        let start = Instant::now();
        in_time(serve_guest_frames(rx, &mut writer, &None, FRAME))
            .await
            .expect("bridge must close a stalled frame");
        let elapsed = start.elapsed();
        drop(feed.await.unwrap());
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
        assert_eq!(replies[1]["response"]["code"], "request_timeout");
        assert!(elapsed >= PAUSE, "first reply was not slow: {elapsed:?}");
        assert!(
            elapsed < PAUSE + FRAME,
            "next frame got a fresh deadline after the first reply: {elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_deadline_counts_from_bytes_sent_with_previous_request() {
        next_frame_deadline(None).await;
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_deadline_counts_from_bytes_sent_during_previous_reply() {
        next_frame_deadline(Some(Duration::from_millis(100))).await;
    }

    /// One write carries two complete requests and a stalled third frame.
    /// The third frame's clock starts when those bytes arrived, not after
    /// the second reply.
    #[tokio::test(start_paused = true)]
    async fn guest_frame_deadline_keeps_first_observation_across_buffered_frames() {
        use tokio::io::AsyncWriteExt;
        // First reply is slower than an instant handle, but shorter than FRAME,
        // so the complete second request is still inside the original deadline.
        const PAUSE: Duration = Duration::from_millis(400);
        const FRAME: Duration = Duration::from_millis(600);
        const REQUEST2: &[u8] =
            b"{\"id\":8,\"request\":{\"type\":\"launch_capsule\",\"cid\":\"QmExample\",\"config\":{}}}\n";
        let (mut tx, rx) = tokio::io::duplex(1 << 12);
        let feed = tokio::spawn(async move {
            tx.write_all(&[REQUEST, REQUEST2, b"{\"id\":9"].concat())
                .await
                .unwrap();
            tx
        });
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: PAUSE,
            sleep: None,
            waited: false,
        };
        let start = Instant::now();
        in_time(serve_guest_frames(rx, &mut writer, &None, FRAME))
            .await
            .expect("bridge must close a stalled frame");
        let elapsed = start.elapsed();
        drop(feed.await.unwrap());
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
        assert_eq!(replies[1]["id"], 8);
        assert_eq!(replies[2]["response"]["code"], "request_timeout");
        assert!(elapsed >= PAUSE, "first reply was not slow: {elapsed:?}");
        assert!(
            elapsed < PAUSE + FRAME - Duration::from_millis(100),
            "later buffered frame got a fresh deadline: {elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn guest_bridge_answers_oversize_and_closes() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(1 << 16);
        let feed = tokio::spawn(async move {
            let big = "x".repeat(MAX_RESOURCE_FRAME_BYTES);
            tx.write_all(big.as_bytes()).await.unwrap();
            // The bridge may have closed by now, and serves nothing after the refusal.
            let next =
                r#"{"id":7,"request":{"type":"launch_capsule","cid":"QmExample","config":{}}}"#;
            let _ = tx.write_all(format!("\n{next}\n").as_bytes()).await;
        });
        let mut out = Vec::new();
        in_time(serve_guest_frames(rx, &mut out, &None, SHORT))
            .await
            .expect("bridge must close after an oversized frame");
        feed.await.unwrap();
        let replies: Vec<serde_json::Value> = out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0]["response"]["code"], "request_too_large");
    }

    #[tokio::test]
    async fn guest_frame_interrupted_loop_still_hits_deadline() {
        struct InterruptedAfterStart {
            started: bool,
            interrupts: usize,
        }
        impl tokio::io::AsyncRead for InterruptedAfterStart {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                if !self.started {
                    self.started = true;
                    buf.put_slice(b"{");
                    return Poll::Ready(Ok(()));
                }
                if self.interrupts >= 40 {
                    return Poll::Ready(Err(std::io::Error::other(
                        "interrupted loop passed the deadline",
                    )));
                }
                self.interrupts += 1;
                std::thread::sleep(Duration::from_millis(20));
                Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::Interrupted)))
            }
        }
        let mut reader = frame_reader(InterruptedAfterStart {
            started: false,
            interrupts: 0,
        });
        let mut line = Vec::new();
        let frame = read_with(&mut reader, &mut line).await;
        assert!(matches!(frame, GuestFrame::Timeout));
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_watch_ignores_interrupted_without_starting_deadline() {
        const PAUSE: Duration = Duration::from_millis(150);
        const IDLE: Duration = Duration::from_millis(500);
        struct InterruptedThenIdle {
            stage: u8,
            sleep: Option<Pin<Box<tokio::time::Sleep>>>,
        }
        impl tokio::io::AsyncRead for InterruptedThenIdle {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                match self.stage {
                    0 => {
                        self.stage = 1;
                        buf.put_slice(REQUEST);
                        Poll::Ready(Ok(()))
                    }
                    1 => {
                        self.stage = 2;
                        Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::Interrupted)))
                    }
                    2 => {
                        let sleep = self
                            .sleep
                            .get_or_insert_with(|| Box::pin(tokio::time::sleep(IDLE)));
                        std::task::ready!(sleep.as_mut().poll(cx));
                        self.stage = 3;
                        buf.put_slice(REQUEST);
                        Poll::Ready(Ok(()))
                    }
                    _ => Poll::Ready(Ok(())),
                }
            }
        }
        let reader = InterruptedThenIdle {
            stage: 0,
            sleep: None,
        };
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: PAUSE,
            sleep: None,
            waited: false,
        };
        in_time(serve_guest_frames(reader, &mut writer, &None, SHORT))
            .await
            .expect("bridge must finish cleanly");
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
        assert_eq!(replies[1]["id"], 7);
        assert_eq!(replies[1]["response"]["code"], "not_capsule_kernel_abi");
    }

    /// Frame 2 starts at T0 with Frame 1 and refills at T1 with its newline
    /// plus Frame 3's start. Frame 3 finishes after T0+T and before T1+T.
    #[tokio::test(start_paused = true)]
    async fn guest_frame_refill_provenance() {
        use tokio::io::AsyncWriteExt;
        const FRAME: Duration = Duration::from_millis(800);
        const REQUEST2: &[u8] =
            b"{\"id\":8,\"request\":{\"type\":\"launch_capsule\",\"cid\":\"QmExample\",\"config\":{}}}";
        const REQUEST3: &[u8] =
            b"{\"id\":9,\"request\":{\"type\":\"launch_capsule\",\"cid\":\"QmExample\",\"config\":{}}}\n";
        let (mut tx, rx) = tokio::io::duplex(1 << 12);
        let feed = tokio::spawn(async move {
            tx.write_all(&[REQUEST, REQUEST2].concat()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(560)).await;
            tx.write_all(b"\n{\"id\":9").await.unwrap();
            tokio::time::sleep(Duration::from_millis(480)).await;
            tx.write_all(&REQUEST3[b"{\"id\":9".len()..]).await.unwrap();
        });
        let mut out = Vec::new();
        in_time(serve_guest_frames(rx, &mut out, &None, FRAME))
            .await
            .expect("bridge must finish Frame 3");
        feed.await.unwrap();
        let replies: Vec<serde_json::Value> = out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert!(
            replies.len() >= 3,
            "Frame 3 was refused after a mid-frame refill: {replies:?}"
        );
        assert_eq!(replies[0]["id"], 7);
        assert_eq!(replies[1]["id"], 8);
        assert_eq!(replies[2]["id"], 9);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_watch_eof_during_slow_reply_closes_cleanly() {
        use tokio::io::AsyncWriteExt;
        const PAUSE: Duration = Duration::from_millis(600);
        let (mut tx, rx) = tokio::io::duplex(1 << 12);
        tx.write_all(REQUEST).await.unwrap();
        drop(tx);
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: PAUSE,
            sleep: None,
            waited: false,
        };
        in_time(serve_guest_frames(rx, &mut writer, &None, SHORT))
            .await
            .expect("bridge must close cleanly on EOF");
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
    }

    #[test]
    fn guest_policy_matches_security_claims() {
        use elastos_common::bounded_line::READ_BUF_BYTES;

        let security_md = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../SECURITY.md"),
        )
        .expect("read SECURITY.md");

        fn matches_security_doc(doc: &str, policy: &FramePolicy, read_buf_bytes: usize) -> bool {
            if policy.max_bytes == 0
                || !policy.max_bytes.is_multiple_of(1024 * 1024)
                || policy.frame_timeout.subsec_nanos() != 0
                || read_buf_bytes == 0
                || !read_buf_bytes.is_multiple_of(1024)
            {
                return false;
            }
            let Some(after) = doc.split_once("### I/O bridge line reads are bounded while reading")
            else {
                return false;
            };
            let section = after.1.split("\n### ").next().unwrap_or(after.1);
            let normalized = section.split_whitespace().collect::<Vec<_>>().join(" ");
            let expected_policy = format!(
                "The microVM resource bridge (`{:?}`, `{:?}`, `{:?}`, {} seconds, {} MiB of wire bytes including the newline)",
                policy.cap_mode,
                policy.idle_policy,
                policy.oversize_policy,
                policy.frame_timeout.as_secs(),
                policy.max_bytes / (1024 * 1024),
            );
            let expected_buf = format!("holds its {} KiB read buffer", read_buf_bytes / 1024);
            normalized.contains(&expected_policy) && normalized.contains(&expected_buf)
        }

        let policy = guest_policy(GUEST_FRAME_TIMEOUT);
        // Independent literal checks matching SECURITY.md (not the module constants).
        assert_eq!(policy.max_bytes, 1_048_576);
        assert_eq!(policy.cap_mode, CapMode::WireIncludingNewline);
        assert_eq!(policy.frame_timeout, Duration::from_secs(10));
        assert_eq!(policy.idle_policy, IdlePolicy::WaitWithoutDeadline);
        assert_eq!(policy.oversize_policy, OversizePolicy::FailImmediately);
        assert_eq!(READ_BUF_BYTES, 8 * 1024);

        assert!(matches_security_doc(&security_md, &policy, READ_BUF_BYTES));
        // Self-test: drift in either code or SECURITY.md fails the check.
        assert!(!matches_security_doc(
            &security_md,
            &FramePolicy {
                frame_timeout: Duration::from_secs(11),
                ..policy
            },
            READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md,
            &FramePolicy {
                max_bytes: 2 * 1_048_576,
                ..policy
            },
            READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md.replace(
                "10 seconds, 1 MiB of wire bytes including the newline",
                "30 seconds, 1 MiB of wire bytes including the newline",
            ),
            &policy,
            READ_BUF_BYTES,
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_complete_pipelined_frame_survives_slow_write() {
        use tokio::io::AsyncWriteExt;
        const PAUSE: Duration = Duration::from_millis(800);
        const FRAME: Duration = Duration::from_millis(600);
        const REQUEST2: &[u8] =
            b"{\"id\":8,\"request\":{\"type\":\"launch_capsule\",\"cid\":\"QmExample\",\"config\":{}}}\n";
        let (mut tx, rx) = tokio::io::duplex(1 << 12);
        tx.write_all(&[REQUEST, REQUEST2].concat()).await.unwrap();
        drop(tx);
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: PAUSE,
            sleep: None,
            waited: false,
        };
        in_time(serve_guest_frames(rx, &mut writer, &None, FRAME))
            .await
            .expect("complete second frame must be accepted");
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
        assert_eq!(replies[1]["id"], 8);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_idle_peer_waits_without_deadline() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(128);
        let feed = tokio::spawn(async move {
            tokio::time::sleep(SHORT + SHORT / 5).await;
            tx.write_all(REQUEST).await.unwrap();
        });
        let mut out = Vec::new();
        in_time(serve_guest_frames(rx, &mut out, &None, SHORT))
            .await
            .expect("idle guest must still be served");
        feed.await.unwrap();
        let reply: serde_json::Value =
            serde_json::from_slice(out.split(|b| *b == b'\n').next().unwrap()).unwrap();
        assert_eq!(reply["id"], 7);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_watch_read_error_during_slow_reply() {
        struct ResetOnce {
            stage: u8,
        }
        impl tokio::io::AsyncRead for ResetOnce {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                match self.stage {
                    0 => {
                        self.stage = 1;
                        buf.put_slice(REQUEST);
                        Poll::Ready(Ok(()))
                    }
                    1 => {
                        self.stage = 2;
                        Poll::Ready(Err(std::io::Error::from(
                            std::io::ErrorKind::ConnectionReset,
                        )))
                    }
                    _ => panic!("polled after read-error latch"),
                }
            }
        }
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: Duration::from_millis(200),
            sleep: None,
            waited: false,
        };
        in_time(serve_guest_frames(
            ResetOnce { stage: 0 },
            &mut writer,
            &None,
            SHORT,
        ))
        .await
        .expect("bridge must close after a latched read error");
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_zero_idle_frame_memory() {
        struct BrokenPipeWriter;
        impl tokio::io::AsyncWrite for BrokenPipeWriter {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                _buf: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)))
            }
            fn poll_flush(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_shutdown(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        // Production must drop the 1 MiB frame buffer before write_guest_reply,
        // even when the loop exits before calling read_guest_frame a second time.
        let prefix =
            br#"{"id":7,"request":{"type":"launch_capsule","cid":"QmExample","config":{}}}"#;
        let mut padded = prefix.to_vec();
        padded.resize(MAX_RESOURCE_FRAME_BYTES - 1, b' ');
        padded.push(b'\n');
        let mut frame = Vec::new();
        serve_guest_frames_with_buf(
            padded.as_slice(),
            BrokenPipeWriter,
            &None,
            SHORT,
            &mut frame,
        )
        .await;
        assert_eq!(frame.capacity(), 0);

        // read_guest_frame must also drop a prior 1 MiB frame buffer on entry
        // rather than reusing its capacity while waiting or on close.
        let mut input = vec![b'a'; MAX_RESOURCE_FRAME_BYTES - 1];
        input.push(b'\n');
        let mut reader = frame_reader(input.as_slice());
        let mut line = Vec::new();
        assert!(matches!(
            read_with(&mut reader, &mut line).await,
            GuestFrame::Line
        ));
        assert_eq!(line.len(), MAX_RESOURCE_FRAME_BYTES);
        assert!(line.capacity() >= MAX_RESOURCE_FRAME_BYTES);
        assert!(matches!(
            read_with(&mut reader, &mut line).await,
            GuestFrame::Closed
        ));
        assert_eq!(line.capacity(), 0);
        assert_eq!(reader.buffered_len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn guest_frame_interrupted_storm_while_watching() {
        struct InterruptWatch {
            stage: u8,
        }
        impl tokio::io::AsyncRead for InterruptWatch {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                match self.stage {
                    0 => {
                        self.stage = 1;
                        buf.put_slice(REQUEST);
                        Poll::Ready(Ok(()))
                    }
                    1 => {
                        self.stage = 2;
                        Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::Interrupted)))
                    }
                    2 => {
                        self.stage = 3;
                        Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::Interrupted)))
                    }
                    _ => Poll::Ready(Ok(())),
                }
            }
        }
        let mut writer = SlowFirstWrite {
            out: Vec::new(),
            pause: Duration::from_millis(150),
            sleep: None,
            waited: false,
        };
        in_time(serve_guest_frames(
            InterruptWatch { stage: 0 },
            &mut writer,
            &None,
            SHORT,
        ))
        .await
        .expect("watch must let the reply finish during an interrupt storm");
        let replies: Vec<serde_json::Value> = writer
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert!(!replies.is_empty(), "{replies:?}");
        assert_eq!(replies[0]["id"], 7);
    }
}

#[cfg(windows)]
pub async fn spawn_resource_bridge(
    _socket_path: &Path,
    _provider_registry: Arc<ProviderRegistry>,
    _session_token: String,
    _bridge_ctx: Option<BridgeContext>,
) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "microVM resource bridge is unsupported on Windows",
    )
    .into())
}

/// Parse an action string into a capability Action.
/// Returns None for unrecognized actions instead of silently defaulting.
fn parse_action(s: &str) -> Option<elastos_runtime::capability::Action> {
    use elastos_runtime::capability::Action;
    Some(match s.to_lowercase().as_str() {
        "read" => Action::Read,
        "write" => Action::Write,
        "execute" => Action::Execute,
        "message" => Action::Message,
        "delete" => Action::Delete,
        "admin" => Action::Admin,
        "buy" => Action::Buy,
        _ => return None,
    })
}

fn is_runtime_control_request(request_type: &str) -> bool {
    matches!(
        request_type,
        "list_capsules"
            | "launch_capsule"
            | "stop_capsule"
            | "grant_capability"
            | "revoke_capability"
            | "send_message"
            | "receive_messages"
            | "fetch_content"
            | "storage_read"
            | "storage_write"
            | "provider_call"
    )
}

struct ResourceInvokeDispatch {
    scheme: String,
    operation: String,
    request: serde_json::Value,
    resource: String,
    required_action: Action,
    use_spent: bool,
}

/// Why the bridge cannot turn a `resource_invoke` into a provider request.
///
/// `code` is the caller-visible error code; `message` keeps the free-form
/// detail the bridge has always reported.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResourceInvokeError {
    code: &'static str,
    message: String,
}

impl ResourceInvokeError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<String> for ResourceInvokeError {
    fn from(message: String) -> Self {
        Self::new("invalid_resource_invoke", message)
    }
}

impl From<&str> for ResourceInvokeError {
    fn from(message: &str) -> Self {
        Self::new("invalid_resource_invoke", message)
    }
}

impl std::fmt::Display for ResourceInvokeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::ops::Deref for ResourceInvokeError {
    type Target = str;

    fn deref(&self) -> &str {
        &self.message
    }
}

impl PartialEq<&str> for ResourceInvokeError {
    fn eq(&self, other: &&str) -> bool {
        self.message == *other
    }
}

fn resource_invoke_dispatch(
    request: &serde_json::Value,
    principal_id: Option<&str>,
    data_dir: Option<&Path>,
) -> Result<ResourceInvokeDispatch, ResourceInvokeError> {
    let uri = request["uri"]
        .as_str()
        .ok_or_else(|| "resource_invoke missing uri".to_string())?;
    if !is_supported_resource_scheme(uri) {
        return Err("resource URI must use elastos:// or localhost://"
            .to_string()
            .into());
    }
    if is_system_only_backend_resource(uri) {
        return Err(
            "system backends are not app capabilities; use elastos://content"
                .to_string()
                .into(),
        );
    }
    let operation = request["operation"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "resource_invoke missing operation".to_string())?;
    refuse_unoffered_v2_read(operation, request, uri, principal_id, data_dir)?;
    let operation = operation.to_string();
    // Check both names independently: a body path can replace the invoke URI.
    let scope_path = |path: &str| -> Result<String, String> {
        let scoped = scope_current_user_alias(path, principal_id, data_dir)?;
        reject_localhost_parent_segments(&scoped)?;
        Ok(scoped)
    };
    let asked = scope_path(uri)?;
    let uri = canonical_resource_name(&asked)?.into_owned();

    // A reserved launch name never reaches a provider.
    if is_launch_resource(&uri) && !uri.starts_with(LAUNCH_NAMES) {
        return Err("launch names are answered by this Runtime only".into());
    }
    // The app's own process checked that it pins the command set. Home answers
    // these itself: no provider has them.
    if command_set::is_about_people(&uri) {
        if command_set::Reach::named(&uri).is_none() {
            return Err("this is not a name of the command set".into());
        }
        return Ok(ResourceInvokeDispatch {
            scheme: COMMANDS.into(),
            operation,
            request: request["body"].clone(),
            resource: uri,
            required_action: Action::Message,
            use_spent: false,
        });
    }
    let scheme = provider_scheme_for_resource_uri(&uri)?;
    let mut body = request
        .get("body")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    if scheme == "wallet" {
        if uri != WALLET_STATUS_RESOURCE || operation != "status" {
            return Err(
                "generic Wallet dispatch is limited to read-only localhost://wallet/meta/status; use the private Runtime Wallet Bus for authority-bound operations"
                    .into(),
            );
        }
        body = serde_json::json!({});
    }
    if body.is_null() {
        body = serde_json::json!({});
    }
    if !body.is_object() {
        return Err("resource_invoke body must be a JSON object"
            .to_string()
            .into());
    }
    if scheme == "object" {
        let Some(launch_principal) = principal_id else {
            return Err(ResourceInvokeError::new(
                "principal_context_required",
                "object requests require a principal-scoped launch context",
            ));
        };
        match body.get("principal_id") {
            None | Some(serde_json::Value::Null) => {
                body["principal_id"] = serde_json::Value::String(launch_principal.to_string());
            }
            Some(serde_json::Value::String(named)) if named == launch_principal => {}
            Some(_) => {
                return Err(ResourceInvokeError::new("object_principal_mismatch", "object request principal_id must match the principal this capsule was launched for"));
            }
        }
    }
    if scheme == "launch" {
        // The answer names the file as the app did.
        body["path"] = serde_json::Value::String(asked);
    }
    if scheme == "localhost" {
        if let Some(object) = body.as_object_mut() {
            object.remove("token");
        }
        let path = match body.get("path").and_then(|value| value.as_str()) {
            Some(path) => scope_path(path)?,
            None => uri.to_string(),
        };
        body["path"] = serde_json::Value::String(path);
    }
    if scheme == "chain" && body.get("network").is_none() {
        if let Some(network) = uri
            .strip_prefix("elastos://chain/")
            .and_then(|rest| rest.split('/').next())
            .filter(|network| !network.is_empty() && *network != "meta")
        {
            body["network"] = serde_json::Value::String(network.to_string());
        }
    }
    // Only the in-Runtime bridge serves the workspace. Leave the document
    // intact for the gateway's strict PutRequest decoder.
    let resource = if scheme == "assistant" {
        if uri != crate::provider_resource::ASSISTANT_WORKSPACE {
            return Err("Invalid Assistant workspace URI".into());
        }
        uri
    } else if scheme == "services" {
        // Home answers this one name. No provider has it.
        if uri != crate::provider_resource::SHARING_OFFERS {
            return Err("Invalid sharing URI".into());
        }
        uri
    } else if elastos_common::outside_service::claims_to_be(&scheme) {
        // The manifest that the owner approved says what an operation does.
        let home = data_dir.ok_or("this service needs a Home")?;
        let required_action = outside_services::calls::action(home, &scheme, &operation)
            .map_err(|why| ResourceInvokeError::new("unavailable", why))?;
        return Ok(ResourceInvokeDispatch {
            resource: outside_services::calls::resource(&scheme, &operation),
            scheme,
            operation,
            request: body,
            required_action,
            use_spent: false,
        });
    } else if scheme == "system" {
        // The same for how this Home is set up.
        if uri != crate::provider_resource::SYSTEM_HOME {
            return Err("Invalid system URI".into());
        }
        uri
    } else {
        let mut resource = build_capability_resource(&scheme, &operation, &body)?;
        if scheme == "localhost" && operation == "list" && crate::app_files::is_asked("list", &body)
        {
            // A grant for `folder/*` is one for what is in the folder.
            resource = format!("{}/*", resource.trim_end_matches('/'));
        }
        if matches!(scheme.as_str(), "people" | "chat") && uri != resource {
            return Err("this is not a name of Home's own app".into());
        }
        if scheme == "connections" && uri != resource {
            return Err("this right is for another service".into());
        }
        body["op"] = serde_json::Value::String(operation.clone());
        resource
    };
    let required_action = provider_operation_action(&scheme, &operation).ok_or_else(|| {
        format!("Unsupported provider operation action mapping: {scheme}/{operation}")
    })?;
    ensure_generic_wallet_capability(&resource, required_action)?;

    Ok(ResourceInvokeDispatch {
        scheme,
        operation,
        request: body,
        resource,
        required_action,
        use_spent: false,
    })
}

/// Whether the capsule's ceiling lets it ask for `action` on `resource`: one
/// entry must cover the resource and, when the manifest states actions (its
/// asks), list that action. `action` is one of the Runtime's action words in
/// lower case; a word that is none of them is on no ask. An entry that
/// covers the resource without the action does not stop another entry from
/// allowing it.
pub(crate) fn manifest_allows_resource(
    manifest_capabilities: &[AuthorityBound],
    resource: &str,
    action: &str,
    principal_id: Option<&str>,
    data_dir: Option<&Path>,
) -> bool {
    let requested = ResourceId::new(resource);
    manifest_capabilities.iter().any(|bound| {
        let capability = &bound.resource;
        let pattern = if is_unscoped_current_user_alias(capability) {
            match scope_current_user_alias(capability, principal_id, data_dir) {
                Ok(scoped) => scoped,
                Err(_) => return false,
            }
        } else {
            capability.clone()
        };
        let covers = requested.matches(&ResourceId::new(pattern))
            || command_set::is_on() && command_set::manifest_allows(capability, resource);
        covers && bound.allows_action(action)
    })
}

/// The refusal of a request beyond the manifest's ceiling. Under a ceiling
/// that states no action (every manifest without asks) the sentence is the
/// one it has always been, to the letter: other code matches on it. Under
/// asks it names the action as well, because the action may be what is
/// missing.
fn manifest_denied_response(
    manifest_capabilities: &[AuthorityBound],
    resource: &str,
    action: &str,
) -> serde_json::Value {
    let asks = manifest_capabilities
        .iter()
        .any(|bound| bound.actions.is_some());
    let message = match asks {
        true => format!("capsule manifest does not declare authority to {action} {resource}"),
        false => format!("capsule manifest does not declare authority for {resource}"),
    };
    resource_error_response("manifest_capability_denied", &message)
}

/// The resource as audit records and logs may name it. They outlive a guest's
/// files, and a file name can say as much as the file.
fn recorded_resource<'a>(bridge_ctx: &BridgeContext, resource: &'a str) -> &'a str {
    let guest = bridge_ctx.stop.as_ref().is_some_and(|s| s.guest.is_some());
    if guest && resource.starts_with("localhost://") {
        return "localhost://Local";
    }
    resource
}

fn emit_component_invoke_audit(
    bridge_ctx: &BridgeContext,
    audit_id: &str,
    dispatch: &ResourceInvokeDispatch,
    phase: &str,
    outcome: Option<&str>,
) {
    bridge_ctx.pending_store.audit_log().emit(
        elastos_runtime::primitives::audit::AuditEvent::Custom {
            event_type: format!("component.invoke.{phase}"),
            details: serde_json::json!({
                "audit_id": audit_id,
                "capsule_id": bridge_ctx.capsule_id,
                "resource": recorded_resource(bridge_ctx, &dispatch.resource),
                "operation": dispatch.operation,
                "outcome": outcome,
            }),
        },
    );
    if let Some(data_dir) = bridge_ctx.data_dir.as_deref() {
        if let Err(err) = record_component_invoke_event(
            data_dir,
            ComponentInvokeAudit {
                capsule_id: &bridge_ctx.capsule_id,
                principal_id: bridge_ctx.principal_id.as_deref(),
                audit_id,
                phase,
                resource: recorded_resource(bridge_ctx, &dispatch.resource),
                operation: &dispatch.operation,
                outcome: outcome.unwrap_or("pending"),
            },
        ) {
            tracing::warn!("failed to persist component invoke audit: {err}");
        }
    }
}

fn finish_component_invoke(
    bridge_ctx: &BridgeContext,
    audit_id: &str,
    dispatch: &ResourceInvokeDispatch,
    outcome: &str,
    mut response: serde_json::Value,
) -> serde_json::Value {
    emit_component_invoke_audit(bridge_ctx, audit_id, dispatch, "completed", Some(outcome));
    if let Some(object) = response.as_object_mut() {
        object.insert(
            "audit".to_string(),
            serde_json::Value::String(audit_id.to_string()),
        );
        if dispatch.use_spent {
            object.insert("use_spent".into(), serde_json::Value::Bool(true));
        }
    }
    response
}

struct CheckedInvoke {
    dispatch: ResourceInvokeDispatch,
    audit_id: String,
    token: CapabilityToken,
}

/// A managed Home keeps principal records and protected objects in its
/// parent Home. Audit and local-app decisions still belong to the child.
fn principal_data_dir(data_dir: Option<&Path>) -> Option<PathBuf> {
    data_dir.map(crate::api::gateway::home_launch_auth_data_dir)
}

/// The checks before the plan admit. An effect does not run here, and the
/// one-use grant is not counted here. A new effect belongs in
/// [`dispatch_admitted_effect`], after [`admit_plan_effect`].
async fn checks_before_plan_admit(
    request: &serde_json::Value,
    bridge_ctx: &BridgeContext,
) -> Result<CheckedInvoke, serde_json::Value> {
    let token_b64 = request["token"].as_str().unwrap_or("");
    let auth_dir = principal_data_dir(bridge_ctx.data_dir.as_deref());
    let dispatch = match resource_invoke_dispatch(
        request,
        bridge_ctx.principal_id.as_deref(),
        auth_dir.as_deref(),
    ) {
        Ok(dispatch) => dispatch,
        Err(err) => {
            return Err(resource_error_response(err.code, &err.message));
        }
    };
    let audit_id = format!(
        "component-invoke:{}",
        elastos_runtime::capability::pending::RequestId::new()
    );
    emit_component_invoke_audit(bridge_ctx, &audit_id, &dispatch, "requested", None);

    if !manifest_allows_resource(
        &bridge_ctx.manifest_capabilities,
        &dispatch.resource,
        &dispatch.required_action.to_string(),
        bridge_ctx.principal_id.as_deref(),
        auth_dir.as_deref(),
    ) {
        return Err(finish_component_invoke(
            bridge_ctx,
            &audit_id,
            &dispatch,
            "denied",
            manifest_denied_response(
                &bridge_ctx.manifest_capabilities,
                &spelled_as(request["uri"].as_str().unwrap_or(""), &dispatch.resource),
                &dispatch.required_action.to_string(),
            ),
        ));
    }

    if let Err(message) = reject_localhost_user_area_root(&dispatch.resource)
        .and_then(|_| reject_localhost_parent_segments(&dispatch.resource))
    {
        return Err(finish_component_invoke(
            bridge_ctx,
            &audit_id,
            &dispatch,
            "denied",
            resource_error_response("invalid_resource_invoke", &message),
        ));
    }

    if token_b64.is_empty() {
        return Err(finish_component_invoke(
            bridge_ctx,
            &audit_id,
            &dispatch,
            "denied",
            resource_error_response(
                "missing_token",
                "resource_invoke requires a capability token",
            ),
        ));
    }

    let token = match crate::app_grant_id::grant_behind(token_b64) {
        Ok(token) => token,
        Err(_) => {
            return Err(finish_component_invoke(
                bridge_ctx,
                &audit_id,
                &dispatch,
                "denied",
                resource_error_response("invalid_token", "Invalid capability token"),
            ))
        }
    };
    // The token is parsed here and not used. `validate` consumes a one-use
    // grant, so it runs after the plan admit: a refusal there leaves the
    // grant unused.
    Ok(CheckedInvoke {
        dispatch,
        audit_id,
        token,
    })
}

async fn authorize_and_dispatch_resource_invoke(
    request: &serde_json::Value,
    bridge_ctx: &BridgeContext,
) -> serde_json::Value {
    let CheckedInvoke {
        mut dispatch,
        audit_id,
        token,
    } = match checks_before_plan_admit(request, bridge_ctx).await {
        Ok(checked) => checked,
        Err(response) => return response,
    };

    // Every effect of an approved step passes this one check-and-mark: a
    // protected-root write, a provider call, inspect and submit, a launch
    // read, and a model call. A new branch belongs in `dispatch_admitted_effect`.
    let (guard, effect) = match admit_plan_effect().await {
        Ok(admitted) => admitted,
        Err(refusal) => {
            return finish_component_invoke(bridge_ctx, &audit_id, &dispatch, "denied", refusal);
        }
    };
    let resource_id = ResourceId::new(&dispatch.resource);
    if dispatch.operation == "read" && dispatch.request["count_use"].as_bool() == Some(false) {
        let ready = token.action() == dispatch.required_action
            && resource_id.matches(token.resource())
            && !ended_before_use(&bridge_ctx.capsule_id, &token)
            && bridge_ctx
                .capability_manager
                .can_still_validate_for_principal(
                    &token,
                    &bridge_ctx.capsule_id,
                    bridge_ctx.principal_did.as_deref(),
                )
                .await;
        let response = match ready {
            true => serde_json::json!({"type": "resource_result", "result": {"status": "ok"}}),
            false => resource_error_response("capability_denied", "Capability validation failed"),
        };
        let outcome = if ready { "ok" } else { "denied" };
        guard.release();
        return finish_component_invoke(bridge_ctx, &audit_id, &dispatch, outcome, response);
    }
    if spend_invoked_capability(
        &bridge_ctx.capability_manager,
        &token,
        &bridge_ctx.capsule_id,
        bridge_ctx.principal_did.as_deref(),
        dispatch.required_action,
        &resource_id,
    )
    .await
    .is_err()
    {
        guard.release();
        return finish_component_invoke(
            bridge_ctx,
            &audit_id,
            &dispatch,
            "denied",
            resource_error_response("capability_denied", "Capability validation failed"),
        );
    }
    // Stamp every spent capability invoke, including write/execute/object, so
    // the Bus v2 host closes one-use grants after the bridge spends them.
    dispatch.use_spent = true;
    // `use_grant` is the read-only present after spend. Non-read ops still run
    // Agents refusal and the admitted effect even when the body carries it.
    let response = if dispatch.operation == "read"
        && dispatch.request["use_grant"].as_bool() == Some(true)
    {
        let ok = serde_json::json!({"type": "resource_result", "result": {"status": "ok"}});
        finish_component_invoke(bridge_ctx, &audit_id, &dispatch, "ok", ok)
    } else {
        if let Some(refusal) = agents_area_dispatch_refusal(&dispatch) {
            guard.release();
            return finish_component_invoke(bridge_ctx, &audit_id, &dispatch, "denied", refusal);
        }
        let call =
            dispatch_admitted_effect(&effect, request, bridge_ctx, dispatch, &audit_id, &token);
        capability_wait::with_grant(&token, call).await
    };
    if let Some(step) = current_plan_step() {
        // Settlement holds this flight until the record is written, then
        // releases it. A timeout drops the future before this park, and the
        // guard's drop keeps the flight until that record says unknown.
        park_plan_guard(&step.request_id, guard);
    } else {
        guard.release();
    }
    response
}

/// The effect itself. `effect` exists only because [`admit_plan_effect`] ran.
async fn dispatch_admitted_effect(
    _effect: &AdmittedEffect,
    request: &serde_json::Value,
    bridge_ctx: &BridgeContext,
    mut dispatch: ResourceInvokeDispatch,
    audit_id: &str,
    token: &CapabilityToken,
) -> serde_json::Value {
    if let Some(refusal) = locked_since_admission() {
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
    }
    // An agent whose launch released its account is refused by name before the
    // hosted-run gate and before any send. A person with neither still runs.
    if dispatch.scheme == "model" {
        if let Some(refusal) = agent_run_without_account(bridge_ctx, &dispatch.operation) {
            return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
        }
    }

    if dispatch.scheme == "assistant" {
        if bridge_ctx.stop.as_ref().is_some_and(|s| s.guest.is_some()) {
            let message = if dispatch.operation == "put" {
                say!("server.guests_cannot_save_the_assistant_workspace")
            } else {
                say!("server.guests_cannot_read_the_saved_assistant")
            };
            let refusal = resource_error_response("denied", message);
            return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
        }
        let put = (dispatch.operation == "put").then(|| dispatch.request.take());
        let (outcome, response) = match crate::api::gateway::GatewayState::bus_assistant_workspace(
            bridge_ctx.data_dir.as_deref(),
            bridge_ctx.principal_id.as_deref(),
            put,
        ) {
            Ok(data) => ("ok", provider_ok_result(data)),
            Err((status, code, message)) => {
                let mut refusal = resource_error_response(code, &message);
                refusal["status"] = status.as_u16().into();
                let outcome = match status.as_u16() {
                    409 => "conflict",
                    503 => "error",
                    _ => "denied",
                };
                (outcome, refusal)
            }
        };
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, outcome, response);
    }

    // Only the slot is wiped with the guest's session. Any other provider can
    // keep what it is given, so a guest's app may only read from it.
    if bridge_ctx.stop.as_ref().is_some_and(|s| s.guest.is_some())
        && dispatch.scheme != "localhost"
        && dispatch.required_action != Action::Read
    {
        let refusal = resource_error_response(
            "denied",
            say!("server.guests_can_use_only_local_scratch_files"),
        );
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
    }

    // A model run is bound to this bridge's caller, never to the body.
    if dispatch.scheme == "model" && dispatch.operation != "offers_list" {
        match crate::api::gateway::bus_model_provider_request(
            &dispatch.operation,
            &dispatch.request,
            bridge_ctx.data_dir.as_deref(),
            bridge_ctx.principal_id.as_deref(),
            &bridge_ctx.capsule_id,
            &format!("capability:{}", token.id()),
            &bridge_ctx.capsule_id,
        ) {
            Ok(stamped) => dispatch.request = stamped,
            Err((code, message)) => {
                let refusal = resource_error_response(code, &message);
                return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
            }
        }
    }

    // A plan submission is answered by the Runtime, after the same manifest
    // and token checks every invoke passes: the Runtime writes one pending
    // record from its own context and runs nothing.
    if dispatch.scheme == "inspect" && dispatch.operation == SUBMIT_AGENT_PLAN_OPERATION {
        let response = submit_agent_plan_response(bridge_ctx, &request["body"]).await;
        let outcome = match response.get("type").and_then(|value| value.as_str()) {
            Some("resource_result") => invoke_outcome(&response["result"]),
            _ => "denied",
        };
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, outcome, response);
    }

    // A launch name is answered here, from the caller's own launch, and
    // never by a provider.
    if dispatch.scheme == "launch" {
        let launch = bridge_ctx.launch.as_deref();
        let response = launch_response(launch, &dispatch.operation, &dispatch.request);
        let outcome = match response.get("type").and_then(|value| value.as_str()) {
            Some("resource_result") => invoke_outcome(&response["result"]),
            _ => "denied",
        };
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, outcome, response);
    }

    // App messages go out as the person this app runs for. The body cannot
    // name a sender.
    let from_home = match dispatch.scheme.as_str() {
        "messaging" => Some(answer_message_call(bridge_ctx, app_message_call(&dispatch)).await),
        COMMANDS => Some(answer_command_call(bridge_ctx, &dispatch).await),
        "connections" => Some(answer_connection_call(bridge_ctx, &dispatch).await),
        "services" | "system" => Some(answer_home_app_call(bridge_ctx, &dispatch).await),
        "people" => Some(ask_own(bridge_ctx, OwnApp::People, Some(&dispatch)).await),
        "chat" => Some(ask_own(bridge_ctx, OwnApp::Chat, Some(&dispatch)).await),
        "object" if is_opened_archive_operation(&dispatch.operation) => {
            // Archive holds a right to exactly this call. A wider right to a
            // person's files is another app's, and does not reach it.
            match request_target(token.resource().as_str()) {
                RequestTarget::OpenedArchive => {
                    Some(answer_archive_call(bridge_ctx, &dispatch).await)
                }
                _ => {
                    let refusal = resource_error_response("denied", OPENED_ARCHIVE_DENIAL);
                    return finish_component_invoke(
                        bridge_ctx, audit_id, &dispatch, "denied", refusal,
                    );
                }
            }
        }
        "did" => answer_identity_call(
            crate::api::gateway::identity_home_gave(),
            &dispatch.operation,
        ),
        name if elastos_common::outside_service::claims_to_be(name) => {
            Some(answer_service_call(bridge_ctx, &dispatch).await)
        }
        _ => None,
    };
    if let Some(result) = from_home {
        let outcome = invoke_outcome(&result);
        let response = serde_json::json!({"type": "resource_result", "result": result});
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, outcome, response);
    }

    if dispatch.scheme == "localhost"
        || principal_root_read_write_uri(&dispatch.operation, &dispatch.request).is_some()
    {
        if let Some(guest) = bridge_ctx.stop.as_ref().and_then(|s| s.guest.clone()) {
            // Verify revocation at the operation, even between watcher ticks.
            // Move the existing bounded request to the blocking file worker.
            let operation = dispatch.operation.clone();
            let body = dispatch.request.take();
            let response = tokio::task::spawn_blocking(move || {
                guest.dispatch_foreign_enclave_io(&operation, &body)
            })
            .await
            .unwrap_or_else(|_| {
                resource_error_response("unavailable", say!("server.guest_file_access_failed"))
            });
            let failed = response["type"] == "error";
            let outcome = if failed { "denied" } else { "ok" };
            return finish_component_invoke(bridge_ctx, audit_id, &dispatch, outcome, response);
        }
    }
    if let Some(response) = protected_principal_root_resource_response(
        bridge_ctx,
        &dispatch.operation,
        &dispatch.request,
    ) {
        let outcome = match response.get("type").and_then(|value| value.as_str()) {
            Some("resource_result") => invoke_outcome(&response["result"]),
            _ => "error",
        };
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, outcome, response);
    }
    if let Some(refusal) = principal_file::left_over(&dispatch.request) {
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
    }

    // The parent owns principal storage in a managed Home. The scoped,
    // authorized path above handles protected reads and writes.
    if crate::library::in_a_persons_folders(&dispatch.resource)
        && principal_data_dir(bridge_ctx.data_dir.as_deref()).as_deref()
            != bridge_ctx.data_dir.as_deref()
    {
        return finish_component_invoke(
            bridge_ctx,
            audit_id,
            &dispatch,
            "error",
            resource_error_response(
                "principal_root_protection_required",
                "Managed Home principal paths require an operation supported by protected parent storage",
            ),
        );
    }

    // The plain storage behind this knows neither revisions nor these answers.
    let typed = dispatch.operation == "write" && is_typed_write(&dispatch.request)
        || crate::app_files::is_asked(&dispatch.operation, &dispatch.request);
    if dispatch.scheme == "localhost" && typed {
        let refusal = resource_error_response(
            "denied",
            say!("server.an_app_keeps_its_files_in_its_own_folder"),
        );
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
    }

    if dispatch.scheme == "model" {
        if let Some(refusal) = model_budget_refusal(bridge_ctx) {
            return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
        }
        if dispatch.operation == "runs_create" {
            if bridge_ctx.model_token_ceiling.is_some() && bridge_ctx.model_budget.is_none() {
                return finish_component_invoke(
                    bridge_ctx,
                    audit_id,
                    &dispatch,
                    "denied",
                    resource_error_response("denied", AGENT_ACCOUNT_UNAVAILABLE),
                );
            }
            if current_plan_step().is_some_and(|step| step.asks_model.is_some()) {
                // The account counts a run by what the model's offer allows, and
                // knows only offers that were listed.
                let _ = list_model_offers(bridge_ctx).await;
                // The account does not get back what it holds for a run.
                if let Some(refusal) = locked_since_admission() {
                    return finish_component_invoke(
                        bridge_ctx, audit_id, &dispatch, "denied", refusal,
                    );
                }
            }
            if let Some(ref budget) = bridge_ctx.model_budget {
                match reserve_model_create(budget, bridge_ctx, &dispatch.request, token).await {
                    Ok(request) => dispatch.request = request,
                    Err(refusal) => {
                        return finish_component_invoke(
                            bridge_ctx, audit_id, &dispatch, "denied", refusal,
                        );
                    }
                }
            }
        }
    }

    // Like the HTTP routes, a granted localhost invoke waits out "checking"; it is not a refusal.
    let localhost_home = (dispatch.scheme == "localhost")
        .then_some(bridge_ctx.data_dir.as_deref())
        .flatten();
    if let Some(data_dir) = localhost_home {
        if crate::local_apps::await_local_apps_decision(data_dir)
            .await
            .is_some()
        {
            return finish_component_invoke(
                bridge_ctx,
                audit_id,
                &dispatch,
                "error",
                resource_error_response(
                    "provider_error",
                    crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS,
                ),
            );
        }
    }

    let turn = crate::library::no_move_during(&dispatch.operation, &dispatch.resource).await;
    // What was waited for above can take long. A step sends nothing after a lock.
    if let Some(refusal) = locked_since_admission() {
        return finish_component_invoke(bridge_ctx, audit_id, &dispatch, "denied", refusal);
    }

    let asks =
        current_plan_step().filter(|step| step.asks_model.is_some() && dispatch.scheme == "model");
    let result = if let Some(step) = asks {
        Ok(crate::plan_answer::ask(bridge_ctx, &step.request_id, &dispatch.request, token).await)
    } else if dispatch.scheme == "model" && dispatch.operation == "runs_get" {
        await_bus_model_run(&bridge_ctx.provider_registry, &dispatch.request).await
    } else if let Some(runs) = model_runs_of(bridge_ctx)
        .filter(|_| dispatch.scheme == "model" && dispatch.operation == "runs_create")
    {
        let registry = bridge_ctx.provider_registry.clone();
        runs.create(registry, dispatch.request.clone()).await
    } else {
        let (scheme, request) = (&dispatch.scheme, &dispatch.request);
        let (registry, home) = (
            &bridge_ctx.provider_registry,
            bridge_ctx.data_dir.as_deref(),
        );
        crate::built_webspaces::asked_by(
            bridge_ctx.principal_id.as_deref(),
            Some(&bridge_ctx.session_id),
            crate::library::send_raw_between_moves(registry, home, turn, scheme, request),
        )
        .await
    };
    match result {
        Ok(mut result) => {
            if dispatch.scheme == "object" {
                if let Some(data_dir) = bridge_ctx.data_dir.as_deref() {
                    crate::library::fill_fenced_library_fields(data_dir, &mut result);
                }
            }
            if dispatch.scheme == "model" {
                let run = dispatch.request["run_id"].as_str();
                if let (Some(runs), Some(run)) = (model_runs_of(bridge_ctx), run) {
                    runs.note(run, &result);
                }
            }
            if dispatch.scheme == "model" && dispatch.operation == "offers_list" {
                if let Some(ref budget) = bridge_ctx.model_budget {
                    cache_model_offers(budget, &result);
                }
            }
            finish_component_invoke(
                bridge_ctx,
                audit_id,
                &dispatch,
                invoke_outcome(&result),
                serde_json::json!({"type": "resource_result", "result": result}),
            )
        }
        Err(e) => {
            let local_apps = matches!(
                &e,
                elastos_runtime::provider::ProviderError::Provider(message)
                    if crate::local_apps::sentence_from_local_apps_provider_error(message).is_some()
            );
            let message = if local_apps {
                crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS
            } else {
                "Provider operation failed"
            };
            if local_apps {
                tracing::warn!(
                    "Bridge resource_invoke failed for {}/{}: {message}",
                    dispatch.scheme,
                    dispatch.operation
                );
            } else {
                tracing::warn!(
                    "Bridge resource_invoke failed for {}/{}: {e}",
                    dispatch.scheme,
                    dispatch.operation
                );
            }
            finish_component_invoke(
                bridge_ctx,
                audit_id,
                &dispatch,
                "error",
                resource_error_response("provider_error", message),
            )
        }
    }
}

/// The owner a requesting agent acts for, while that agent may still act: the
/// identity is not quarantined, it is an agent, and the launch gate holds
/// (agents built and turned on for this Home, a stored person as its owner,
/// the agent not retired).
fn acting_agent_owner(data_dir: &Path, requester_id: &str) -> anyhow::Result<String> {
    let mut owner_id = String::new();
    if let Some(record) = crate::auth::stored_principal_record(data_dir, requester_id)? {
        crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, requester_id)?;
        if record.kind != crate::auth::PrincipalKind::Agent {
            anyhow::bail!("agent plan submission requires an agent principal");
        }
        owner_id = record.owner.unwrap_or_default();
    }
    crate::agents::stored_agent(data_dir, &owner_id, requester_id)?;
    Ok(owner_id)
}

/// The model that the owner of this agent chose, as this Home offers it now.
async fn owners_model(
    ctx: &BridgeContext,
    data_dir: &Path,
    (owner_id, agent_id): (&str, &str),
) -> Result<serde_json::Value, &'static str> {
    let chosen =
        crate::api::gateway::GatewayState::chosen_model(data_dir, owner_id, &ctx.provider_registry)
            .await?;
    let listed = list_model_offers(ctx)
        .await
        .map_err(|()| say!("server.homes_models_do_not_answer_open_assistant_and"))?;
    let chosen = chosen.as_deref();
    let offer = crate::api::gateway::plan_model(&listed, chosen, data_dir, agent_id)?;
    // The app's signed list bounds the run too. A plan that this list would end
    // is not shown to the owner first.
    let run = serde_json::json!({ "offer_id": offer["id"] });
    let allowed = build_capability_resource("model", "runs_create", &run).is_ok_and(|resource| {
        manifest_allows_resource(
            &ctx.manifest_capabilities,
            &resource,
            &Action::Execute.to_string(),
            ctx.principal_id.as_deref(),
            Some(data_dir),
        )
    });
    if !allowed {
        return Err(say!("server.the_app_of_this_agent_may_not_ask_the_model"));
    }
    Ok(offer)
}

/// The Runtime's answer to an agent plan submission: one pending record built
/// from the caller's Runtime context, returned whole. The record's principal
/// is the owner on the requesting agent's stored record; the step is not run.
async fn submit_agent_plan_response(
    bridge_ctx: &BridgeContext,
    plan: &serde_json::Value,
) -> serde_json::Value {
    let refused = |why: &str| resource_error_response("submit_agent_plan_refused", why);
    let Some(data_dir) = bridge_ctx.data_dir.as_deref() else {
        return refused("agent plan submission requires the Runtime data directory");
    };
    let Some(requester_id) = bridge_ctx.principal_id.as_deref() else {
        return refused("agent plan submission requires an admitted agent principal");
    };
    let owner_id = match acting_agent_owner(data_dir, requester_id) {
        Ok(owner_id) => owner_id,
        Err(err) => return refused(&err.to_string()),
    };
    if let Some(request_id) = plan.get("request_id").and_then(serde_json::Value::as_str) {
        return park_for_agent_plan_result(
            bridge_ctx,
            data_dir,
            request_id,
            &owner_id,
            requester_id,
        )
        .await;
    }
    let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return refused("the system clock is before the Unix epoch");
    };
    let now = elapsed.as_secs();
    // The agent that Home admitted for this run signs, and no other.
    let signer = crate::agents::live_agent_did(data_dir, &owner_id, requester_id);
    let admitted = bridge_ctx.principal_did.as_deref();
    if admitted.is_none() || !matches!(&signer, Ok(did) if did.as_deref() == admitted) {
        return refused("the agent's identity is not the one this run was started with");
    }
    let offer = if crate::api::gateway::plan_asks_model(plan) {
        match owners_model(bridge_ctx, data_dir, (&owner_id, requester_id)).await {
            Ok(offer) => Some(offer),
            Err(why) => {
                // The owner reads this beside the agent in System.
                crate::api::gateway::note_refused_plan(data_dir, requester_id, Some(why));
                return refused(why);
            }
        }
    } else {
        None
    };
    match crate::api::gateway::submit_signed_agent_plan(
        data_dir,
        (
            &owner_id,
            requester_id,
            &bridge_ctx.capsule_id,
            &bridge_ctx.session_id,
        ),
        plan,
        offer.as_ref(),
        now,
    ) {
        Ok(record) => {
            crate::api::gateway::note_refused_plan(data_dir, requester_id, None);
            // One step has one id; a plan of several names the id of each.
            let one = [(&record["request_id"], &record["request"])];
            let ids = record["request_ids"].as_array().into_iter().flatten();
            let several = ids.zip(record["steps"].as_array().into_iter().flatten());
            let one = one.into_iter().filter(|(id, _)| id.is_string());
            for (request_id, step) in one.chain(several) {
                let request_id = request_id.as_str().unwrap_or_default();
                if let Err(err) =
                    retain_agent_plan_dispatch_authority(request_id, &owner_id, bridge_ctx, step)
                {
                    return refused(&err.to_string());
                }
            }
            serde_json::json!({
                "type": "resource_result",
                "result": {
                    "status": "ok",
                    "data": record,
                },
            })
        }
        Err(err) => refused(&err.to_string()),
    }
}

/// What an agent's program gets when it hands in a plan, or asks how a step
/// ended.
#[cfg(all(test, unix))]
pub(crate) async fn submit_agent_plan_for_test(
    ctx: &BridgeContext,
    plan: &serde_json::Value,
) -> serde_json::Value {
    submit_agent_plan_response(ctx, plan).await
}

/// A Bus v2 read is a read whose body sets `check_revision`. Called once.
#[rustfmt::skip]
fn is_v2_read(operation: &str, request: &serde_json::Value) -> bool {
    operation == "read" && request["body"]["check_revision"].as_bool() == Some(true)
}

/// The stored root of this launch, after `self` is resolved. Anything else is not.
#[rustfmt::skip]
fn caller_owns(resource: &str, principal_id: Option<&str>, data_dir: Option<&Path>) -> bool {
    let Some(id) = principal_id else { return false };
    let Ok(own) = crate::auth::principal_stored_localhost_root(data_dir, id) else { return false };
    let Ok(scoped) = scope_current_user_alias(resource, Some(id), data_dir) else { return false };
    scoped == own || scoped.starts_with(&format!("{own}/"))
}

/// Own root, then the name. The name still runs before the protected path.
#[rustfmt::skip]
fn refuse_unoffered_v2_read(operation: &str, request: &serde_json::Value, uri: &str, principal_id: Option<&str>, data_dir: Option<&Path>) -> Result<(), ResourceInvokeError> {
    if !is_v2_read(operation, request) { return Ok(()); }
    let named = request["body"]["path"].as_str().unwrap_or(uri);
    for resource in [named, uri] {
        if caller_owns(resource, principal_id, data_dir) { continue; }
        if let Some(root) = unoffered_v2_read_root(resource) {
            // Its provider knows which names people built, and refuses the others.
            if root == "WebSpaces" && crate::built_webspaces::takes_reads() { continue; }
            return Err(ResourceInvokeError::new("root_not_offered", format!("{root} is not offered")));
        }
    }
    Ok(())
}

/// Local, Public, and Users are offered. Any other root is named.
fn unoffered_v2_read_root(resource: &str) -> Option<&str> {
    let (root, _) = elastos_common::localhost::parse_localhost_uri(resource)?;
    if elastos_common::localhost::v2_read_offers(root) {
        None
    } else {
        Some(root)
    }
}

/// A read of a protected file that did not work. A Bus v2 app hears when the
/// file is not there, so it can tell that from a file that Home cannot open.
fn failed_read(v2: bool, path: &Path, error: &anyhow::Error) -> serde_json::Value {
    let absent = |error: std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    if v2 && std::fs::symlink_metadata(path).is_err_and(absent) {
        return provider_error_result("not_found", "failed to read: the file is not there");
    }
    provider_error_result("read_failed", &error.to_string())
}

fn protected_principal_root_resource_response(
    bridge_ctx: &BridgeContext,
    operation: &str,
    request: &serde_json::Value,
) -> Option<serde_json::Value> {
    let rooted = principal_root_read_write_uri(operation, request)?;

    let Some(principal_id) = bridge_ctx.principal_id.as_deref() else {
        let area = if rooted.starts_with("localhost://UsersAI/") {
            "localhost://UsersAI"
        } else {
            "localhost://Users"
        };
        return Some(resource_error_response(
            "principal_context_required",
            &format!("{area} requires a principal-scoped launch context"),
        ));
    };
    let auth_dir = principal_data_dir(bridge_ctx.data_dir.as_deref());
    let localhost_root =
        match crate::auth::principal_stored_localhost_root(auth_dir.as_deref(), principal_id) {
            Ok(root) => root,
            Err(err) => return Some(resource_error_response("principal_context_required", &err)),
        };
    if rooted != localhost_root && !rooted.starts_with(&format!("{localhost_root}/")) {
        return Some(resource_error_response(
            "principal_context_required",
            "localhost://Users roots must use Users/self or the active principal root",
        ));
    }
    let Some(data_dir) = auth_dir.as_deref() else {
        return Some(resource_error_response(
            "principal_context_required",
            "principal-root storage requires a local runtime data directory",
        ));
    };

    #[cfg(unix)]
    if crate::home_key_custody::locked(data_dir) {
        return Some(resource_error_response(
            "home_locked",
            say!("server.unlock_home_to_use_these_files"),
        ));
    }

    // The dispatch already ran this rule; it runs again here so this storage
    // path never depends on the caller's order of checks.
    if let Some(refusal) = agent_path_refusal(&rooted, operation) {
        return Some(refusal);
    }
    if let Some(step) = current_plan_step().filter(|step| step.private) {
        let file = (
            data_dir,
            principal_id,
            localhost_root.as_str(),
            rooted.as_str(),
        );
        return Some(principal_file::for_plan(&step, file, operation, request));
    }
    if crate::app_files::is_asked(operation, request) {
        return Some(crate::app_files::answer(
            data_dir, &rooted, operation, request,
        ));
    }
    let agent_path = crate::provider_resource::in_agents_area(&rooted);
    let agent_journal = operation == "write" && agent_path;
    let protection = match crate::auth::load_principal_root_protection(
        data_dir,
        principal_id,
        &localhost_root,
    ) {
        Ok(Some(protection)) => protection,
        Ok(None) if agent_path => {
            return Some(resource_error_response(
                "principal_root_protection_required",
                "Agent journals under .AppData/Agents/ require principal-root protection",
            ));
        }
        Ok(None)
            if operation == "write"
                && (is_typed_write(request)
                    || !matches!(write_precondition(request), Ok(None))) =>
        {
            return Some(resource_error_response(
                "principal_root_protection_required",
                "create_only and if_revision need principal-root protection",
            ));
        }
        Ok(None) => return None,
        Err(err) => {
            return Some(resource_error_response(
                "principal_root_protection_invalid",
                &err.to_string(),
            ));
        }
    };

    let Some(path) = rooted_localhost_fs_path(data_dir, &rooted) else {
        return Some(resource_error_response(
            "invalid_localhost_path",
            "invalid principal-root object path",
        ));
    };

    match operation {
        "read" => {
            let offset = request.get("offset").and_then(|value| value.as_u64());
            let length = request.get("length").and_then(|value| value.as_u64());
            let ranged = match request.get("ranged") {
                None | Some(serde_json::Value::Null) => false,
                Some(serde_json::Value::Bool(value)) => *value,
                _ => return Some(provider_error_result("invalid", "ranged must be a boolean")),
            };
            let if_revision = match request.get("if_revision") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(value)) if !value.is_empty() => Some(value.as_str()),
                _ => {
                    return Some(provider_error_result(
                        "invalid",
                        "if_revision must be a non-empty string",
                    ))
                }
            };
            let check_revision = request
                .get("check_revision")
                .and_then(|value| value.as_bool())
                == Some(true);
            if ranged {
                let Some(len) =
                    length.filter(|len| (1..=WHOLE_OBJECT_RANGED_MAX_BYTES).contains(len))
                else {
                    return Some(provider_error_result(
                        "invalid",
                        "length is outside 1..=16 MiB",
                    ));
                };
                if request
                    .get("offset")
                    .is_some_and(|value| !value.is_null() && value.as_u64().is_none())
                {
                    return Some(provider_error_result("invalid", "offset is not a u64"));
                }
                if offset.unwrap_or(0).checked_add(len).is_none() {
                    return Some(provider_error_result("invalid", "offset + length overflow"));
                }
            }
            let check_whole_object_bound = || {
                let bound = crate::auth::principal_root_object_content_bound(
                    data_dir,
                    principal_id,
                    &localhost_root,
                    &rooted,
                    &path,
                    Some(protection.data_key_id.as_str()),
                )
                .map_err(|err| failed_read(check_revision, &path, &err))?;
                if bound > WHOLE_OBJECT_RANGED_MAX_BYTES {
                    return Err(provider_error_result(
                        "invalid",
                        WHOLE_OBJECT_RANGED_LIMIT_MSG,
                    ));
                }
                Ok(())
            };
            if ranged {
                if let Err(response) = check_whole_object_bound() {
                    return Some(response);
                }
            }
            // Legacy checked reads retain their whole-response cap.
            if check_revision && !ranged {
                if let Some(length) = length {
                    let bound = match crate::auth::principal_root_object_content_bound(
                        data_dir,
                        principal_id,
                        &localhost_root,
                        &rooted,
                        &path,
                        Some(protection.data_key_id.as_str()),
                    ) {
                        Ok(bound) => bound,
                        Err(err) => return Some(failed_read(check_revision, &path, &err)),
                    };
                    if bound > offset.unwrap_or(0).saturating_add(length) {
                        return Some(provider_error_result(
                            "invalid",
                            "object is over the read cap",
                        ));
                    }
                }
            }
            let max_envelope = if ranged || (check_revision && length.is_some()) {
                let max_plain = if ranged {
                    WHOLE_OBJECT_RANGED_MAX_BYTES
                } else {
                    offset
                        .unwrap_or(0)
                        .saturating_add(length.expect("checked read length"))
                };
                Some(
                    max_plain
                        .saturating_add(16)
                        .div_ceil(3)
                        .saturating_mul(4)
                        .saturating_add(
                            (principal_id.len() + localhost_root.len() + rooted.len() + 4096)
                                as u64,
                        ),
                )
            } else {
                None
            };
            let read_object = || {
                #[cfg(test)]
                after_read_preflight();
                let result = if let Some(max_envelope) = max_envelope {
                    crate::object_store::read_protected_principal_root_object_bounded(
                        data_dir,
                        principal_id,
                        &localhost_root,
                        &rooted,
                        &path,
                        max_envelope,
                    )
                } else {
                    crate::auth::read_principal_root_object(
                        data_dir,
                        principal_id,
                        &localhost_root,
                        &rooted,
                        &path,
                    )
                };
                result.map_err(|err| {
                    if err.is::<crate::object_store::ProtectedObjectTooLarge>() {
                        provider_error_result(
                            "invalid",
                            if ranged {
                                WHOLE_OBJECT_RANGED_LIMIT_MSG
                            } else {
                                "object is over the read cap"
                            },
                        )
                    } else {
                        failed_read(check_revision, &path, &err)
                    }
                })
            };
            let bytes = match read_object() {
                Ok(bytes) => bytes,
                Err(response) => return Some(response),
            };
            if ranged && bytes.len() as u64 > WHOLE_OBJECT_RANGED_MAX_BYTES {
                return Some(provider_error_result(
                    "invalid",
                    WHOLE_OBJECT_RANGED_LIMIT_MSG,
                ));
            }
            // `length` is one past the guest's cap. The pre-check let the tag
            // and a byte of padding through. The plaintext stops at the cap.
            if let Some(asked) = length.filter(|_| check_revision && !ranged) {
                let cap = offset.unwrap_or(0).saturating_add(asked.saturating_sub(1));
                if (bytes.len() as u64) > cap {
                    return Some(provider_error_result(
                        "invalid",
                        "object is over the read cap",
                    ));
                }
            }
            let revision =
                crate::auth::principal_root_object_revision(principal_id, &rooted, &bytes);
            // A v2 read sets this. The object is read again. A change between
            // the two reads is a conflict, so the call ends as an error.
            let bytes = if check_revision {
                drop(bytes);
                #[cfg(test)]
                run_read_revision_gap(data_dir);
                if ranged {
                    if let Err(response) = check_whole_object_bound() {
                        return Some(response);
                    }
                }
                let bytes = match read_object() {
                    Ok(bytes) => bytes,
                    Err(response) => return Some(response),
                };
                if ranged && bytes.len() as u64 > WHOLE_OBJECT_RANGED_MAX_BYTES {
                    return Some(provider_error_result(
                        "invalid",
                        WHOLE_OBJECT_RANGED_LIMIT_MSG,
                    ));
                }
                if crate::auth::principal_root_object_revision(principal_id, &rooted, &bytes)
                    != revision
                {
                    return Some(provider_error_result(
                        "revision_conflict",
                        "the object changed during the read",
                    ));
                }
                bytes
            } else {
                bytes
            };
            if if_revision.is_some_and(|expected| expected != revision) {
                return Some(provider_error_result("stale_revision", "stale_revision"));
            }
            let bytes = apply_read_window(bytes, offset, length);
            Some(provider_ok_result(serde_json::json!({
                "content": read_content_value(&bytes, check_revision),
                "size": bytes.len(),
                "revision": revision,
            })))
        }
        "write" => {
            let content = match request_content_bytes(request) {
                Ok(content) => content,
                Err(message) => return Some(resource_error_response("invalid_content", &message)),
            };
            let append = request
                .get("append")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let precondition = match write_precondition(request) {
                Ok(precondition) => precondition,
                Err(message) => return Some(resource_error_response("invalid_content", &message)),
            };
            if agent_journal && append {
                return Some(resource_error_response(
                    "append_not_allowed",
                    "append is read-then-write; Agent journals are written whole with a revision precondition",
                ));
            }
            if append && precondition.is_some() {
                return Some(resource_error_response(
                    "invalid_content",
                    "append does not take create_only or if_revision",
                ));
            }
            if agent_journal && precondition.is_none() {
                return Some(resource_error_response(
                    "revision_required",
                    "Agent journal writes need create_only or if_revision",
                ));
            }
            if append {
                let root = PrincipalFile {
                    data_dir,
                    principal_id,
                    localhost_root: &localhost_root,
                    uri: &rooted,
                    path: &path,
                };
                return Some(root.append(&content));
            }
            let bytes = content.clone();
            let written = match &precondition {
                Some(precondition) => crate::auth::write_principal_root_object_if_revision(
                    data_dir,
                    principal_id,
                    &localhost_root,
                    &rooted,
                    &path,
                    &bytes,
                    match precondition {
                        WritePrecondition::Absent => {
                            crate::auth::PrincipalRootObjectPrecondition::Absent
                        }
                        WritePrecondition::Revision(revision) => {
                            crate::auth::PrincipalRootObjectPrecondition::Revision(revision)
                        }
                    },
                ),
                None => crate::auth::write_principal_root_object(
                    data_dir,
                    principal_id,
                    &localhost_root,
                    &rooted,
                    &path,
                    &bytes,
                ),
            };
            match written {
                Ok(()) => Some(provider_ok_result(serde_json::json!({
                    "bytes_written": content.len(),
                    "revision": crate::auth::principal_root_object_revision(
                        principal_id,
                        &rooted,
                        &bytes,
                    ),
                }))),
                Err(err) if err.is::<crate::auth::PrincipalRootObjectWriteConflict>() => {
                    Some(provider_error_result("revision_conflict", &err.to_string()))
                }
                Err(err) => Some(provider_error_result("write_failed", &err.to_string())),
            }
        }
        _ => None,
    }
}

/// The signing-key directory and the Agents journal rule, in the bridge's
/// error shape. The signing-key directory is refused first, for every
/// operation. Delete of a UsersAI ancestor of that directory is refused too.
fn agent_path_refusal(rooted: &str, operation: &str) -> Option<serde_json::Value> {
    if let Some((code, message)) =
        crate::provider_resource::agent_signing_custody_refusal(rooted, operation)
    {
        return Some(resource_error_response(code, message));
    }
    crate::provider_resource::agents_area_refusal(rooted, operation)
        .map(|(code, message)| resource_error_response(code, message))
}

/// The Agents rule for a localhost invoke, on the scoped path the provider would use.
fn agents_area_dispatch_refusal(dispatch: &ResourceInvokeDispatch) -> Option<serde_json::Value> {
    if dispatch.scheme != "localhost" {
        return None;
    }
    let rooted = rooted_localhost_uri(dispatch.request.get("path")?.as_str()?)?;
    agent_path_refusal(&rooted, &dispatch.operation)
}

/// The Agents rule for a capability request, on the scoped resource: inside the
/// area only read and write may be asked for, so anything else is refused at
/// once instead of waiting for the shell.
fn agents_area_capability_refusal(resource: &str, action: &str) -> Option<serde_json::Value> {
    agent_path_refusal(&rooted_localhost_uri(resource)?, action)
}

/// Park pending Bus reads so guests can wait without spending component fuel.
/// The deadline also bounds a provider that stops answering. A timeout leaves
/// the run active; the caller can read it again with the same run authority.
async fn await_bus_model_run(
    registry: &elastos_runtime::provider::ProviderRegistry,
    request: &serde_json::Value,
) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let result = registry.send_raw("model", request).await?;
            if result["status"] != "ok"
                || !matches!(
                    result["data"]["status"].as_str(),
                    Some("prepared" | "running" | "reconciling")
                )
            {
                return Ok(result);
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        Ok(serde_json::json!({
            "status": "error", "code": "model_run_wait_timeout",
            "message": say!("server.the_model_run_wait_timed_out_read_the_run")
        }))
    })
}

/// The models that this Home offers now. An agent's account hears of them too.
async fn list_model_offers(ctx: &BridgeContext) -> Result<serde_json::Value, ()> {
    let request = serde_json::json!({ "op": "offers_list" });
    let listed = ctx.provider_registry.send_raw("model", &request).await;
    let listed = listed.map_err(|_| ())?;
    if listed["status"] != "ok" {
        return Err(());
    }
    if let Some(ref budget) = ctx.model_budget {
        cache_model_offers(budget, &listed);
    }
    Ok(listed["data"].clone())
}

/// How long a step waits for the model. It ends inside the time that a plan's
/// step has, so that its outcome is known and the run does not go on.
const PLAN_ANSWER_SECS: u64 = 100;

/// Asks the model that the owner approved, and waits for the whole answer. The
/// run ends with the wait, also when the agent is stopped before.
pub(crate) async fn answer_plan_question(
    ctx: &BridgeContext,
    request: &serde_json::Value,
    token: &CapabilityToken,
) -> serde_json::Value {
    // After a lock or a stop that is the reason, whatever became of the run.
    let ended = |code: &str| {
        let code = plan_is_over(ctx).unwrap_or(code);
        serde_json::json!({"status": "error", "code": code})
    };
    let (Some(runs), Some(data_dir)) = (model_runs_of(ctx), ctx.data_dir.as_deref()) else {
        return ended("model_failed");
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(PLAN_ANSWER_SECS);
    let gone = || plan_is_over(ctx).is_some();
    let asked = runs.create_when_free(&ctx.provider_registry, request, deadline, gone);
    let Ok(mut now) = asked.await else {
        return ended("model_failed");
    };
    let Some(run) = now["data"]["run_id"].as_str().map(str::to_string) else {
        return ended("model_failed");
    };
    let read = crate::api::gateway::bus_model_provider_request(
        "runs_get",
        &serde_json::json!({ "run_id": run, "request_id": "" }),
        Some(data_dir),
        ctx.principal_id.as_deref(),
        &ctx.capsule_id,
        &format!("capability:{}", token.id()),
        &ctx.capsule_id,
    );
    let Ok(read) = read else {
        runs.end_one(&run).await;
        return ended("model_failed");
    };
    let mut was_read = false;
    loop {
        // What a completed run says first can leave out the answer. A read has it.
        let output = &now["data"]["terminal"]["output"];
        let over = crate::api::gateway::run_result_is_terminal(&now);
        if over && (output.is_object() || now["data"]["status"] != "completed" || was_read) {
            runs.note(&run, &now);
            return match crate::api::gateway::model_answer(&now) {
                Ok(_) if plan_is_over(ctx).is_some() => ended("stopped"),
                Ok(text) => serde_json::json!({"status": "ok", "data": {"text": text}}),
                Err(why) => ended(why),
            };
        }
        if let Some(why) = plan_is_over(ctx) {
            runs.end_one(&run).await;
            return ended(why);
        }
        if tokio::time::Instant::now() >= deadline {
            runs.end_one(&run).await;
            return ended("model_no_answer");
        }
        match await_bus_model_run(&ctx.provider_registry, &read).await {
            Ok(later) if later["code"] == "model_run_wait_timeout" => {}
            Ok(later) if later["status"] == "ok" => {
                now = later;
                was_read = true;
            }
            _ => {
                runs.end_one(&run).await;
                return ended("model_failed");
            }
        }
    }
}

/// What a completed invoke is audited as: a result whose status is not ok is
/// an error, and a revision conflict is a conflict.
fn invoke_outcome(result: &serde_json::Value) -> &'static str {
    match result.get("status").and_then(|value| value.as_str()) {
        None | Some("ok") => "ok",
        Some(_) if result["code"] == "revision_conflict" => "conflict",
        Some(_) => "error",
    }
}

/// The optional precondition of a protected write: `create_only` for a new
/// object, or `if_revision` naming the revision the caller last read.
enum WritePrecondition {
    Absent,
    Revision(String),
}

fn write_precondition(request: &serde_json::Value) -> Result<Option<WritePrecondition>, String> {
    let create_only = match request.get("create_only") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(_) => return Err("create_only must be a boolean".to_string()),
    };
    let if_revision = match request.get("if_revision") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(_) => return Err("if_revision must be a non-empty string".to_string()),
    };
    match (create_only, if_revision) {
        (true, Some(_)) => Err("create_only and if_revision cannot both be set".to_string()),
        (true, None) => Ok(Some(WritePrecondition::Absent)),
        (false, Some(revision)) => Ok(Some(WritePrecondition::Revision(revision))),
        (false, None) => Ok(None),
    }
}

fn principal_root_read_write_uri(operation: &str, request: &serde_json::Value) -> Option<String> {
    if !matches!(operation, "read" | "write") && !crate::app_files::is_asked(operation, request) {
        return None;
    }
    let object_uri = request
        .get("path")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let rooted = rooted_localhost_uri(object_uri)?;
    // A5-S3b: both principal-root areas take the protected path.
    let areas = ["localhost://Users/", "localhost://UsersAI/"];
    areas
        .iter()
        .any(|area| rooted.starts_with(area))
        .then_some(rooted)
}

/// The protected path's answer for one request, for a test that drives this
/// entry directly with a context it builds. The bridge's own callers reach it
/// through `handle_request`; no production caller needs this name.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn protected_principal_root_resource_response_for_test(
    bridge_ctx: &BridgeContext,
    operation: &str,
    request: &serde_json::Value,
) -> Option<serde_json::Value> {
    protected_principal_root_resource_response(bridge_ctx, operation, request)
}

/// A `write` of `elastos:webspace/files`. Only a protected place answers it with
/// the revision that the app goes on with.
fn is_typed_write(request: &serde_json::Value) -> bool {
    request["content"]["b64"].is_string()
}

pub(crate) fn request_content_bytes(request: &serde_json::Value) -> Result<Vec<u8>, String> {
    let Some(value) = request.get("content") else {
        return Err("write request missing content".to_string());
    };
    if let Some(text) = value.as_str() {
        return Ok(text.as_bytes().to_vec());
    }
    if let Some(text) = value["b64"].as_str() {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(text);
        return bytes.map_err(|err| format!("write content is no base64: {err}"));
    }
    serde_json::from_value::<Vec<u8>>(value.clone())
        .map_err(|err| format!("write content must be bytes or string: {err}"))
}

#[cfg(test)]
thread_local! {
    static READ_PREFLIGHT_GAP: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn after_read_preflight() {
    READ_PREFLIGHT_GAP.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(test)]
type ReadGap = (std::path::PathBuf, Box<dyn FnMut() + Send>);
#[cfg(test)]
static READ_REVISION_GAP: std::sync::Mutex<Option<ReadGap>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn run_read_revision_gap(data_dir: &std::path::Path) {
    // Only a read in the Home that set the hook runs it: tests share this slot.
    if let Some((dir, hook)) = READ_REVISION_GAP.lock().expect("revision gap").as_mut() {
        if dir == data_dir {
            hook();
        }
    }
}

#[cfg(test)]
fn set_read_revision_gap(hook: Option<ReadGap>) {
    *READ_REVISION_GAP.lock().expect("revision gap") = hook;
}

/// v2 sends bytes as base64. v1 keeps a JSON array of numbers.
pub(crate) fn read_content_value(bytes: &[u8], binary: bool) -> serde_json::Value {
    if binary {
        serde_json::json!({
            "b64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
        })
    } else {
        serde_json::json!(bytes)
    }
}

pub(crate) const WHOLE_OBJECT_RANGED_MAX_BYTES: u64 = 16 * 1024 * 1024;
const WHOLE_OBJECT_RANGED_LIMIT_MSG: &str =
    "ranged read of a whole-object store is limited to 16 MiB until a chunked format exists";

pub(crate) fn apply_read_window(
    mut bytes: Vec<u8>,
    offset: Option<u64>,
    length: Option<u64>,
) -> Vec<u8> {
    let start = usize::try_from(offset.unwrap_or(0)).unwrap_or(usize::MAX);
    if start >= bytes.len() {
        return Vec::new();
    }
    let end = match length {
        Some(length) => start
            .saturating_add(usize::try_from(length).unwrap_or(usize::MAX))
            .min(bytes.len()),
        None => bytes.len(),
    };
    if start == 0 && end == bytes.len() {
        return bytes;
    }
    bytes.truncate(end);
    bytes.drain(..start);
    bytes
}

pub(crate) fn provider_ok_result(data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "type": "resource_result",
        "result": {
            "status": "ok",
            "data": data,
        },
    })
}

pub(crate) fn provider_error_result(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "resource_result",
        "result": {
            "status": "error",
            "code": code,
            "message": message,
        },
    })
}

/// Why an admitted agent's model invoke is refused before dispatch when the
/// signed ceiling is 0. The request body is not a source of the ceiling.
enum ModelBudgetRefusal {
    SignedCeiling(u64),
}

impl ModelBudgetRefusal {
    fn response(self) -> serde_json::Value {
        let Self::SignedCeiling(held) = self;
        // The wire code is the existing `denied`. The sentence names the reason.
        resource_error_response(
            "denied",
            &format!("model_budget_exceeded: signed ceiling is {held}"),
        )
    }
}

/// Where a run of this app goes on record. An app in a machine has no stop of
/// its own here, so its runs end when Home locks, as those of a page.
pub(crate) fn model_runs_of(ctx: &BridgeContext) -> Option<Arc<crate::model_runs::ModelRuns>> {
    match (&ctx.stop, ctx.data_dir.as_deref()) {
        (Some(stop), _) => Some(stop.model_runs.clone()),
        (None, home) => home.map(crate::model_runs::of_pages),
    }
}

const AGENT_ACCOUNT_UNAVAILABLE: &str = "model_budget_exceeded: agent account unavailable";

/// An admitted agent whose launch holds neither a ceiling nor an account.
/// This applies when the build has agents. A stored person is not this
/// refusal. A verified device principal runs as before. A principal this
/// Home cannot show, including one the owner file no longer carries, is refused.
fn agent_run_without_account(ctx: &BridgeContext, operation: &str) -> Option<serde_json::Value> {
    if operation != "runs_create" || !crate::agents::build_allows() {
        return None;
    }
    if ctx.model_token_ceiling.is_some() || ctx.model_budget.is_some() {
        return None;
    }
    let (Some(data_dir), Some(principal_id)) =
        (ctx.data_dir.as_deref(), ctx.principal_id.as_deref())
    else {
        return None;
    };
    if principal_id.starts_with("device:")
        && crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, principal_id).is_ok()
    {
        return None;
    }
    let stored = match crate::auth::stored_principal_record(data_dir, principal_id) {
        Ok(Some(stored)) => stored,
        Ok(None) | Err(_) => {
            return Some(resource_error_response("denied", AGENT_ACCOUNT_UNAVAILABLE));
        }
    };
    if stored.kind != crate::auth::PrincipalKind::Agent {
        return None;
    }
    Some(resource_error_response("denied", AGENT_ACCOUNT_UNAVAILABLE))
}

/// Refuse a model invoke when the admitted agent's signed ceiling is 0.
/// `None` means this capsule is not an admitted agent: there is no ceiling
/// entry, and the model rule does not apply. The request is not an argument.
fn model_budget_refusal(ctx: &BridgeContext) -> Option<serde_json::Value> {
    let held = ctx.model_token_ceiling?;
    (held == 0).then(|| ModelBudgetRefusal::SignedCeiling(held).response())
}

/// The provider's offer policy is held by Runtime after a successful list.
/// Reserve the whole permitted input byte count plus 1,024 tokens for message
/// framing as a conservative input bound. The provider checks the serialized
/// input against this byte limit before dispatch.
/// Hosted output uses the provider adapter's `max(1, inline_bytes / 4)` rule;
/// local context limits may be larger, so take the larger output allowance.
fn cache_model_offers(budget: &ModelDispatchBudget, result: &serde_json::Value) {
    if result["status"] != "ok" {
        return;
    }
    let Some(offers) = result["data"]["offers"].as_array() else {
        return;
    };
    let revisions = &result["data"]["offer_revisions"];
    let mut held = budget.offers.write().unwrap_or_else(|err| err.into_inner());
    held.clear();
    for offer in offers {
        let (Some(id), Some(tokens), Some(revision)) = (
            offer["id"].as_str(),
            most_tokens_of_a_run(offer),
            offer["id"].as_str().and_then(|id| revisions[id].as_str()),
        ) else {
            continue;
        };
        held.insert(
            id.to_string(),
            ModelOfferBound {
                tokens,
                revision: revision.to_string(),
            },
        );
    }
}

/// What one run of this offer counts for in an agent's account.
pub(crate) fn most_tokens_of_a_run(offer: &serde_json::Value) -> Option<u64> {
    let input = offer["policy"]["input_bytes_limit"].as_u64()?;
    let output = offer["policy"]["inline_output_bytes_limit"].as_u64()?;
    let output = (output / 4)
        .max(1)
        .max(offer["context"]["max_output_tokens"].as_u64().unwrap_or(0));
    input.checked_add(1_024)?.checked_add(output)
}

async fn reserve_model_create(
    budget: &ModelDispatchBudget,
    ctx: &BridgeContext,
    request: &serde_json::Value,
    token: &CapabilityToken,
) -> Result<serde_json::Value, serde_json::Value> {
    let invalid = |message: &str| resource_error_response("invalid_resource_invoke", message);
    // The Bus normalizer keeps the request ID in its stamped binding.
    let (Some(offer_id), Some(operation), Some(request_id), Some(input)) = (
        request["offer_id"].as_str(),
        request["operation"].as_str(),
        request["runtime_binding"]["request_id"].as_str(),
        request.get("input"),
    ) else {
        return Err(invalid(
            "model runs_create needs offer_id, operation, request_id and input",
        ));
    };
    let bound = budget
        .offers
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(offer_id)
        .cloned()
        .ok_or_else(|| invalid("model offer must be listed before a run"))?;
    // `bound` goes out with the run, so this is the last look at what is there.
    let allowed = current_plan_step().and_then(|step| step.asks_model);
    if allowed.is_some_and(|revision| revision != bound.revision) {
        let why = "the model or its settings changed since this plan was made";
        return Err(resource_error_response("model_changed", why));
    }
    let binding = RuntimeCreateBinding {
        schema: RUNTIME_CREATE_BINDING_SCHEMA.to_string(),
        principal_id: budget.agent.principal().to_string(),
        session_id: ctx.capsule_id.clone(),
        capsule_id: ctx.capsule_id.clone(),
        grant_id: token.id().to_string(),
        request_id: request_id.to_string(),
        offer_id: offer_id.to_string(),
        operation: operation.to_string(),
        input_hash: model_input_hash(input).map_err(|_| invalid("invalid model input"))?,
    };
    binding
        .validate(offer_id, operation, input)
        .map_err(|_| invalid("invalid model run binding"))?;
    let account = budget.account.clone();
    let agent = budget.agent.clone();
    let run = RunKey::of(&binding, &bound.revision);
    let offer = offer_id.to_string();
    tokio::task::spawn_blocking(move || {
        account.reserve_for_offer(&agent, &run, bound.tokens, Some(&offer))
    })
    .await
    .map_err(|_| resource_error_response("denied", "model budget worker failed"))?
    .map_err(budget_refusal_response)?;
    Ok(serde_json::json!({
        "op": "runs_create", "offer_id": offer_id, "operation": operation,
        "input": input, "runtime_binding": binding,
        "expected_execution_binding_hash": bound.revision,
    }))
}

fn budget_refusal_response(refusal: BudgetRefusal) -> serde_json::Value {
    match refusal {
        BudgetRefusal::ConflictingRetry => resource_error_response(
            "invalid_resource_invoke",
            "request_id conflicts with an existing model hold",
        ),
        BudgetRefusal::OverCap {
            asked,
            held,
            ceiling,
        } => resource_error_response(
            "denied",
            &format!("model_budget_exceeded: run needs {asked} tokens; {held} of {ceiling} held"),
        ),
        BudgetRefusal::Record(name) => record_refusal_response(name),
        BudgetRefusal::HoldsFull => {
            resource_error_response("denied", "model_budget_exceeded: holds are full")
        }
        BudgetRefusal::HostedRun => resource_error_response(
            crate::api::gateway::HOSTED_AGENT_RUN_REFUSED,
            crate::api::gateway::HOSTED_AGENT_RUN_SENTENCE,
        ),
        _ => resource_error_response("denied", AGENT_ACCOUNT_UNAVAILABLE),
    }
}

/// A stored-record refusal. `LOCK_ORDER` stays an internal sentence.
fn record_refusal_response(name: &'static str) -> serde_json::Value {
    if name == crate::agents::LOCK_ORDER {
        return resource_error_response(
            "agent_record_unavailable",
            say!("server.the_agent_record_cannot_be_charged_for_this"),
        );
    }
    resource_error_response("agent_record_unavailable", name)
}

pub(crate) fn resource_error_response(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "error",
        "code": code,
        "message": message,
    })
}

mod requests;
pub(crate) use requests::*;

pub async fn handle_remote_request(
    line: &str,
    api_url: &str,
    client_token: &str,
    capsule_id: &str,
    manifest_capabilities: &[AuthorityBound],
    principal_id: Option<&str>,
) -> Result<serde_json::Value> {
    handle_remote_request_with_audit_dir(
        line,
        api_url,
        client_token,
        capsule_id,
        manifest_capabilities,
        principal_id,
        None,
    )
    .await
}

pub async fn handle_remote_request_with_audit_dir(
    line: &str,
    api_url: &str,
    client_token: &str,
    capsule_id: &str,
    manifest_capabilities: &[AuthorityBound],
    principal_id: Option<&str>,
    audit_data_dir: Option<&Path>,
) -> Result<serde_json::Value> {
    if line.len() > MAX_RESOURCE_FRAME_BYTES {
        return Ok(request_too_large_envelope());
    }

    let api_base = LoopbackHttpBaseUrl::parse(api_url).map_err(|e| {
        anyhow::anyhow!(
            "attached component bridge requires a local runtime API URL; rejecting remote transport: {}",
            e
        )
    });

    let envelope: serde_json::Value =
        serde_json::from_str(line.trim()).context("Invalid JSON from guest")?;

    let id = envelope["id"].as_u64().unwrap_or(0);
    let request = &envelope["request"];
    let request_type = request["type"].as_str().unwrap_or("");
    // A resource_invoke checks the URL after its "requested" record, so a bad
    // URL still leaves a "completed / error" record. Every other request is
    // refused here, as before.
    let api_base = if request_type == "resource_invoke" {
        api_base
    } else {
        Ok(api_base?)
    };
    let client = crate::tls_provider::reqwest_loopback_client_builder().build()?;

    let response = match request_type {
        "resource_invoke" => {
            if request["uri"]
                .as_str()
                // The provider scheme as dispatch reads it, so `object?x` and
                // `object#x` are the object provider too (upstream 2.0.2).
                .is_some_and(|uri| provider_scheme_for_resource_uri(uri).as_deref() == Ok("object"))
            {
                return Ok(serde_json::json!({
                    "id": id,
                    "response": resource_error_response(
                        "principal_context_required",
                        "principal-root storage requires an in-runtime protected storage bridge",
                    ),
                }));
            }
            let dispatch = match resource_invoke_dispatch(request, principal_id, audit_data_dir) {
                Ok(dispatch) => dispatch,
                Err(err) => {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": {
                            "type": "error",
                            "code": err.code,
                            "message": err.message,
                        }
                    }));
                }
            };
            let cap_token = request["token"].as_str().unwrap_or("");
            // Audit as local dispatch does: "requested" once the request
            // parses, then one "completed" record for every way out, refusals
            // included.
            let audit_id = format!(
                "component-invoke:{}",
                elastos_runtime::capability::pending::RequestId::new()
            );
            let audit = |phase: &str, outcome: &str| -> Result<()> {
                match audit_data_dir {
                    Some(data_dir) => record_component_invoke_event(
                        data_dir,
                        ComponentInvokeAudit {
                            capsule_id,
                            principal_id,
                            audit_id: &audit_id,
                            phase,
                            resource: &dispatch.resource,
                            operation: &dispatch.operation,
                            outcome,
                        },
                    ),
                    None => Ok(()),
                }
            };
            audit("requested", "pending")?;
            // A capsule attached to a running Runtime is never the program
            // of a content launch: a launch name is refused first, before the
            // Runtime's address is looked at, goes to no provider, and is
            // audited as every refusal here is.
            if dispatch.scheme == "launch" {
                audit("completed", "denied")?;
                let mut refusal = resource_error_response("not_found", NO_LAUNCH);
                refusal["audit"] = serde_json::Value::String(audit_id.clone());
                return Ok(serde_json::json!({"id": id, "response": refusal}));
            }
            let api_base = match api_base {
                Ok(api_base) => api_base,
                Err(err) => {
                    audit("completed", "error")?;
                    return Err(err);
                }
            };
            let refusal = if !manifest_allows_resource(
                manifest_capabilities,
                &dispatch.resource,
                &dispatch.required_action.to_string(),
                principal_id,
                audit_data_dir,
            ) {
                Some(manifest_denied_response(
                    manifest_capabilities,
                    &spelled_as(request["uri"].as_str().unwrap_or(""), &dispatch.resource),
                    &dispatch.required_action.to_string(),
                ))
            } else if let Err(message) = reject_localhost_user_area_root(&dispatch.resource)
                .and_then(|_| reject_localhost_parent_segments(&dispatch.resource))
            {
                Some(resource_error_response("invalid_resource_invoke", &message))
            } else if cap_token.is_empty() {
                Some(resource_error_response(
                    "missing_token",
                    "resource_invoke requires a capability token",
                ))
            } else if let Some(refusal) = agents_area_dispatch_refusal(&dispatch) {
                Some(refusal)
            } else if principal_root_read_write_uri(&dispatch.operation, &dispatch.request)
                .is_some()
            {
                Some(resource_error_response(
                    "principal_context_required",
                    "principal-root storage requires an in-runtime protected storage bridge",
                ))
            } else if dispatch.scheme == "assistant" {
                Some(resource_error_response(
                    "principal_context_required",
                    say!("server.open_assistant_on_the_home_that_stores_your"),
                ))
            } else if matches!(dispatch.scheme.as_str(), "services" | "system") {
                Some(resource_error_response("denied", ONLY_HOMES_OWN_APP))
            } else if dispatch.scheme == "model" && dispatch.operation != "offers_list" {
                // The HTTP route refuses runs too, as plain text; answer here
                // in the Bus shape and never post the guest's body.
                Some(resource_error_response(
                    "principal_context_required",
                    "model runs require the in-runtime Bus bridge, which binds them to a principal",
                ))
            } else {
                None
            };
            if let Some(mut refusal) = refusal {
                audit("completed", "denied")?;
                refusal["audit"] = serde_json::Value::String(audit_id.clone());
                return Ok(serde_json::json!({
                    "id": id,
                    "response": refusal,
                }));
            }

            tracing::debug!(
                "[remote-resource-bridge] resource_invoke {}/{} token_present={}",
                dispatch.scheme,
                dispatch.operation,
                !cap_token.is_empty()
            );

            let url = match api_base.join(&format!(
                "/api/provider/{}/{}",
                dispatch.scheme, dispatch.operation
            )) {
                Ok(url) => url,
                Err(err) => {
                    audit("completed", "error")?;
                    return Err(err);
                }
            };
            let req = client
                .post(url)
                .header("Authorization", format!("Bearer {}", client_token))
                .header("X-Elastos-Capsule-Id", capsule_id)
                .header("X-Capability-Token", cap_token)
                .json(&dispatch.request);

            let resp = match req.send().await {
                Ok(resp) => resp,
                Err(err) => {
                    audit("completed", "error")?;
                    return Err(err.into());
                }
            };
            let status = resp.status();
            // A reply that is not JSON (a plain-text 403, a cut-off body) is
            // an error outcome, and still gets its "completed" record.
            let body: serde_json::Value = match resp
                .bytes()
                .await
                .map_err(anyhow::Error::from)
                .and_then(|bytes| serde_json::from_slice(&bytes).map_err(anyhow::Error::from))
            {
                Ok(body) => body,
                Err(err) => {
                    audit("completed", "error")?;
                    return Err(err.context(format!(
                        "provider reply for {}/{} was not JSON (HTTP {status})",
                        dispatch.scheme, dispatch.operation
                    )));
                }
            };
            tracing::debug!(
                "[remote-resource-bridge] {}/{} -> {}",
                dispatch.scheme,
                dispatch.operation,
                status
            );
            audit(
                "completed",
                if status.is_success() {
                    invoke_outcome(&body)
                } else {
                    "error"
                },
            )?;
            serde_json::json!({
                "type": "resource_result",
                "result": body,
                "audit": audit_id,
            })
        }
        "request_capability" => {
            let api_base = api_base?;
            let resource = request["resource"].as_str().unwrap_or("");
            let action_str = request["action"].as_str().unwrap_or("execute");
            let reason = request["reason"].as_str().unwrap_or("");
            if let Some(refusal) = validate_capability_request_bounds(id, resource, reason) {
                return Ok(refusal);
            }
            // Nor is a launch name ever sent on to be put to the shell.
            let target = request_target(resource);
            if target == RequestTarget::BrowserInternet {
                return Ok(bridge_error_envelope(id, "denied", BROWSER_INTERNET_DENIAL));
            }
            if target == RequestTarget::OpenedArchive {
                return Ok(bridge_error_envelope(id, "denied", OPENED_ARCHIVE_DENIAL));
            }
            if target == RequestTarget::Launch {
                let response = resource_error_response("not_found", NO_LAUNCH);
                return Ok(serde_json::json!({"id": id, "response": response}));
            }
            if let Some(why) = only_for_homes_own_app(resource) {
                return Ok(bridge_error_envelope(id, "denied", why));
            }

            let data_dir = audit_data_dir;
            let scoped_resource = match scope_current_user_alias(resource, principal_id, data_dir) {
                Ok(resource) => resource,
                Err(message) => {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": {
                            "type": "error",
                            "code": "principal_context_required",
                            "message": message,
                        }
                    }));
                }
            };
            let resource = scoped_resource.as_str();
            if let Some(refusal) = validate_capability_request_bounds(id, resource, reason) {
                return Ok(refusal);
            }
            if let Some(refusal) = agents_area_capability_refusal(resource, action_str) {
                return Ok(serde_json::json!({
                    "id": id,
                    "response": refusal,
                }));
            }
            if target == RequestTarget::Wallet {
                let action = match parse_action(action_str) {
                    Some(action) => action,
                    None => {
                        return Ok(bridge_error_envelope(
                            id,
                            "invalid_action",
                            &format!("Unknown action: {action_str}"),
                        ));
                    }
                };
                if let Err(message) = ensure_generic_wallet_capability(resource, action) {
                    return Ok(bridge_error_envelope(id, "generic_wallet_denied", &message));
                }
            }
            // The word as the Runtime will read it. One that is no action
            // word is on no ask; without asks the Runtime's API refuses it.
            let asked = action_str.to_lowercase();
            if !manifest_allows_resource(
                manifest_capabilities,
                resource,
                &asked,
                principal_id,
                data_dir,
            ) {
                return Ok(serde_json::json!({
                    "id": id,
                    "response": manifest_denied_response(manifest_capabilities, resource, &asked),
                }));
            }
            if let Err(message) = reject_localhost_user_area_root(resource)
                .and_then(|_| reject_localhost_parent_segments(resource))
            {
                return Ok(serde_json::json!({
                    "id": id,
                    "response": resource_error_response("principal_context_required", &message),
                }));
            }

            if let (Some(dir), Some(principal)) = (data_dir, principal_id) {
                if let Err(error) = crate::agents::refuse_inactive_agent(dir, principal) {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": {
                            "type": "error",
                            "code": "agent_inactive",
                            "message": error.to_string(),
                        },
                    }));
                }
            }

            // This program asked before and went on. Its question stands in Home.
            let turn = capability_wait::turn(&ResourceId::new(resource)).await;
            let stood = asked_beside_home(&client, client_token, resource, &asked).await?;
            let body: serde_json::Value = match &stood {
                Some(_) => serde_json::Value::Null,
                None => {
                    let resp = client
                        .post(api_base.join("/api/capability/request")?)
                        .header("Authorization", format!("Bearer {}", client_token))
                        .json(&serde_json::json!({
                            "resource": resource,
                            "action": action_str,
                            "reason": reason,
                        }))
                        .send()
                        .await?;
                    resp.json().await?
                }
            };

            if let Some(token) = body.get("token").and_then(|t| t.as_str()) {
                remote_capability_token_response(token, &body)
            } else {
                match body.get("status").and_then(|s| s.as_str()) {
                    Some("denied") | Some("auto_denied") | Some("expired")
                    | Some("unavailable") => {
                        return Ok(serde_json::json!({
                            "id": id,
                            "response": {
                                "type": "error",
                                "code": body.get("status").and_then(|s| s.as_str()).unwrap_or("denied"),
                                "message": body.get("reason").and_then(|r| r.as_str()).unwrap_or("capability request denied"),
                            }
                        }));
                    }
                    _ => {}
                }
                let request_url =
                    match stood {
                        Some(url) => url,
                        None => {
                            let request_id =
                                body.get("request_id").and_then(|r| r.as_str()).ok_or_else(
                                    || anyhow::anyhow!("capability response missing request_id"),
                                )?;
                            api_base.join(&format!("/api/capability/request/{}", request_id))?
                        }
                    };
                let mut waiting = RemoteCapabilityCancelGuard::new(
                    client.clone(),
                    request_url.clone(),
                    client_token,
                    turn,
                );
                let mut token = None;
                let until = tokio::time::Instant::now() + WAIT_FOR_A_PERSON;
                while tokio::time::Instant::now() < until {
                    tokio::time::sleep(std::time::Duration::from_millis(
                        CAPABILITY_APPROVAL_POLL_MS,
                    ))
                    .await;
                    let resp = client
                        .get(request_url.clone())
                        .header("Authorization", format!("Bearer {}", client_token))
                        .send()
                        .await?;
                    let status: serde_json::Value = resp.json().await?;
                    if let Some(granted) = status.get("token").and_then(|t| t.as_str()) {
                        token = Some(remote_capability_token_response(granted, &status));
                        waiting.disarm().await;
                        break;
                    }
                    match status.get("status").and_then(|s| s.as_str()) {
                        Some("denied") | Some("expired") => {
                            waiting.disarm().await;
                            return Ok(serde_json::json!({
                                "id": id,
                                "response": {
                                    "type": "error",
                                    "code": status.get("status").and_then(|s| s.as_str()).unwrap_or("error"),
                                    "message": status.get("reason").and_then(|r| r.as_str()).unwrap_or("capability request failed"),
                                }
                            }));
                        }
                        _ => {}
                    }
                }

                match token {
                    Some(token) => token,
                    None => {
                        // An answer that comes after this look waits for the app.
                        waiting.let_stand(resource, &asked).await;
                        return Ok(still_waits(id));
                    }
                }
            }
        }
        "ping" => serde_json::json!({"type": "pong"}),
        "get_runtime_info" => serde_json::json!({
            "type": "runtime_info",
            "version": env!("ELASTOS_VERSION"),
            "capsule_count": 0,
        }),
        request_type if is_runtime_control_request(request_type) => serde_json::json!({
            "type": "error",
            "code": "not_capsule_kernel_abi",
            "message": format!("{} is not exposed through the capsule kernel ABI", request_type),
        }),

        _ => serde_json::json!({
            "type": "error",
            "code": "unknown_request",
            "message": format!(say!("server.unknown_request_type_request_type"), request_type = request_type),
        }),
    };

    Ok(serde_json::json!({
        "id": id,
        "response": response,
    }))
}

struct ComponentInvokeAudit<'a> {
    capsule_id: &'a str,
    principal_id: Option<&'a str>,
    audit_id: &'a str,
    phase: &'a str,
    resource: &'a str,
    operation: &'a str,
    outcome: &'a str,
}

fn record_component_invoke_event(data_dir: &Path, event: ComponentInvokeAudit<'_>) -> Result<()> {
    let occurred_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    // The person an agent acts for is read from the actor's stored record, so
    // an agent's every bridge call names both. A person record holds no owner,
    // and an event for one keeps the reason it has always had.
    let owner = event.principal_id.and_then(|principal_id| {
        crate::auth::stored_principal_record(data_dir, principal_id)
            .ok()
            .flatten()
            .and_then(|record| record.owner)
    });
    crate::auth::append_audit_event(
        data_dir,
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:{}", random_hex(16)),
            event_type: format!("component.invoke.{}", event.phase),
            principal_id: event.principal_id.map(ToString::to_string),
            proof_binding_id: None,
            session_id: Some(event.capsule_id.to_string()),
            challenge_id: Some(event.audit_id.to_string()),
            capsule_id: Some(event.capsule_id.to_string()),
            result: event.outcome.to_string(),
            reason: match owner {
                Some(owner) => format!("{} {} owner={owner}", event.operation, event.resource),
                None => format!("{} {}", event.operation, event.resource),
            },
            occurred_at,
            signer_did: None,
            signature: None,
        },
    )
}

fn random_hex(bytes_len: usize) -> String {
    let mut bytes = vec![0u8; bytes_len];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A ceiling of resource patterns alone: any action on each, as a
    /// manifest without asks gives.
    fn any_action(resources: Vec<String>) -> Vec<AuthorityBound> {
        resources.into_iter().map(AuthorityBound::from).collect()
    }
    use ed25519_dalek::SigningKey;
    use elastos_runtime::{
        capability::token::{Action, CapabilityToken, ResourceId, TokenConstraints},
        primitives::time::SecureTimestamp,
        provider::{Provider, ProviderError, ResourceRequest, ResourceResponse},
    };
    use std::sync::Arc;
    use tokio::sync::Mutex;

    /// `capsules/agent-host/bridge-read-content.json` is what `read_content_value`
    /// returns. The guest decodes that file. A new reply shape fails here.
    #[test]
    fn read_content_value_matches_the_agent_host_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../capsules/agent-host/bridge-read-content.json"
        ))
        .expect("bridge read fixture");
        let rows = fixture.as_array().expect("bridge read rows");
        assert!(!rows.is_empty());
        for row in rows {
            let bytes: Vec<u8> = serde_json::from_value(row["bytes"].clone()).expect("bytes");
            let binary = row["binary"].as_bool().expect("binary");
            assert_eq!(
                read_content_value(&bytes, binary),
                row["content"],
                "{binary}"
            );
        }
    }

    #[test]
    fn a_v2_read_names_every_localhost_root_this_path_does_not_offer() {
        assert_eq!(unoffered_v2_read_root("localhost://Local/a"), None);
        assert_eq!(
            unoffered_v2_read_root("localhost://MyWebSite/a"),
            Some("MyWebSite")
        );
        assert_eq!(unoffered_v2_read_root("localhost://Public/a"), None);
        assert_eq!(unoffered_v2_read_root("localhost://Users/self/a"), None);
        for root in ["ElastOS", "AppCapsules", "UsersAI", "WebSpaces"] {
            assert_eq!(
                unoffered_v2_read_root(&format!("localhost://{root}/a")),
                Some(root),
                "{root} is named"
            );
        }
        assert_eq!(unoffered_v2_read_root("https://example/a"), None);
    }

    // The grant guest requests execute, passes its grant to get_did, and checks
    // the status, audit id, nonempty reply and trailer before it returns.
    fn did_guest_wasm() -> Vec<u8> {
        let uri = "localhost://did/get_did";
        let source = include_str!("../../../tests/fixtures/components/v2-grant.wat")
            .replace(
                "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt",
                uri,
            )
            .replace(
                "i32.const 57 i32.store",
                &format!("i32.const {} i32.store", uri.len()),
            )
            .replace(
                r#"(data (i32.const 192) "read")"#,
                r#"(data (i32.const 192) "get_did") (data (i32.const 240) "execute")"#,
            )
            .replace("i32.const 76 i32.const 4", "i32.const 76 i32.const 7")
            .replace(r"\c0\00\00\00\04", r"\f0\00\00\00\07")
            .replace("to read", "get DID")
            .replace(r#"{\"max_bytes\":64}"#, "{}")
            .replace("i32.const 96 i32.const 16", "i32.const 96 i32.const 2")
            .replace(
                "i32.add i32.const 64 i32.gt_u",
                "i32.add i32.const 4096 i32.gt_u",
            );
        wat::parse_str(source).unwrap()
    }

    // The test owner grants its one pending request. Only the DID endpoint is a fixture.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ns1_bus_v2_guest_invokes_localhost_did() {
        use elastos_compute::providers::{ActivationOutcome, ComponentProvider};
        use elastos_compute::{ComputeProvider, ResidentLifecycle};
        use elastos_runtime::capability::GrantDuration;
        let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
            "../../../tests/fixtures/components/bus-v1/capsule.json"
        ))
        .unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        manifest.capabilities = vec!["localhost://did/*".into()];
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = manifest.resource_authority_bounds();
        let did = Arc::new(CapturingProvider::default());
        ctx.provider_registry
            .register_sub_provider("did", did.clone())
            .await
            .unwrap();
        let component = ComponentProvider::new();
        component.set_bus_hostcall_async(Arc::new(move |line, capsule, _| {
            let mut ctx = ctx.clone();
            ctx.capsule_id = capsule.into();
            ctx.session_id = capsule.into();
            Box::pin(async move {
                let envelope: serde_json::Value = serde_json::from_str(line).unwrap();
                let request = &envelope["request"];
                let bridge = handle_component_resource_request(line, ctx.clone());
                let response = if request["type"] == "request_capability" {
                    // Poll the bridge first. It files the request before its first approval sleep.
                    let approve = async {
                        let pending = ctx.pending_store.list_pending().await;
                        assert_eq!(pending.len(), 1);
                        let ask = &pending[0];
                        assert_eq!(ask.resource.as_str(), "localhost://did/get_did");
                        assert_eq!(ask.action, Action::Execute);
                        let token = ctx.capability_manager.grant(
                            &ctx.capsule_id,
                            ask.resource.clone(),
                            ask.action,
                            TokenConstraints::default(),
                            None,
                        );
                        ctx.pending_store
                            .grant_request(ask.id.as_str(), token, GrantDuration::Session)
                            .await
                            .unwrap();
                    };
                    tokio::join!(biased; bridge, approve).0
                } else {
                    assert_eq!(request["type"], "resource_invoke");
                    assert_eq!(request["uri"], "localhost://did/get_did");
                    assert_eq!(request["operation"], "get_did");
                    bridge.await
                };
                response.map(|v| v.to_string()).map_err(|e| e.to_string())
            })
        }));
        let handle = component
            .load_admitted(did_guest_wasm(), manifest)
            .await
            .unwrap();
        let mut resident = component.start_resident(&handle).await.unwrap();
        // The guest gets 40 s total for the 30 s approval and 2 s provider deadlines.
        let outcome = tokio::time::timeout(Duration::from_secs(40), resident.ended()).await;
        if outcome.is_err() {
            component.stop(&handle).await.unwrap();
        }
        assert_eq!(outcome.unwrap(), ActivationOutcome::Returned);
        let calls = did.requests().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["op"], "get_did");
    }

    #[test]
    fn ns1_bridge_resolves_localhost_local_services_and_refuses_invalid_names() {
        for (uri, scheme) in [
            ("localhost://did/get_did", "did"),
            ("localhost://model/offers", "model"),
            ("localhost://object/list", "object"),
            ("localhost://wallet/meta/status", "wallet"),
            ("localhost://Users/self/doc.md", "localhost"),
        ] {
            assert_eq!(
                provider_scheme_for_resource_uri(uri).unwrap(),
                scheme,
                "{uri}"
            );
        }
        for bad in [
            "localhost://chain/esc/balance",
            "localhost://Did/get_did",
            "localhost://object?x",
            "localhost://UnknownRoot/x",
        ] {
            assert!(provider_scheme_for_resource_uri(bad).is_err(), "{bad}");
        }
    }

    /// UsersAI is refused by name on a v2 read before the protected path,
    /// with a principal and without one. Users stays offered.
    #[tokio::test]
    async fn a_v2_read_of_users_ai_is_refused_by_name_with_or_without_a_principal() {
        let read = |id: u64, uri: &str, revision: bool| {
            let mut body = serde_json::json!({"path": uri});
            if revision {
                body["check_revision"] = serde_json::Value::Bool(true);
            }
            serde_json::json!({
                "id": id,
                "request": {
                    "type": "resource_invoke",
                    "uri": uri,
                    "operation": "read",
                    "token": "tok",
                    "body": body,
                }
            })
            .to_string()
        };
        let code = |response: serde_json::Value| {
            response["response"]["code"]
                .as_str()
                .unwrap_or("")
                .to_string()
        };
        let users_ai = "localhost://UsersAI/self/note.txt";
        let open = handle_request(&read(1, users_ai, true), &Some(bridge_context()))
            .await
            .expect("bridge");
        assert_eq!(code(open.clone()), "root_not_offered", "{open}");
        assert_eq!(
            open["response"]["message"], "UsersAI is not offered",
            "{open}"
        );

        let mut protected = bridge_context();
        protected.principal_id = Some("person:local:active".into());
        protected.data_dir = Some(std::env::temp_dir());
        protected.manifest_capabilities = any_action(vec![format!("{users_ai}")]);
        let closed = handle_request(&read(2, users_ai, true), &Some(protected))
            .await
            .expect("bridge");
        assert_eq!(code(closed.clone()), "root_not_offered", "{closed}");
        assert_eq!(
            closed["response"]["message"], "UsersAI is not offered",
            "{closed}"
        );

        let v1 = handle_request(&read(3, users_ai, false), &Some(bridge_context()))
            .await
            .expect("bridge");
        assert_ne!(code(v1.clone()), "root_not_offered", "{v1}");
        let users = handle_request(
            &read(4, "localhost://Users/self/note.txt", true),
            &Some(bridge_context()),
        )
        .await
        .expect("bridge");
        assert_ne!(code(users.clone()), "root_not_offered", "{users}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn s5_p2_object_bridge_binds_every_operation_to_launched_x() {
        if crate::agents::require_build().is_err() {
            return;
        }
        let home = crate::api::routes::tests::ProbeLaunch::new(&["s5-x", "s5-y"]).await;
        let x = home.agents[0].clone();
        let y = home.agents[1].clone();
        let _vm_id = home.launched_instance_id(&x).await;
        let x_root = home.root(&x);
        let y_root = home.root(&y);
        let y_file = home
            .data_dir
            .join(y_root.trim_start_matches("localhost://"))
            .join("memory/notes.md");
        std::fs::create_dir_all(y_file.parent().unwrap()).unwrap();
        std::fs::write(&y_file, b"Y private bytes").unwrap();
        for op in [
            "roots",
            "list",
            "stat",
            "read",
            "download",
            "write",
            "mkdir",
            "rename",
            "move",
            "copy",
            "trash",
            "restore",
            "delete_permanently",
            "empty_trash",
            "status",
            "events",
            "publish",
            "unpublish",
            "repair",
            "share",
            "list_runtime_custody",
            "import_runtime_custody",
            "buy",
            "open_viewer",
            "read_viewer",
            "close_viewer",
        ] {
            let request = |principal: &str, root: &str| {
                serde_json::json!({
                    "uri": format!("elastos://object/{op}"), "operation": op,
                    "body": {"principal_id": principal, "uri": format!("{root}/memory/notes.md"),
                        "target_parent_uri": format!("{root}/memory"), "destination_uri": format!("{root}/memory")}
                })
            };
            assert!(
                resource_invoke_dispatch(&request(&x, &x_root), Some(&x), Some(&home.data_dir))
                    .is_ok(),
                "P2 own {op}"
            );
            let foreign =
                resource_invoke_dispatch(&request(&y, &y_root), Some(&x), Some(&home.data_dir));
            assert!(
                foreign.is_err(),
                "P2 {op}: X reached Y's object through the bridge"
            );
            assert_eq!(
                std::fs::read(&y_file).unwrap(),
                b"Y private bytes",
                "P2 {op}"
            );
            assert!(
                home.pending_store.list_pending().await.is_empty(),
                "P2 {op}"
            );
        }
    }

    #[derive(Default)]
    struct CapturingProvider {
        requests: Mutex<Vec<serde_json::Value>>,
    }

    impl CapturingProvider {
        async fn requests(&self) -> Vec<serde_json::Value> {
            self.requests.lock().await.clone()
        }
    }

    #[async_trait::async_trait]
    impl Provider for CapturingProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "raw provider fixture does not implement ResourceRequest".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["localhost"]
        }

        fn name(&self) -> &'static str {
            "capturing-localhost"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({
                "status": "ok",
                "data": {
                    "ok": true
                }
            }))
        }
    }

    #[derive(Default)]
    struct CapturingWalletProvider {
        requests: Mutex<Vec<serde_json::Value>>,
    }

    impl CapturingWalletProvider {
        async fn requests(&self) -> Vec<serde_json::Value> {
            self.requests.lock().await.clone()
        }
    }

    #[async_trait::async_trait]
    impl Provider for CapturingWalletProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "raw wallet fixture does not implement ResourceRequest".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["wallet"]
        }

        fn name(&self) -> &'static str {
            "capturing-wallet"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(serde_json::json!({
                "status": "ok",
                "request_id": "wallet-approval:test"
            }))
        }
    }

    /// The bridge a parked plan wait uses. Fields the wait reads are the caller's.
    #[cfg(unix)]
    fn plan_wait_bridge(
        data_dir: &Path,
        requester_id: &str,
        capsule_id: &str,
        session_id: &str,
    ) -> BridgeContext {
        let mut ctx = bridge_context();
        ctx.capsule_id = capsule_id.to_string();
        ctx.session_id = session_id.to_string();
        ctx.principal_id = Some(requester_id.to_string());
        ctx.manifest_capabilities.clear();
        ctx.data_dir = Some(data_dir.to_path_buf());
        ctx
    }

    /// Park the same way a guest status read does. The caller is the waiting agent.
    #[cfg(unix)]
    pub(crate) fn park_agent_plan_result_for_test(
        data_dir: &Path,
        request_id: &str,
        owner_id: &str,
        requester_id: &str,
        capsule_id: &str,
        session_id: &str,
    ) -> serde_json::Value {
        let bridge_ctx = plan_wait_bridge(data_dir, requester_id, capsule_id, session_id);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(super::park_for_agent_plan_result(
                &bridge_ctx,
                data_dir,
                request_id,
                owner_id,
                requester_id,
            ))
    }

    #[cfg(unix)]
    pub(crate) fn plan_wait_bridge_for_test(
        data_dir: &Path,
        requester_id: &str,
        capsule_id: &str,
        session_id: &str,
    ) -> BridgeContext {
        plan_wait_bridge(data_dir, requester_id, capsule_id, session_id)
    }

    #[cfg(unix)]
    pub(crate) async fn wait_without_a_door(ctx: &BridgeContext, service: &str) {
        use crate::api::home_door::{has_no_door, HomeCall};
        use crate::collaboration_direct_messages::{app_calls::ConnectionCall, app_inbox::AppCall};

        assert!(has_no_door(ctx.data_dir.as_deref().unwrap()));
        let event = AppCall::NextEvent(Default::default());
        let next = ConnectionCall::Next {
            service: service.into(),
        };
        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(crate::principal_did::MESSAGING_NEXT_EVENT),
            Action::Message,
            TokenConstraints::default(),
            None,
        );
        let waits = async {
            ask_the_door(ctx, HomeCall::Message(event)).await;
            ask_the_door(ctx, HomeCall::Connection(next)).await;
        };
        capability_wait::with_grant(&token, waits).await;
    }

    /// A call that Home cannot read, and Home's own question from an app, stop
    /// here. Neither becomes the question that opens People for an app.
    #[cfg(unix)]
    #[tokio::test]
    async fn people_hears_no_call_that_home_cannot_read() {
        let home = tempfile::tempdir().unwrap();
        let ctx = plan_wait_bridge(home.path(), "person:a", "own-1", "own-1");
        let ask = async |operation: &str, request: serde_json::Value| {
            let asked = ResourceInvokeDispatch {
                scheme: "people".into(),
                operation: operation.into(),
                request,
                resource: format!("localhost://people/app/{operation}"),
                required_action: Action::Read,
                use_spent: false,
            };
            ask_own(&ctx, OwnApp::People, Some(&asked)).await["code"].clone()
        };
        let read = serde_json::json!({"op": "summary"});
        assert_eq!(ask("summary", read).await, "denied");
        let other = serde_json::json!({"op": "summary", "launch": "own-2"});
        assert_eq!(ask("summary", other).await, "invalid");
        let homes = serde_json::json!({"op": "opened"});
        assert_eq!(ask("opened", homes).await, "invalid");
    }

    /// An app asks for a person to write to them, or to ask an app of theirs.
    /// One that names neither right learns nothing about people. One that only
    /// answers gets the person with the question.
    #[test]
    fn an_app_that_writes_to_people_or_asks_them_may_have_one_chosen() {
        use elastos_common::AskAction;
        let mut ctx = bridge_context();
        for (right, may) in [
            ("elastos://messaging/inbox/send", true),
            ("elastos://messaging/inbox/next_event", true),
            ("elastos://connections/ask/echo.example", true),
            ("elastos://connections/answer/echo.example", false),
            ("elastos://connections/ask/*", false),
            ("elastos://connections/ask/", false),
            ("localhost://Local/SharedByLocalUsersAndBots/Home/*", false),
        ] {
            ctx.manifest_capabilities = vec![AuthorityBound {
                resource: right.into(),
                actions: Some(vec![AskAction::Message]),
            }];
            assert_eq!(is_about_people(&ctx), may, "{right}");
            ctx.manifest_capabilities[0].actions = Some(vec![AskAction::Read]);
            assert!(!is_about_people(&ctx), "{right}, but not to write or ask");
        }
        ctx.manifest_capabilities.clear();
        assert!(!is_about_people(&ctx));
    }

    /// The one way in for apps and agents answers nothing while Home is locked,
    /// so it holds for an app that a lock could not stop.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_locked_home_answers_no_call_of_a_living_app() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        crate::HomeKeyVault::unlock_for_test(home.path()).unwrap();
        let ctx = plan_wait_bridge(home.path(), "person:owner", "capsule:app", "session:app");
        let ctx = Some(ctx);
        let calls = [
            serde_json::json!({"type": "request_capability", "resource": "localhost://Local/a", "action": "x"}),
            serde_json::json!({"type": "resource_invoke", "uri": "localhost://did", "operation": "get_did", "token": ""}),
            serde_json::json!({"type": "resource_invoke", "uri": "localhost://Local/a", "operation": "read", "token": ""}),
        ];
        let code = async |call: &serde_json::Value| {
            let line = serde_json::json!({"id": 7, "request": call}).to_string();
            let answer = handle_request(&line, &ctx).await.unwrap();
            assert_eq!(answer["id"], 7);
            answer["response"]["code"].clone()
        };
        for call in &calls {
            assert_ne!(code(call).await, "home_locked", "{call}");
        }
        crate::HomeKeyVault::lock(home.path());
        for call in &calls {
            assert_eq!(code(call).await, "home_locked", "{call}");
        }
    }

    /// The lock closes Home first and then ends the agents. A plan that is under
    /// way in between asks no model and writes nothing.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[tokio::test]
    async fn a_plan_sends_nothing_more_once_home_is_locked() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        crate::HomeKeyVault::unlock_for_test(home.path()).unwrap();
        let (owner, agent) = ("person:owner", "agent:locked");
        let ctx = plan_wait_bridge(home.path(), agent, "capsule:locked", "session:locked");
        let step =
            serde_json::json!({"scheme": "availability", "operation": "status", "request": {}});
        let sends = async |plan: &str| {
            retain_agent_plan_dispatch_authority(plan, owner, &ctx, &step).unwrap();
            let dir = home.path();
            let sent = super::dispatch_agent_plan_step(
                plan,
                owner,
                agent,
                "capsule:locked",
                "session:locked",
                dir,
                &step,
            );
            sent.await["code"].clone()
        };
        assert_ne!(sends("plan:open").await, "home_locked");
        crate::HomeKeyVault::lock(home.path());
        assert_eq!(sends("plan:locked").await, "home_locked");
    }

    /// A plan waits for its decision longer than the call that handed it in, and
    /// can be handed in after Home let go of all others. Home ends all the same.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_plan_that_waits_does_not_keep_the_providers() {
        let home = tempfile::tempdir().unwrap();
        let (plan, owner, agent) = ("plan:waits", "person:owner", "agent:waits");
        let ctx = plan_wait_bridge(home.path(), agent, "capsule:waits", "session:waits");
        let step =
            serde_json::json!({"scheme": "availability", "operation": "status", "request": {}});
        retain_agent_plan_dispatch_authority(plan, owner, &ctx, &step).unwrap();
        let kept = Arc::downgrade(&ctx.provider_registry);
        drop(ctx);
        assert_eq!(kept.strong_count(), 0);
        assert!(super::agent_plan_authority_is_held(plan));
        let answer = super::dispatch_agent_plan_step(
            plan,
            owner,
            agent,
            "capsule:waits",
            "session:waits",
            home.path(),
            &step,
        )
        .await;
        assert_eq!(answer["code"], "admission_missing", "{answer}");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn bus_timeout_cancels_a_parked_plan_and_releases_its_permit() {
        let home = tempfile::tempdir().unwrap();
        let owner = "person:owner";
        let requester = "agent:requester";
        let ctx = plan_wait_bridge(home.path(), requester, "capsule:agent", "session:agent");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let created = crate::api::gateway::submit_pending_agent_plan(
            home.path(), owner, requester, &ctx.capsule_id, &ctx.session_id,
            &serde_json::json!({"steps": [{"scheme": "availability", "operation": "status", "request": {}}]}), now,
        ).unwrap();
        let request_id = created["request_id"].as_str().unwrap();
        retain_agent_plan_dispatch_authority(request_id, owner, &ctx, &created["request"]).unwrap();
        crate::api::gateway::seams::set_plan_park_ms(home.path(), 10_000);
        let sentinel = hold_plan_wait_for_test(home.path()).unwrap();
        let home_key = crate::auth_state_files::home_key(home.path());
        let mut call = Box::pin(super::park_for_agent_plan_result(
            &ctx,
            home.path(),
            request_id,
            owner,
            requester,
        ));
        // The Bus time starts when the call is parked. It has 500 looks for
        // that, a millisecond apart. A machine that stands still takes one.
        let parked = async {
            for _ in 0..500 {
                if plan_park_waiting_homes()
                    .lock()
                    .unwrap()
                    .contains_key(&home_key)
                {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            false
        };
        let parked = tokio::select! {
            biased;
            _ = &mut call => panic!("the call ended before it was parked"),
            parked = parked => parked,
        };
        assert!(parked, "the call was not parked");
        assert!(
            plan_waits_block_another_start(home.path()),
            "the call held its permit while parked"
        );
        let result = tokio::time::timeout(Duration::from_secs(1), call).await;
        assert!(
            result.is_err(),
            "the Bus timeout fires before the park limit"
        );
        assert!(
            !plan_waits_block_another_start(home.path()),
            "cancelled wait releases its permit"
        );
        assert!(!plan_park_waiting_homes()
            .lock()
            .unwrap()
            .contains_key(&home_key));
        drop(sentinel);
        forget_one_agent_plan_authority(request_id);
    }

    pub(super) fn bridge_context() -> BridgeContext {
        let audit_log = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let store = Arc::new(elastos_runtime::capability::CapabilityStore::new());
        let metrics = Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new());
        let capability_manager = Arc::new(elastos_runtime::capability::CapabilityManager::new(
            store,
            audit_log.clone(),
            metrics,
        ));

        BridgeContext {
            provider_registry: Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
            capability_manager,
            pending_store: Arc::new(
                elastos_runtime::capability::pending::PendingRequestStore::new(audit_log),
            ),
            capsule_id: "test-capsule".to_string(),
            session_id: "test-session".to_string(),
            principal_did: None,
            principal_id: None,
            manifest_capabilities: any_action(vec![
                "localhost://Local/SharedByLocalUsersAndBots/Home/*".to_string(),
            ]),
            data_dir: None,
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: None,
            plan_book: None,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_localhost_invoke_waits_out_the_file_check_like_http() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let home = tempfile::tempdir().unwrap();
        crate::local_apps::set_local_apps_refusal(
            home.path(),
            Some(crate::local_apps::LOCAL_APPS_CHECKING.to_string()),
        );
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(crate::local_apps::RefusingLocalhostProvider::new(
                crate::local_apps::LOCAL_APPS_CHECKING.to_string(),
            )),
        )
        .await
        .expect("test provider claim");
        let provider = Arc::new(CapturingProvider::default());
        let mut ctx = bridge_context();
        ctx.provider_registry = registry.clone();
        ctx.data_dir = Some(home.path().to_path_buf());
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        ctx.manifest_capabilities = any_action(vec![uri.to_string()]);
        let token = bridge_token(&ctx, uri, Action::Read);
        let data = home.path().to_path_buf();
        let ready = provider.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            crate::provider_claims::replace_builtin(&registry, "test", ready)
                .await
                .expect("test provider claim");
            crate::local_apps::set_local_apps_refusal(&data, None);
        });
        let read = authorize_and_dispatch_resource_invoke(
            &serde_json::json!({
                "uri": uri,
                "operation": "read",
                "body": {"path": uri},
                "token": token,
            }),
            &ctx,
        )
        .await;
        assert_eq!(read["type"], "resource_result");
        assert_eq!(read["result"]["status"], "ok");
        assert_eq!(provider.requests().await.len(), 1);
        assert!(!read
            .to_string()
            .contains(crate::local_apps::LOCAL_APPS_CHECKING));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_private_file_name_on_inspect_stays_off_the_capsule_and_the_agent() {
        let _guard = crate::local_apps::lock_local_apps_for_test();
        let home = tempfile::tempdir().unwrap();
        let sentence = "Users/secret.bin is not readable. Make it readable, then restart.";
        crate::local_apps::set_local_apps_refusal(home.path(), Some(sentence.to_string()));
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        crate::provider_claims::replace_builtin(
            &registry,
            "test",
            Arc::new(crate::local_apps::RefusingLocalhostProvider::new(
                sentence.to_string(),
            )),
        )
        .await
        .expect("test provider claim");
        let source: Arc<dyn crate::inspect_provider::InspectSource> =
            Arc::new(crate::inspect_provider::RegistryInspectSource::new(
                Arc::downgrade(&registry),
                home.path().to_path_buf(),
            ));
        let inspect: Arc<dyn Provider> =
            Arc::new(crate::inspect_provider::InspectProvider::with_registry(
                source,
                Arc::downgrade(&registry),
            ));
        crate::provider_claims::replace_builtin(&registry, "test", inspect.clone())
            .await
            .expect("test provider claim");
        registry
            .register_sub_provider("inspect", inspect)
            .await
            .unwrap();
        for agent in [false, true] {
            let mut ctx = bridge_context();
            ctx.provider_registry = registry.clone();
            ctx.data_dir = Some(home.path().to_path_buf());
            ctx.model_token_ceiling = agent.then_some(1);
            ctx.manifest_capabilities = any_action(vec![
                "elastos://inspect/capsules".to_string(),
                "localhost://Local/shared.bin".to_string(),
            ]);
            let inspect_token = bridge_token(&ctx, "elastos://inspect/capsules", Action::Read);
            let inspected = authorize_and_dispatch_resource_invoke(
                &serde_json::json!({
                    "uri": "elastos://inspect/capsules",
                    "operation": "capsules",
                    "token": inspect_token,
                }),
                &ctx,
            )
            .await;
            let text = inspected.to_string();
            assert!(text.contains("Local apps are off."), "agent={agent} {text}");
            assert!(!text.contains("secret.bin"), "agent={agent} {text}");
            let read_token = bridge_token(&ctx, "localhost://Local/shared.bin", Action::Read);
            let read = authorize_and_dispatch_resource_invoke(
                &serde_json::json!({
                    "uri": "localhost://Local/shared.bin",
                    "operation": "read",
                    "body": {"path": "localhost://Local/shared.bin"},
                    "token": read_token,
                }),
                &ctx,
            )
            .await;
            let text = read.to_string();
            assert!(text.contains("Local apps are off."), "agent={agent} {text}");
            assert!(!text.contains("secret.bin"), "agent={agent} {text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn manifest_bound_users_self_matches_active_principal_root_only_with_context() {
        let principal_id = "person:local:abc123";
        let temp = stored_human_dir(principal_id);
        let resource = format!(
            "{}/.AppData/LocalHost/Chat/state.json",
            crate::auth::principal_localhost_root(principal_id)
        );
        let bounds = any_action(vec![
            "localhost://Users/self/.AppData/LocalHost/Chat/*".to_string()
        ]);

        assert!(manifest_allows_resource(
            &bounds,
            &resource,
            "read",
            Some(principal_id),
            Some(temp.path())
        ));
        assert!(!manifest_allows_resource(
            &bounds, &resource, "read", None, None
        ));
    }

    /// The listing of a launch's content: a schema name and, for each file
    /// in the order of its path, the path and the size, and nothing else.
    /// It is made once, from the files handed over. Past the cap there is
    /// no launch content at all, and the length is given back.
    #[test]
    fn the_listing_of_a_launchs_content_is_its_files_by_path_and_is_capped() {
        let file = |path: &str, size: usize| (path.to_string(), vec![7u8; size]);
        let files = BTreeMap::from([
            file("images/02.png", 5),
            file("capsule.json", 3),
            file("images/01.png", 0),
        ]);
        let content = LaunchContent::new(files).map_err(|_| ()).unwrap();
        let listing: serde_json::Value = serde_json::from_slice(&content.listing).unwrap();
        assert_eq!(
            listing,
            serde_json::json!({
                "schema": "elastos.launch.content-listing/v1",
                "files": [
                    {"path": "capsule.json", "size": 3},
                    {"path": "images/01.png", "size": 0},
                    {"path": "images/02.png", "size": 5}
                ]
            })
        );
        assert_eq!(content.paths().len(), 3);

        // 256 paths of about a thousand bytes each: over the cap by a little.
        let long = |n: usize| format!("{}/{n:04}", "d".repeat(1_015));
        let many = |count: usize| -> BTreeMap<String, Vec<u8>> {
            (0..count).map(|n| (long(n), Vec::new())).collect()
        };
        let over = LaunchContent::new(many(256)).map(|_| ()).unwrap_err();
        assert!(over > LAUNCH_LISTING_MAX_BYTES, "{over}");
        assert!(LaunchContent::new(many(240)).is_ok());
    }

    /// A context for the program of a content launch: its own capsule id,
    /// the asks a photo core would sign, and the launch's content. Each
    /// shares `base`'s capability manager, pending store and audit log.
    fn launched(base: &BridgeContext, capsule: &str, files: &[(&str, &[u8])]) -> BridgeContext {
        let files = files
            .iter()
            .map(|(path, bytes)| (path.to_string(), bytes.to_vec()));
        let mut ctx = base.clone();
        ctx.capsule_id = capsule.to_string();
        ctx.manifest_capabilities = vec![AuthorityBound {
            resource: LAUNCH_CONTENT_PATTERN.to_string(),
            actions: Some(vec![elastos_common::AskAction::Read]),
        }];
        ctx.launch = Some(Arc::new(
            LaunchContent::new(files.collect()).map_err(|_| ()).unwrap(),
        ));
        ctx
    }

    fn launch_request(resource: &str, action: &str) -> String {
        format!(
            r#"{{"id":41,"request":{{"type":"request_capability","resource":"{resource}","action":"{action}"}}}}"#
        )
    }

    fn launch_read(name: &str, token: &str, body: serde_json::Value) -> String {
        let request = serde_json::json!({
            "type": "resource_invoke", "uri": name, "operation": "read", "token": token, "body": body
        });
        serde_json::json!({"id": 42, "request": request}).to_string()
    }

    fn launch_digest(name: &str, token: &str, body: serde_json::Value) -> String {
        let request = serde_json::json!({
            "type": "resource_invoke", "uri": name, "operation": "digest", "token": token, "body": body
        });
        serde_json::json!({"id": 45, "request": request}).to_string()
    }

    /// The `data` a read or a digest answers, or the refusal's code.
    async fn launch_data(
        ctx: &BridgeContext,
        line: &str,
    ) -> std::result::Result<serde_json::Value, String> {
        let answer = handle_request(line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        let response = &answer["response"];
        match response["result"]["status"].as_str() {
            Some("ok") => Ok(response["result"]["data"].clone()),
            _ => Err(response["code"].as_str().unwrap_or("?").to_string()),
        }
    }

    /// This launch's count of content files it has hashed.
    fn hashes(ctx: &BridgeContext) -> usize {
        ctx.launch
            .as_ref()
            .unwrap()
            .hashes
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The token of a granted request, or the refusal's code.
    async fn launch_grant(
        ctx: &BridgeContext,
        resource: &str,
        action: &str,
    ) -> std::result::Result<String, String> {
        let answer = handle_request(&launch_request(resource, action), &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        match answer["response"]["type"].as_str() {
            Some("capability_token") => {
                Ok(answer["response"]["token"].as_str().unwrap().to_string())
            }
            _ => Err(answer["response"]["code"]
                .as_str()
                .unwrap_or("?")
                .to_string()),
        }
    }

    /// A running paid app's calls, over the tables its launch left. `flip`
    /// takes the item away from the person.
    #[cfg(unix)]
    pub(crate) async fn check_paid_proof(
        tables: crate::runtime::BridgeTables,
        dir: &Path,
        id: &str,
        person: &str,
        flip: impl std::future::Future<Output = ()>,
    ) {
        use elastos_common::{access_proof::verify, AccessProof, AccessProofChallenge};
        const URI: &str = "localhost://launch/access-proof";
        let mut ctx = bridge_context();
        ctx.capsule_id = id.into();
        ctx.session_id = id.into();
        ctx.principal_id = Some(person.into());
        ctx.manifest_capabilities = any_action(vec![URI.into()]);
        ctx.stop = tables.stop;
        let child = tempfile::tempdir().unwrap();
        let child_did = elastos_identity::load_or_create_did(child.path())
            .unwrap()
            .1;
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(dir);
        ctx.data_dir = Some(child.path().into());
        async fn ask(
            ctx: &BridgeContext,
            nonce: Vec<u8>,
        ) -> std::result::Result<serde_json::Value, String> {
            // What the app says about itself is ignored.
            let line = serde_json::json!({"id":1,"request":{
                "type":"access_proof","nonce":nonce,
                "session":"other","item_id":"8","holder_did":"other"
            }});
            let answer = handle_request(&line.to_string(), &Some(ctx.clone()))
                .await
                .unwrap();
            match answer["response"]["type"].as_str() {
                Some("ok") => Ok(answer["response"]["data"].clone()),
                _ => Err(answer["response"]["code"].as_str().unwrap().to_string()),
            }
        }
        assert_eq!(ask(&ctx, vec![7; 16]).await.unwrap_err(), "not_found");
        ctx.launch = tables.launch;

        // The reserved names give nothing, even to the paid app itself.
        assert_eq!(
            launch_grant(&ctx, URI, "read").await.unwrap_err(),
            "not_found"
        );
        for tail in ["", "ACCESS-PROOF", "access-proof", "../x", "/access-proof"] {
            let uri = format!("localhost://launch/{tail}");
            let line = launch_read(&uri, "any-token", serde_json::json!({}));
            assert_eq!(
                launch_data(&ctx, &line).await.unwrap_err(),
                "invalid_resource_invoke"
            );
        }
        for bad in [vec![], vec![1; 15], vec![1; 65], vec![0; 16]] {
            assert_eq!(ask(&ctx, bad).await.unwrap_err(), "invalid");
        }
        let signer = elastos_identity::load_existing_did(dir).unwrap().1;
        assert_ne!(child_did, signer);
        for size in [16, 64] {
            let nonce = vec![7; size];
            let data = ask(&ctx, nonce.clone()).await.unwrap();
            let proof: AccessProof = serde_json::from_value(data["proof"].clone()).unwrap();
            let signature: Vec<u8> = serde_json::from_value(data["signature"].clone()).unwrap();
            assert_eq!(proof.block, 91);
            assert_eq!(data["checked_at"].as_u64().unwrap() + 60, proof.expires_at);
            let challenge = AccessProofChallenge {
                trusted_signer_dids: &[&signer],
                expected_item_id: &format!("base-mainnet:0x{}:7", "ab".repeat(20)),
                expected_holder_did: ctx.launch.as_ref().unwrap().holder().unwrap(),
                expected_session: id,
                expected_nonce: &nonce,
                now_unix_secs: UNIX_EPOCH.elapsed().unwrap().as_secs(),
            };
            verify(&proof, &signature, &challenge).unwrap();
        }
        {
            let missing = dir.join("missing Home");
            let _missing = crate::api::gateway::set_test_home_launch_auth_data_dir(&missing);
            // Without its folder nobody can tell that this Home is open.
            assert_eq!(ask(&ctx, vec![7; 16]).await.unwrap_err(), "home_locked");
            assert!(!missing.exists());
            std::fs::create_dir(&missing).unwrap();
            assert_eq!(
                ask(&ctx, vec![7; 16]).await.unwrap_err(),
                "access_unavailable"
            );
        }
        flip.await;
        assert_eq!(ask(&ctx, vec![7; 16]).await.unwrap_err(), "access_denied");
        ctx.session_id = "another".into();
        assert_eq!(ask(&ctx, vec![7; 16]).await.unwrap_err(), "not_found");
    }

    #[test]
    fn launch_service_names_are_reserved_by_authority() {
        for uri in [
            "localhost://launch/*",
            "localhost://launch",
            "localhost://LaUnCh?item",
            "localhost://LAUNCH#proof",
            "localhost://./launch/../proof",
            "localhost:///LAUNCH/access-proof",
            "elastos://launch/content/*",
        ] {
            assert!(is_launch_resource(uri), "{uri}");
        }
        for uri in [
            "localhost://launches",
            "localhost://launchProof",
            "localhost://Users/self/launch",
            "localhost://[::1]/launch",
            "localhost://Local/Home: notes 🏠",
            "localhost://object/sha256:abc",
            "localhost://wallet?launch",
            "localhost://",
        ] {
            assert!(!is_launch_resource(uri), "{uri}");
        }
    }

    #[tokio::test]
    async fn localhost_launch_names_stay_on_both_bridges() {
        let mut ctx = bridge_context();
        for name in [
            "localhost://launch/*",
            "localhost://launch",
            "localhost://launch/",
            "localhost://LAUNCH/access-proof",
            "localhost://LaUnCh/*",
            "localhost://launch?item=7",
            "localhost://launch#proof",
            "localhost://launch/ACCESS-PROOF",
            "localhost://launch/Access-Proof",
            "localhost://launch/accessProof",
            "localhost://launch/access-proofs",
            "localhost://launch/access-proof?",
            "localhost://launch/access-proof#",
            "localhost://launch/[::1]",
            "localhost://launch/./access-proof",
            "localhost://launch/../access-proof",
            "localhost://launch//access-proof",
        ] {
            let name = name.to_string();
            ctx.manifest_capabilities = any_action(vec![name.clone()]);
            let line = launch_request(&name, "read");
            let local = tokio::time::timeout(
                Duration::from_secs(1),
                handle_request(&line, &Some(ctx.clone())),
            )
            .await
            .expect("launch names cannot wait for shell approval")
            .unwrap();
            let remote = handle_remote_request(
                &line,
                "http://127.0.0.1:9",
                "token",
                "app",
                &ctx.manifest_capabilities,
                None,
            )
            .await
            .unwrap();
            for answer in [local, remote] {
                assert_eq!(answer["response"]["code"], "not_found", "{name}: {answer}");
                assert_eq!(answer["response"]["message"], NO_LAUNCH);
            }
        }
        assert!(ctx.pending_store.list_pending().await.is_empty());
    }

    /// The bytes a read returns, or the refusal's code.
    async fn launch_bytes(ctx: &BridgeContext, line: &str) -> std::result::Result<Vec<u8>, String> {
        let answer = handle_request(line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        let response = &answer["response"];
        match response["result"]["status"].as_str() {
            Some("ok") => {
                let data = &response["result"]["data"];
                let bytes: Vec<u8> = serde_json::from_value(data["content"].clone()).unwrap();
                assert_eq!(data["size"], bytes.len());
                Ok(bytes)
            }
            _ => Err(response["code"].as_str().unwrap_or("?").to_string()),
        }
    }

    /// The bridge answers every launch name itself. Two programs of two
    /// content launches are alive at once: each asks for the launch name and
    /// is granted it at once, with nothing put to the shell, and each reads
    /// its own content under the same names, never the other's; a token is
    /// its holder's alone. The bare name is the listing; a name under it is
    /// that file, by its exact path, in the window asked for. A path with
    /// `..`, a path the content does not hold, another launch name, a write,
    /// and any other action are refused, and nothing is read for them. When
    /// the launch is over the same token opens nothing.
    #[tokio::test]
    async fn the_bridge_answers_a_launch_name_itself_for_the_caller_it_binds() {
        let base = bridge_context();
        let one = launched(
            &base,
            "core-one",
            &[
                ("capsule.json", b"{}"),
                ("images/01.png", b"first set"),
                ("images/02.png", b"0123456789"),
            ],
        );
        let two = launched(&base, "core-two", &[("images/01.png", b"second set")]);
        let token_one = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let token_two = launch_grant(&two, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        assert!(
            base.pending_store.list_pending().await.is_empty(),
            "nothing was put to the shell"
        );

        let picture = "elastos://launch/content/images/01.png";
        let none = serde_json::json!({});
        let read = |ctx: &BridgeContext, name: &str, token: &str, body: &serde_json::Value| {
            let (ctx, line) = (ctx.clone(), launch_read(name, token, body.clone()));
            async move { launch_bytes(&ctx, &line).await }
        };
        assert_eq!(
            read(&one, picture, &token_one, &none).await.unwrap(),
            b"first set"
        );
        assert_eq!(
            read(&two, picture, &token_two, &none).await.unwrap(),
            b"second set"
        );
        // A token is its holder's: the other program's token is no use here.
        assert_eq!(
            read(&two, picture, &token_one, &none).await.unwrap_err(),
            "capability_denied"
        );
        assert_eq!(
            read(&one, picture, "", &none).await.unwrap_err(),
            "missing_token"
        );

        // The bare name is the listing, and only this caller's.
        let listing = read(&one, LAUNCH_CONTENT, &token_one, &none).await.unwrap();
        let listing: serde_json::Value = serde_json::from_slice(&listing).unwrap();
        let paths: Vec<&str> = listing["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["capsule.json", "images/01.png", "images/02.png"]);
        assert_eq!(listing["files"][2]["size"], 10);

        // A window, as a storage read has.
        let window = serde_json::json!({"offset": 2, "length": 3});
        let second = "elastos://launch/content/images/02.png";
        assert_eq!(
            read(&one, second, &token_one, &window).await.unwrap(),
            b"234"
        );

        // Not a file of this content: the other content's file names mean
        // nothing here, and neither does a path from outside.
        for missing in [
            "elastos://launch/content/images/03.png",
            "elastos://launch/content/images",
            "elastos://launch/content//etc/passwd",
            "elastos://launch/content/Images/01.png",
        ] {
            let refused = read(&one, missing, &token_one, &none).await.unwrap_err();
            assert_eq!(refused, "not_found", "{missing}");
        }
        // A path with `..` does not pass the ceiling at all.
        let climbing = "elastos://launch/content/images/../capsule.json";
        let refused = read(&one, climbing, &token_one, &none).await.unwrap_err();
        assert_eq!(refused, "manifest_capability_denied");
        // No other text is a launch name, and the content is read only.
        let refused = read(&one, "elastos://launch/store", &token_one, &none)
            .await
            .unwrap_err();
        assert_eq!(refused, "invalid_resource_invoke");
        let write = serde_json::json!({
            "id": 43,
            "request": {"type": "resource_invoke", "uri": picture, "operation": "write",
                        "token": token_one, "body": {"content": "x"}}
        });
        let refused = launch_bytes(&one, &write.to_string()).await.unwrap_err();
        assert_eq!(refused, "invalid_resource_invoke");

        // A request for any other action, or any other launch name, is
        // refused at once too: by the ceiling when the manifest does not ask
        // for it, and with `not_found` when it does.
        assert_eq!(
            launch_grant(&one, LAUNCH_CONTENT_PATTERN, "write")
                .await
                .unwrap_err(),
            "manifest_capability_denied"
        );
        let mut wide = one.clone();
        wide.manifest_capabilities = any_action(vec!["elastos://launch/*".to_string()]);
        for (resource, action) in [
            (LAUNCH_CONTENT_PATTERN, "write"),
            ("elastos://launch/output/playlist.json", "write"),
            ("elastos://launch/content/images/01.png", "read"),
            ("elastos://launch/*", "read"),
        ] {
            let refused = launch_grant(&wide, resource, action).await.unwrap_err();
            assert_eq!(refused, "not_found", "{action} {resource}");
        }
        assert!(
            base.pending_store.list_pending().await.is_empty(),
            "still nothing for the shell"
        );

        // The launch is over: the entry is gone, and the token it left opens
        // nothing.
        let mut over = one.clone();
        over.launch = None;
        assert_eq!(
            read(&over, picture, &token_one, &none).await.unwrap_err(),
            "not_found"
        );
        assert_eq!(
            read(&over, LAUNCH_CONTENT, &token_one, &none)
                .await
                .unwrap_err(),
            "not_found"
        );
    }

    /// A digest of a launch's content file is the sha256 of that whole file's
    /// bytes, the path asked for, the file's size and the algorithm it was made
    /// with: the known vector for `abc`, and nothing else in the answer.
    #[tokio::test]
    async fn a_digest_of_a_launch_file_is_the_sha256_of_its_whole_bytes() {
        let base = bridge_context();
        let one = launched(
            &base,
            "core-one",
            &[("notes/abc.txt", b"abc"), ("images/01.png", b"first set")],
        );
        let token = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let name = "elastos://launch/content/notes/abc.txt";
        assert_eq!(
            launch_data(&one, &launch_digest(name, &token, serde_json::json!({})))
                .await
                .unwrap(),
            serde_json::json!({
                "path": name,
                "size": 3,
                "algorithm": "sha256",
                "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            })
        );
    }

    /// A digest is of the whole file, so `offset` and `length` in the request
    /// change nothing: the answer that carries them is the answer that does not.
    #[tokio::test]
    async fn a_digest_answers_the_whole_file_whatever_window_the_request_carries() {
        let base = bridge_context();
        let one = launched(&base, "core-one", &[("notes/abc.txt", b"abc")]);
        let token = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let name = "elastos://launch/content/notes/abc.txt";
        let whole = launch_data(&one, &launch_digest(name, &token, serde_json::json!({})))
            .await
            .unwrap();
        let windowed = launch_data(
            &one,
            &launch_digest(name, &token, serde_json::json!({"offset": 1, "length": 2})),
        )
        .await
        .unwrap();
        assert_eq!(windowed, whole);
        assert_eq!(
            windowed["sha256"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(windowed["size"], 3);
    }

    /// Where the name is no file of the content, a digest is `not_found`: an
    /// unknown name, or a launch that is over. The bare content name is the
    /// listing: `launch_resource` refuses its digest before the branch, and the
    /// branch refuses it as `not_found` too.
    #[tokio::test]
    async fn a_digest_answers_not_found_for_a_name_that_is_no_content_file() {
        let base = bridge_context();
        let one = launched(&base, "core-one", &[("notes/abc.txt", b"abc")]);
        let token = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let none = serde_json::json!({});
        for missing in [
            "elastos://launch/content/notes/def.txt",
            "elastos://launch/content/notes",
            "elastos://launch/content/Notes/abc.txt",
        ] {
            assert_eq!(
                launch_data(&one, &launch_digest(missing, &token, none.clone()))
                    .await
                    .unwrap_err(),
                "not_found",
                "{missing}"
            );
        }
        assert_eq!(
            launch_data(&one, &launch_digest(LAUNCH_CONTENT, &token, none.clone()))
                .await
                .unwrap_err(),
            "invalid_resource_invoke"
        );
        let branch = launch_response(
            one.launch.as_deref(),
            "digest",
            &serde_json::json!({"path": LAUNCH_CONTENT}),
        );
        assert_eq!(branch["code"], "not_found", "{branch}");
        let mut over = one.clone();
        over.launch = None;
        assert_eq!(
            launch_data(
                &over,
                &launch_digest(
                    "elastos://launch/content/notes/abc.txt",
                    &token,
                    none.clone()
                )
            )
            .await
            .unwrap_err(),
            "not_found"
        );
    }

    /// A digest never answers a name of the launch's output. The caller holds
    /// read on the output pattern, and the output name holds the same three
    /// bytes as a content file, so the refusal is the digest's own:
    /// `launch_resource` refuses the operation on an output name, and the
    /// branch refuses it as `not_found` when it is asked directly.
    #[tokio::test]
    async fn a_digest_never_answers_a_launch_output_name() {
        use elastos_common::AskAction::{Read, Write};
        let base = bridge_context();
        let mut one = launched(&base, "core-one", &[("notes/abc.txt", b"abc")]);
        one.manifest_capabilities = vec![
            AuthorityBound {
                resource: LAUNCH_CONTENT_PATTERN.to_string(),
                actions: Some(vec![Read]),
            },
            AuthorityBound {
                resource: LAUNCH_OUTPUT_PATTERN.to_string(),
                actions: Some(vec![Read, Write]),
            },
        ];
        let write = launch_grant(&one, LAUNCH_OUTPUT_PATTERN, "write")
            .await
            .unwrap();
        let read = launch_grant(&one, LAUNCH_OUTPUT_PATTERN, "read")
            .await
            .unwrap();
        let playlist = "elastos://launch/output/playlist.json";
        assert_eq!(
            launch_write(&one, playlist, &write, b"abc".to_vec()).await,
            Ok(3)
        );
        assert_eq!(
            launch_bytes(&one, &launch_read(playlist, &read, serde_json::json!({})))
                .await
                .unwrap(),
            b"abc"
        );
        assert_eq!(
            launch_data(&one, &launch_digest(playlist, &read, serde_json::json!({})))
                .await
                .unwrap_err(),
            "invalid_resource_invoke"
        );
        assert_eq!(hashes(&one), 0);
        let branch = launch_response(
            one.launch.as_deref(),
            "digest",
            &serde_json::json!({"path": playlist}),
        );
        assert_eq!(branch["code"], "not_found", "{branch}");
        assert_eq!(hashes(&one), 0);
    }

    /// A digest is judged by the read action on the content's names, exactly as
    /// a read is: a token for another name opens neither, and a write-only token
    /// opens neither.
    #[tokio::test]
    async fn a_digest_is_judged_by_the_read_action_exactly_as_a_read_is() {
        let base = bridge_context();
        let one = launched(
            &base,
            "core-one",
            &[("notes/abc.txt", b"abc"), ("images/01.png", b"first set")],
        );
        let none = serde_json::json!({});
        let abc = "elastos://launch/content/notes/abc.txt";
        let picture = "elastos://launch/content/images/01.png";
        let read_abc = bridge_token(&one, abc, Action::Read);
        assert!(
            launch_data(&one, &launch_digest(abc, &read_abc, none.clone()))
                .await
                .is_ok()
        );
        assert_eq!(
            launch_data(&one, &launch_digest(picture, &read_abc, none.clone()))
                .await
                .unwrap_err(),
            "capability_denied"
        );
        assert_eq!(
            launch_bytes(&one, &launch_read(picture, &read_abc, none.clone()))
                .await
                .unwrap_err(),
            "capability_denied"
        );
        let write_content = bridge_token(&one, LAUNCH_CONTENT_PATTERN, Action::Write);
        assert_eq!(
            launch_data(&one, &launch_digest(abc, &write_content, none.clone()))
                .await
                .unwrap_err(),
            "capability_denied"
        );
        assert_eq!(
            launch_bytes(&one, &launch_read(abc, &write_content, none.clone()))
                .await
                .unwrap_err(),
            "capability_denied"
        );
    }

    /// One launch hashes each content file at most once: two digests of one file
    /// compute one hash, and a second file is a second hash.
    #[tokio::test]
    async fn a_launch_hashes_each_content_file_once() {
        let base = bridge_context();
        let one = launched(
            &base,
            "core-one",
            &[("notes/abc.txt", b"abc"), ("images/01.png", b"first set")],
        );
        let token = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let none = serde_json::json!({});
        let abc = "elastos://launch/content/notes/abc.txt";
        let picture = "elastos://launch/content/images/01.png";
        assert_eq!(hashes(&one), 0);
        let first = launch_data(&one, &launch_digest(abc, &token, none.clone()))
            .await
            .unwrap();
        assert_eq!(hashes(&one), 1);
        let again = launch_data(&one, &launch_digest(abc, &token, none.clone()))
            .await
            .unwrap();
        assert_eq!(again, first);
        assert_eq!(hashes(&one), 1);
        launch_data(&one, &launch_digest(picture, &token, none.clone()))
            .await
            .unwrap();
        assert_eq!(hashes(&one), 2);
        launch_data(&one, &launch_digest(picture, &token, none.clone()))
            .await
            .unwrap();
        assert_eq!(hashes(&one), 2);
    }

    /// The listing and a read answer exactly as they did before the digest: the
    /// listing is its own text, and a read is its bytes and its size.
    #[tokio::test]
    async fn the_listing_and_a_read_answer_as_they_did_before_the_digest() {
        let base = bridge_context();
        let one = launched(
            &base,
            "core-one",
            &[("notes/abc.txt", b"abc"), ("capsule.json", b"{}")],
        );
        let token = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let listing = launch_bytes(
            &one,
            &launch_read(LAUNCH_CONTENT, &token, serde_json::json!({})),
        )
        .await
        .unwrap();
        assert_eq!(
            String::from_utf8(listing).unwrap(),
            r#"{"files":[{"path":"capsule.json","size":2},{"path":"notes/abc.txt","size":3}],"schema":"elastos.launch.content-listing/v1"}"#
        );
        assert_eq!(
            launch_data(
                &one,
                &launch_read(
                    "elastos://launch/content/notes/abc.txt",
                    &token,
                    serde_json::json!({})
                )
            )
            .await
            .unwrap()
            .to_string(),
            r#"{"content":[97,98,99],"size":3}"#
        );
    }

    /// Where no content launch binds the name, the answer comes at once and
    /// is `not_found`: that one code is how a program learns it was not
    /// launched with content. Nothing is put to the shell. A program whose
    /// manifest asks for other names but not this one is refused before
    /// that, by its own ceiling, by name: under content too, so such a
    /// program starts and cannot read. (A program that asks for nothing at
    /// all never gets this far: a start by CID loads it sealed, and its call
    /// is refused before any bridge sees it.)
    #[tokio::test]
    async fn a_launch_name_without_a_launch_is_not_found_at_once() {
        let base = bridge_context();
        let mut asking = launched(&base, "from-a-folder", &[]);
        asking.launch = None;
        let started = std::time::Instant::now();
        let refused = launch_grant(&asking, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap_err();
        assert_eq!(refused, "not_found");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "at once"
        );
        assert!(
            base.pending_store.list_pending().await.is_empty(),
            "nothing was put to the shell"
        );

        let mut not_asking = launched(&base, "under-content", &[("images/01.png", b"x")]);
        not_asking.manifest_capabilities = any_action(vec!["elastos://did/*".to_string()]);
        let answer = handle_request(
            &launch_request(LAUNCH_CONTENT_PATTERN, "read"),
            &Some(not_asking.clone()),
        )
        .await
        .expect("the bridge answers");
        assert_eq!(answer["response"]["code"], "manifest_capability_denied");
        assert_eq!(
            answer["response"]["message"],
            "capsule manifest does not declare authority for localhost://launch/content/*"
        );
        let line = launch_read(LAUNCH_CONTENT, "", serde_json::json!({}));
        assert_eq!(
            launch_bytes(&not_asking, &line).await.unwrap_err(),
            "manifest_capability_denied"
        );
    }

    /// Home's own Wallet is not asked about, and nobody else gets a person's
    /// wallet, whatever their manifest covers. No request reaches a person.
    #[tokio::test]
    async fn only_homes_wallet_shows_the_wallet_and_nobody_is_asked() {
        let service = "elastos://home/wallet";
        let mut wallet = bridge_context();
        wallet.manifest_capabilities = vec![AuthorityBound {
            resource: service.to_string(),
            actions: Some(vec![elastos_common::AskAction::Read]),
        }];
        // An app of the same name that somebody published is not Home's Wallet.
        let published = launch_grant(&wallet, service, "read").await;
        assert_eq!(published.unwrap_err(), "denied");
        wallet.stop = Some(Arc::new(ActivationStopFlag {
            release_app: Some("wallet".into()),
            ..Default::default()
        }));
        assert!(launch_grant(&wallet, service, "read").await.is_ok());
        let beyond = launch_grant(&wallet, service, "write").await;
        assert_eq!(beyond.unwrap_err(), "manifest_capability_denied");
        for covers in ["elastos://home/*", "elastos://*"] {
            let mut other = wallet.clone();
            other.manifest_capabilities = any_action(vec![covers.to_string()]);
            let refused = launch_grant(&other, service, "read").await.unwrap_err();
            let codes = ["denied", "manifest_capability_denied"];
            assert!(codes.contains(&refused.as_str()), "{covers}: {refused}");
        }
        assert!(wallet.pending_store.list_pending().await.is_empty());
    }

    /// A capsule attached to a running Runtime is never the program of a
    /// content launch. The attached bridge refuses a launch name at once,
    /// request and read alike, and sends nothing on: the address it is given
    /// here has nothing behind it, and no answer speaks of a failed send.
    #[tokio::test]
    async fn the_attached_bridge_refuses_a_launch_name_and_sends_nothing() {
        let asks = vec![AuthorityBound {
            resource: LAUNCH_CONTENT_PATTERN.to_string(),
            actions: Some(vec![elastos_common::AskAction::Read]),
        }];
        let lines = [
            launch_request(LAUNCH_CONTENT_PATTERN, "read"),
            launch_request("elastos://launch/output/playlist.json", "write"),
            launch_request("localhost://launch/access-proof", "read"),
            launch_read(
                "elastos://launch/content/images/01.png",
                "any-token",
                serde_json::json!({}),
            ),
            launch_read(LAUNCH_CONTENT, "any-token", serde_json::json!({})),
        ];
        for line in lines {
            let answer = handle_remote_request(
                &line,
                "http://127.0.0.1:9",
                "client-token",
                "attached-capsule",
                &any_action(vec!["elastos://launch/*".to_string()]),
                None,
            )
            .await
            .expect("the bridge answers");
            assert_eq!(answer["response"]["code"], "not_found", "{line}: {answer}");
            assert_eq!(answer["response"]["message"], NO_LAUNCH, "{line}");
        }
        // The same, under the asks a photo core signs: the read of a file is
        // inside them and is refused by the launch rule, not by the ceiling.
        let line = launch_read(
            "elastos://launch/content/images/01.png",
            "any-token",
            serde_json::json!({}),
        );
        let answer = handle_remote_request(
            &line,
            "http://127.0.0.1:9",
            "client-token",
            "attached-capsule",
            &asks,
            None,
        )
        .await
        .expect("the bridge answers");
        assert_eq!(answer["response"]["code"], "not_found", "{answer}");
    }

    /// Home answers these for one app of its own. A program attached to a
    /// running Runtime is none of them, so nobody is asked: the address it is
    /// given here has nothing behind it.
    #[tokio::test]
    async fn the_attached_bridge_puts_no_question_for_what_only_homes_apps_have() {
        for name in [
            "localhost://system/home",
            "elastos://system/home",
            "localhost://system/*",
            "localhost://services/offers",
            "elastos://services/*",
            "elastos://home/wallet",
            "localhost://people/app/*",
            "localhost://people/*",
            "localhost://chat/app/*",
            "localhost://chat/*",
            "elastos:///./chat/*",
        ] {
            for action in ["read", "write"] {
                let answer = handle_remote_request(
                    &launch_request(name, action),
                    "http://127.0.0.1:9",
                    "client-token",
                    "attached-capsule",
                    &any_action(vec![name.to_string()]),
                    None,
                )
                .await
                .unwrap_or_else(|error| panic!("{action} {name} was sent on: {error}"));
                assert_eq!(answer["response"]["code"], "denied", "{name}: {answer}");
            }
        }
    }

    /// The bytes a write leaves, or the refusal's code.
    async fn launch_write(
        ctx: &BridgeContext,
        name: &str,
        token: &str,
        content: Vec<u8>,
    ) -> std::result::Result<u64, String> {
        let request = serde_json::json!({
            "type": "resource_invoke", "uri": name, "operation": "write", "token": token,
            "body": {"content": content}
        });
        let line = serde_json::json!({"id": 44, "request": request}).to_string();
        let answer = handle_request(&line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        let response = &answer["response"];
        match response["result"]["status"].as_str() {
            Some("ok") => Ok(response["result"]["data"]["size"].as_u64().unwrap()),
            _ => Err(response["code"].as_str().unwrap_or("?").to_string()),
        }
    }

    /// A viewer of games has the game it was opened with and the saved games of
    /// its person, each by its own name, at once and without a question. It has
    /// nothing else that is named after a launch, and no other app has these.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_viewer_of_games_has_its_game_and_its_saved_games() {
        use crate::game_launch::tests::{launch, GAME};
        let dir = tempfile::tempdir().unwrap();
        let base = bridge_context();
        let mut games = launched(&base, "games", &[]);
        let names = [
            LAUNCH_OPENED,
            LAUNCH_SAVED_PATTERN,
            LAUNCH_CONTENT_PATTERN,
            LAUNCH_OUTPUT_PATTERN,
        ];
        games.manifest_capabilities = any_action(names.map(str::to_string).to_vec());
        let mut other = games.clone();
        other.capsule_id = "other".into();
        let bound = LaunchContent::viewer(launch(dir.path(), Some(b"the game")));
        games.launch = Some(Arc::new(bound));

        let game = launch_grant(&games, LAUNCH_OPENED, "read").await.unwrap();
        let part = serde_json::json!({ "offset": 4, "length": 99 });
        let line = launch_read(LAUNCH_OPENED, &game, part);
        let part = launch_data(&games, &line).await.unwrap();
        assert_eq!(part["content"]["b64"], "Z2FtZQ==");
        assert_eq!(part["size"], 4);

        let load = launch_grant(&games, LAUNCH_SAVED_PATTERN, "read")
            .await
            .unwrap();
        let keep = launch_grant(&games, LAUNCH_SAVED_PATTERN, "write")
            .await
            .unwrap();
        let saved = format!("{LAUNCH_SAVED}gba-ucity/{GAME}.sav");
        let ask = |operation: &str, name: &str, token: &str, body: serde_json::Value| {
            let request = serde_json::json!({"type": "resource_invoke", "uri": name,
                "operation": operation, "token": token, "body": body});
            serde_json::json!({"id": 46, "request": request}).to_string()
        };
        let save = serde_json::json!({ "content": "b25l", "revision": null });
        let told = launch_data(&games, &ask("keep", &saved, &keep, save.clone())).await;
        let revision = told.unwrap()["revision"].clone();
        let there = ask("load", &saved, &load, serde_json::json!({}));
        let there = launch_data(&games, &there).await.unwrap();
        assert_eq!(
            there,
            serde_json::json!({ "content": "b25l", "revision": revision })
        );

        // A right to read keeps nothing, and one of these is no right to another.
        for line in [
            ask("keep", &saved, &load, save.clone()),
            ask("load", &saved, &game, serde_json::json!({})),
            ask("load", &saved, "", serde_json::json!({})),
            launch_read(
                LAUNCH_OPENED,
                &load,
                serde_json::json!({"offset": 0, "length": 1}),
            ),
        ] {
            assert!(launch_data(&games, &line).await.is_err(), "{line}");
        }
        for (name, action) in [
            (LAUNCH_OPENED, "write"),
            (LAUNCH_CONTENT_PATTERN, "read"),
            (LAUNCH_OUTPUT_PATTERN, "write"),
            ("localhost://launch/*", "read"),
        ] {
            assert!(
                launch_grant(&games, name, action).await.is_err(),
                "{name} {action}"
            );
        }
        // The program of another launch, with the same asks and even the same
        // rights in its hand.
        for (name, action) in [(LAUNCH_OPENED, "read"), (LAUNCH_SAVED_PATTERN, "write")] {
            assert_eq!(
                launch_grant(&other, name, action).await.unwrap_err(),
                "not_found"
            );
        }
        for line in [
            ask("load", &saved, &load, serde_json::json!({})),
            ask("keep", &saved, &keep, save),
            launch_read(
                LAUNCH_OPENED,
                &game,
                serde_json::json!({"offset": 0, "length": 1}),
            ),
        ] {
            assert!(launch_data(&other, &line).await.is_err(), "{line}");
        }
        assert!(
            base.pending_store.list_pending().await.is_empty(),
            "nobody was asked"
        );
    }

    /// The launch's output. The program of a content launch asks for the
    /// output pattern, to write and to read, and is granted it at once, with
    /// nothing put to the shell. It writes a name directly under the output
    /// and reads it back; a second write replaces the first. All of one
    /// launch's output together stays within 64 KiB: a write to the cap is
    /// kept, one past it is refused and changes nothing. A name with a folder
    /// in it, the bare output name, a climbing path and a write to the
    /// content are refused. Another launch's program finds none of it under
    /// the same name, and the token of one is no use to the other. The
    /// content's listing does not show it. When the launch is over, the name
    /// answers `not_found`.
    #[tokio::test]
    async fn the_program_of_a_content_launch_writes_its_launchs_output() {
        use elastos_common::AskAction::{Read, Write};
        let base = bridge_context();
        let asking = |ctx: &mut BridgeContext| {
            ctx.manifest_capabilities = vec![
                AuthorityBound {
                    resource: LAUNCH_CONTENT_PATTERN.to_string(),
                    actions: Some(vec![Read]),
                },
                AuthorityBound {
                    resource: LAUNCH_OUTPUT_PATTERN.to_string(),
                    actions: Some(vec![Read, Write]),
                },
            ];
        };
        let mut one = launched(&base, "core-one", &[("images/01.png", b"first set")]);
        asking(&mut one);
        let mut two = launched(&base, "core-two", &[("images/01.png", b"second set")]);
        asking(&mut two);
        let write = launch_grant(&one, LAUNCH_OUTPUT_PATTERN, "write")
            .await
            .unwrap();
        let read = launch_grant(&one, LAUNCH_OUTPUT_PATTERN, "read")
            .await
            .unwrap();
        assert!(
            base.pending_store.list_pending().await.is_empty(),
            "nothing was put to the shell"
        );

        let playlist = "elastos://launch/output/playlist.json";
        let read_back = |ctx: &BridgeContext, name: &str, token: &str| {
            let (ctx, line) = (ctx.clone(), launch_read(name, token, serde_json::json!({})));
            async move { launch_bytes(&ctx, &line).await }
        };
        assert_eq!(
            launch_write(&one, playlist, &write, b"first".to_vec()).await,
            Ok(5)
        );
        assert_eq!(read_back(&one, playlist, &read).await.unwrap(), b"first");
        assert_eq!(
            launch_write(&one, playlist, &write, b"second".to_vec()).await,
            Ok(6)
        );
        assert_eq!(read_back(&one, playlist, &read).await.unwrap(), b"second");

        // The cap is on all of the output together, names and contents: here
        // `playlist.json` (13 bytes) with 6 bytes, and `other.json` (10).
        let other = "elastos://launch/output/other.json";
        let room = LAUNCH_OUTPUT_MAX_BYTES - (13 + 6) - 10;
        assert_eq!(
            launch_write(&one, other, &write, vec![1; room + 1]).await,
            Err("output_too_large".to_string())
        );
        assert_eq!(
            read_back(&one, other, &read).await.unwrap_err(),
            "not_found"
        );
        assert_eq!(
            launch_write(&one, other, &write, vec![1; room]).await,
            Ok(room as u64)
        );
        assert_eq!(
            launch_write(&one, playlist, &write, b"second!".to_vec()).await,
            Err("output_too_large".to_string())
        );
        assert_eq!(read_back(&one, playlist, &read).await.unwrap(), b"second");
        // A name written again is counted once: at the cap, the same six
        // bytes over the same name are still taken.
        assert_eq!(
            launch_write(&one, playlist, &write, b"third!".to_vec()).await,
            Ok(6)
        );

        // Names count too: at the cap, an empty write under a new name is
        // refused. And at most 16 names, however small.
        let empty = "elastos://launch/output/e";
        assert_eq!(
            launch_write(&one, empty, &write, Vec::new()).await,
            Err("output_too_large".to_string())
        );
        let mut three = launched(&base, "core-three", &[("images/01.png", b"z")]);
        asking(&mut three);
        let three_writes = launch_grant(&three, LAUNCH_OUTPUT_PATTERN, "write")
            .await
            .unwrap();
        for index in 0..LAUNCH_OUTPUT_MAX_NAMES {
            let name = format!("elastos://launch/output/{index:02}");
            assert_eq!(
                launch_write(&three, &name, &three_writes, Vec::new()).await,
                Ok(0),
                "{index}"
            );
        }
        assert_eq!(
            launch_write(
                &three,
                "elastos://launch/output/16",
                &three_writes,
                Vec::new()
            )
            .await,
            Err("output_too_large".to_string())
        );
        assert_eq!(
            launch_write(
                &three,
                "elastos://launch/output/00",
                &three_writes,
                b"x".to_vec()
            )
            .await,
            Ok(1)
        );

        // Names, on a launch of its own so that no cap is near: a folder in
        // the name, and one byte past 128, are refused as names; 128 is taken.
        let mut four = launched(&base, "core-four", &[("images/01.png", b"w")]);
        asking(&mut four);
        let four_writes = launch_grant(&four, LAUNCH_OUTPUT_PATTERN, "write")
            .await
            .unwrap();
        let nested = "elastos://launch/output/lists/playlist.json";
        assert_eq!(
            launch_write(&four, nested, &four_writes, b"x".to_vec()).await,
            Err("invalid_name".to_string())
        );
        let long = |length: usize| format!("{LAUNCH_OUTPUT}{}", "n".repeat(length));
        assert_eq!(
            launch_write(&four, &long(129), &four_writes, b"x".to_vec()).await,
            Err("invalid_name".to_string())
        );
        assert_eq!(
            launch_write(&four, &long(128), &four_writes, b"x".to_vec()).await,
            Ok(1)
        );
        assert_eq!(
            launch_write(&one, "elastos://launch/output/", &write, b"x".to_vec()).await,
            Err("invalid_resource_invoke".to_string())
        );
        let climbing = "elastos://launch/output/../content/images/01.png";
        assert_eq!(
            launch_write(&one, climbing, &write, b"x".to_vec()).await,
            Err("manifest_capability_denied".to_string())
        );
        let picture = "elastos://launch/content/images/01.png";
        assert_eq!(
            launch_write(&one, picture, &write, b"x".to_vec()).await,
            Err("invalid_resource_invoke".to_string())
        );

        // Another launch: none of it, and one's token is no use there.
        let two_reads = launch_grant(&two, LAUNCH_OUTPUT_PATTERN, "read")
            .await
            .unwrap();
        assert_eq!(
            read_back(&two, playlist, &two_reads).await.unwrap_err(),
            "not_found"
        );
        assert_eq!(
            read_back(&two, playlist, &read).await.unwrap_err(),
            "capability_denied"
        );

        // The content's listing is the content's files only.
        let content = launch_grant(&one, LAUNCH_CONTENT_PATTERN, "read")
            .await
            .unwrap();
        let listing = read_back(&one, LAUNCH_CONTENT, &content).await.unwrap();
        let listing: serde_json::Value = serde_json::from_slice(&listing).unwrap();
        assert_eq!(listing["files"].as_array().unwrap().len(), 1);

        // Any other action on the output is not this launch's to grant.
        let mut wide = one.clone();
        wide.manifest_capabilities = any_action(vec!["elastos://launch/*".to_string()]);
        for action in ["execute", "delete", "admin"] {
            let refused = launch_grant(&wide, LAUNCH_OUTPUT_PATTERN, action)
                .await
                .unwrap_err();
            assert_eq!(refused, "not_found", "{action}");
        }

        // The launch is over: the name answers `not_found`.
        let mut over = one.clone();
        over.launch = None;
        assert_eq!(
            read_back(&over, playlist, &read).await.unwrap_err(),
            "not_found"
        );
        assert_eq!(
            launch_write(&over, playlist, &write, b"late".to_vec()).await,
            Err("not_found".to_string())
        );
    }

    /// The attached bridge's refusal of a launch name is audited as its other
    /// refusals are: a "requested" record and a "completed / denied" one,
    /// under one id that the answer carries. A read and a write alike.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_attached_bridge_audits_its_refusal_of_a_launch_name() {
        let temp = tempfile::tempdir().unwrap();
        let lines = [
            remote_invoke_line(51, "read", "elastos://launch/content/images/01.png", "tok"),
            remote_invoke_line(52, "write", "elastos://launch/output/playlist.json", "tok"),
        ];
        for line in lines {
            let before = remote_invoke_audit(temp.path()).len();
            let answer = handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:9",
                "client-token",
                "attached-capsule",
                &any_action(vec!["elastos://launch/*".to_string()]),
                None,
                Some(temp.path()),
            )
            .await
            .expect("the bridge answers");
            assert_eq!(answer["response"]["code"], "not_found", "{answer}");
            let events = remote_invoke_audit(temp.path());
            let new = &events[before..];
            assert_eq!(new.len(), 2, "{new:?}");
            assert_eq!(
                (new[0].0.as_str(), new[0].1.as_str()),
                ("component.invoke.requested", "pending")
            );
            assert_eq!(
                (new[1].0.as_str(), new[1].1.as_str()),
                ("component.invoke.completed", "denied")
            );
            assert_eq!(answer["response"]["audit"], new[1].2.as_str());
        }
        // Before the Runtime's address is looked at: with an address the
        // attached bridge does not take, a launch name is still refused the
        // same way, not failed on the address.
        let line = remote_invoke_line(53, "read", "elastos://launch/content/images/01.png", "tok");
        let answer = handle_remote_request_with_audit_dir(
            &line,
            "https://example.com",
            "client-token",
            "attached-capsule",
            &any_action(vec!["elastos://launch/*".to_string()]),
            None,
            Some(temp.path()),
        )
        .await
        .expect("the bridge answers before it looks at the address");
        assert_eq!(answer["response"]["code"], "not_found", "{answer}");
    }

    /// A manifest's asks are its ceiling. A request passes the ceiling when
    /// one ask covers its resource and lists its action; an ask that covers
    /// the resource without the action does not stop another that has it.
    /// The control is the same resource as a capability, which names no
    /// action: any action passes, as for every manifest without asks, even
    /// a word that is no action (the Runtime refuses that one later).
    #[test]
    fn a_manifest_with_asks_is_held_to_their_resources_and_their_actions() {
        let manifest = |extra: serde_json::Value| -> elastos_common::CapsuleManifest {
            let mut value = serde_json::json!({
                "schema": "elastos.capsule/v1", "name": "asks-bridge", "version": "0.1.0",
                "role": "app", "type": "data", "entrypoint": "index.html"
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let manifest: elastos_common::CapsuleManifest = serde_json::from_value(value).unwrap();
            manifest.validate().unwrap();
            manifest
        };
        let allows = |manifest: &elastos_common::CapsuleManifest, resource: &str, action: &str| {
            manifest_allows_resource(
                &manifest.resource_authority_bounds(),
                resource,
                action,
                None,
                None,
            )
        };
        let words = ["read", "write", "execute", "message", "delete", "admin"];

        let granted = manifest(serde_json::json!({"capabilities": ["elastos://did/*"]}));
        assert_eq!(granted.resource_authority_bounds(), ["elastos://did/*"]);
        for word in words.into_iter().chain(["no-such-action"]) {
            assert!(allows(&granted, "elastos://did/key", word), "{word}");
        }
        assert!(!allows(&granted, "elastos://content/x", "read"));

        let asked = manifest(serde_json::json!({
            "asks": [
                {"resource": "elastos://did/*", "actions": ["read"]},
                {"resource": "elastos://did/key", "actions": ["write", "delete"]}
            ]
        }));
        let bounds = asked.resource_authority_bounds();
        assert_eq!(bounds.len(), 2);
        assert_eq!(bounds[0].resource, "elastos://did/*");
        assert_ne!(bounds[0], "elastos://did/*", "an ask is not a bare pattern");
        // (resource, the words that pass)
        let rows: [(&str, &[&str]); 3] = [
            ("elastos://did/key", &["read", "write", "delete"]),
            ("elastos://did/other", &["read"]),
            ("elastos://content/x", &[]),
        ];
        for (resource, passing) in rows {
            for word in words.into_iter().chain(["no-such-action", "READ"]) {
                assert_eq!(
                    allows(&asked, resource, word),
                    passing.contains(&word),
                    "{word} on {resource}"
                );
            }
        }

        // The empty ceiling: what a capsule without asks has at a start by
        // CID, and what the bridge gives a capsule id it holds no entry for.
        // No word passes, on any resource.
        for (resource, _) in rows {
            for word in words.into_iter().chain(["no-such-action", "READ"]) {
                assert!(
                    !manifest_allows_resource(&[], resource, word, None, None),
                    "{word} on {resource}"
                );
            }
        }
    }

    /// The production text of a source file: comment lines dropped, and
    /// everything from its test module on left out.
    fn production_text(source: &str) -> String {
        let markers = ["\nmod tests {", "\npub(crate) mod tests {"];
        let end = markers
            .iter()
            .filter_map(|marker| source.find(marker))
            .min();
        source[..end.unwrap_or(source.len())]
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Every `.rs` file under `dir` that is not test code by its place.
    fn production_files(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains("tests") || name == "target" {
                continue;
            }
            if path.is_dir() {
                production_files(&path, found);
            } else if name.ends_with(".rs") {
                found.push(path);
            }
        }
    }

    /// Production uses of `needle`, with the type/function DEFINITION and
    /// `impl` lines excluded (a definition is not a construction or a call).
    /// A use counts only where `needle` stands as its own identifier or ends
    /// with punctuation: `principal_str` does not count inside
    /// `into_bridge_principal_string`.
    fn production_uses(text: &str, needle: &str) -> usize {
        uses_outside_definitions(text, needle, false)
    }

    /// Uses of `needle` outside its definition and `impl` lines. A `call`
    /// needle ends in an opening paren, so its first argument may start
    /// immediately after it; only the left identifier boundary is checked
    /// there, and an inline call with an identifier first argument counts.
    fn uses_outside_definitions(text: &str, needle: &str, call: bool) -> usize {
        let fn_definition = format!("fn {needle}");
        text.lines()
            .filter(|line| {
                let trimmed = line.trim_start();
                !(trimmed.starts_with("struct ")
                    || trimmed.starts_with("pub struct ")
                    || trimmed.starts_with("pub(crate) struct ")
                    || trimmed.starts_with("pub(in crate::api) struct ")
                    || trimmed.starts_with("impl ")
                    || line.contains(&fn_definition))
            })
            .map(|line| {
                if !call {
                    return ident_uses(line, needle);
                }
                line.match_indices(needle)
                    .filter(|(start, _)| {
                        let before = line[..*start].chars().next_back();
                        !before.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                    })
                    .count()
            })
            .sum()
    }

    /// Occurrences of `needle` that begin and end on an identifier boundary.
    fn ident_uses(line: &str, needle: &str) -> usize {
        line.match_indices(needle)
            .filter(|(start, _)| {
                let before = line[..*start].chars().next_back();
                let after = line[start + needle.len()..].chars().next();
                !before.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                    && !after.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
            })
            .count()
    }

    /// The walker's tree-wide `(file, count)` list for one production literal.
    fn production_counts(needle: &str) -> Vec<(String, usize)> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        production_files(crates, &mut files);
        let mut found = Vec::new();
        for file in files {
            let text = production_text(&std::fs::read_to_string(&file).unwrap());
            let count = production_uses(&text, needle);
            if count > 0 {
                let name = file
                    .strip_prefix(crates)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((name, count));
            }
        }
        found.sort();
        found
    }

    /// `BridgeContext {` where it builds a value. A return type
    /// (`-> path::BridgeContext {`) is not a construction.
    fn bridge_context_construction_counts() -> Vec<(String, usize)> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        production_files(crates, &mut files);
        let mut found = Vec::new();
        for file in files {
            let text = production_text(&std::fs::read_to_string(&file).unwrap());
            let count = text
                .lines()
                .filter(|line| {
                    let trimmed = line.trim_start();
                    !(trimmed.starts_with("struct ")
                        || trimmed.starts_with("pub struct ")
                        || trimmed.starts_with("pub(crate) struct "))
                })
                .map(|line| {
                    line.match_indices("BridgeContext {")
                        .filter(|(start, _)| {
                            let before = line[..*start].chars().next_back();
                            let ident =
                                before.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_');
                            !ident && !return_type_before(line, *start)
                        })
                        .count()
                })
                .sum();
            if count > 0 {
                let name = file
                    .strip_prefix(crates)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((name, count));
            }
        }
        found.sort();
        found
    }

    /// True when `->` introduces the type that ends at `start`.
    fn return_type_before(line: &str, start: usize) -> bool {
        let before = line[..start].trim_end();
        let before = before
            .trim_end_matches(|ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == ':');
        before.trim_end().ends_with("->")
    }

    /// A `type` alias or a `use ... as` alias of `BridgeContext`, including one
    /// written across more than one line.
    fn bridge_context_alias_lines() -> Vec<String> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        production_files(crates, &mut files);
        let mut found = Vec::new();
        for file in files {
            let text = production_text(&std::fs::read_to_string(&file).unwrap());
            for statement in collapsed_statements(&text) {
                if !bridge_context_alias_line(&statement) {
                    continue;
                }
                let name = file
                    .strip_prefix(crates)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push(format!("{name}: {statement}"));
            }
        }
        found.sort();
        found
    }

    fn collapse_ws(text: &str) -> String {
        let mut out = String::new();
        let mut pending = false;
        for ch in text.chars() {
            if ch.is_whitespace() {
                pending = !out.is_empty();
                continue;
            }
            if pending {
                out.push(' ');
                pending = false;
            }
            out.push(ch);
        }
        out
    }

    /// Statements split on `;` outside strings, character literals, and comments.
    fn collapsed_statements(text: &str) -> Vec<String> {
        let mut statements = Vec::new();
        let mut current = String::new();
        let mut rest = text;
        let push = |current: &mut String, statements: &mut Vec<String>| {
            let collapsed = collapse_ws(current);
            current.clear();
            if !collapsed.is_empty() {
                statements.push(collapsed);
            }
        };
        while let Some(ch) = rest.chars().next() {
            if rest.starts_with("/*") {
                let end = rest.find("*/").map(|at| at + 2).unwrap_or(rest.len());
                rest = &rest[end..];
                current.push(' ');
                continue;
            }
            if rest.starts_with("//") {
                let end = rest.find('\n').unwrap_or(rest.len());
                rest = &rest[end..];
                current.push(' ');
                continue;
            }
            let width = ch.len_utf8();
            if ch == '\'' && !char_literal(rest) {
                current.push(ch);
                rest = &rest[width..];
                continue;
            }
            let raw_at = if rest.starts_with("br") || rest.starts_with("cr") {
                1
            } else if rest.starts_with('r') {
                0
            } else {
                usize::MAX
            };
            if raw_at != usize::MAX {
                if let Some(end) = raw_string_end(rest, raw_at) {
                    current.push(' ');
                    rest = &rest[end..];
                    continue;
                }
            }
            if ch == '"' || ch == '\'' {
                current.push(ch);
                rest = &rest[width..];
                let mut escaped = false;
                while let Some(inner) = rest.chars().next() {
                    let inner_width = inner.len_utf8();
                    current.push(inner);
                    rest = &rest[inner_width..];
                    if escaped {
                        escaped = false;
                        continue;
                    }
                    if inner == '\\' {
                        escaped = true;
                        continue;
                    }
                    if inner == ch {
                        break;
                    }
                }
                continue;
            }
            if ch == ';' {
                push(&mut current, &mut statements);
                rest = &rest[width..];
                continue;
            }
            current.push(ch);
            rest = &rest[width..];
        }
        push(&mut current, &mut statements);
        statements
    }

    /// `'a'` and `'\n'` are character literals. `'static` and `'a` are lifetimes.
    fn char_literal(text: &str) -> bool {
        let mut chars = text.chars();
        if chars.next() != Some('\'') {
            return false;
        }
        match chars.next() {
            Some('\\') => true,
            Some(ch) if ch != '\'' => chars.next() == Some('\''),
            _ => false,
        }
    }

    #[test]
    fn a_generic_alias_is_seen_and_a_raw_string_does_not_hide_one() {
        let text = concat!(
            "type Alias<T> = BridgeContext;\n",
            "type Spaced < T > = path::BridgeContext;\n",
            "type Miss = r#\"type Hidden = BridgeContext;\"#;\n",
            "let raw = r##\"a; type Other = BridgeContext;\"##;\n",
            "let bytes = br#\"type Byte = BridgeContext;\"#;\n",
            "type Also<T> = BridgeContext<T>;\n",
        );
        let found: Vec<_> = collapsed_statements(text)
            .into_iter()
            .filter(|line| bridge_context_alias_line(line))
            .collect();
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().any(|line| line.contains("Alias")));
        assert!(found.iter().any(|line| line.contains("Spaced")));
        assert!(found.iter().any(|line| line.contains("Also")));
        assert!(found.iter().all(|line| !line.contains("Hidden")));
        assert!(found.iter().all(|line| !line.contains("Other")));
        assert!(found.iter().all(|line| !line.contains("Byte")));
    }

    #[test]
    fn a_parenthesised_alias_and_self_inside_the_impl_are_seen() {
        let text = concat!(
            "type Paren = (BridgeContext);\n",
            "type Nested = ((path::BridgeContext));\n",
            "impl BridgeContext { type Same = Self; }\n",
            "impl BridgeContext { type Wrapped = (Self); }\n",
            "impl Other { type Same = Self; }\n",
            "fn f(value: (BridgeContext)) {}\n",
        );
        let found: Vec<_> = collapsed_statements(text)
            .into_iter()
            .filter(|line| bridge_context_alias_line(line))
            .collect();
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.iter().any(|line| line.contains("Paren")));
        assert!(found.iter().any(|line| line.contains("Nested")));
        assert!(found
            .iter()
            .any(|line| line.contains("Same") && line.contains("BridgeContext")));
        assert!(found.iter().any(|line| line.contains("Wrapped")));
        assert!(found.iter().all(|line| !line.contains("Other")));
        assert!(found.iter().all(|line| !line.contains("fn f")));
    }

    #[test]
    fn a_split_bridge_context_alias_is_one_statement() {
        let text = "fn f<'a>(value: &'a BridgeContext) -> &'a BridgeContext { value }\nuse crate::bus::{\n    BridgeContext as Hidden\n};\ntype Alias =\n    BridgeContext;\n";
        let found: Vec<_> = collapsed_statements(text)
            .into_iter()
            .filter(|line| bridge_context_alias_line(line))
            .collect();
        assert_eq!(found.len(), 2, "{found:?}");
    }

    fn bridge_context_alias_line(statement: &str) -> bool {
        let padded = format!(" {statement}");
        if type_alias_of_bridge(&padded) {
            return true;
        }
        use_alias_of_bridge(&padded)
    }

    fn bridge_alias_head(rhs: &str) -> &str {
        let mut rhs = rhs.trim_start();
        while let Some(stripped) = rhs.strip_prefix('(') {
            rhs = stripped.trim_start();
        }
        rhs.split(|ch: char| [';', '{', '<', ' ', ')'].contains(&ch))
            .next()
            .unwrap_or("")
    }

    fn type_alias_of_bridge(padded: &str) -> bool {
        let mut rest = padded;
        while let Some(at) = rest.find(" type ") {
            let after = rest[at + " type ".len()..].trim_start();
            let Some(eq) = after.find('=') else {
                rest = &rest[at + 6..];
                continue;
            };
            let name = after[..eq].trim();
            let name = name.split('<').next().unwrap_or(name).trim();
            let named = !name.is_empty()
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
            let rhs = after[eq + 1..].trim_start();
            let head = bridge_alias_head(rhs);
            let bridge = head == "BridgeContext" || head.ends_with("::BridgeContext");
            let self_bridge = (head == "Self" || head.ends_with("::Self"))
                && padded.contains("impl")
                && padded.contains("BridgeContext");
            if named && (bridge || self_bridge) {
                return true;
            }
            rest = &rest[at + 6..];
        }
        false
    }

    fn use_alias_of_bridge(padded: &str) -> bool {
        let mut rest = padded;
        while let Some(at) = rest.find(" use ") {
            let after = &rest[at + 1..];
            let end = after.find('{').map(|brace| brace + 1).unwrap_or(0);
            let tail = if end == 0 { after } else { &after[end - 1..] };
            if tail.contains("BridgeContext as") {
                return true;
            }
            rest = &rest[at + 5..];
        }
        false
    }

    /// The end (exclusive) of the item a preceding `#[cfg(test)]` applies to.
    /// Scans to the matching block end or to a statement-ending semicolon,
    /// skipping string literals.
    fn cfg_test_item_end(text: &str) -> usize {
        let bytes = text.as_bytes();
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        for (index, byte) in bytes.iter().copied().enumerate() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        if text[index + 1..].trim_start().starts_with(';') {
                            return text[index + 1..].find(';').unwrap() + index + 2;
                        }
                        return index + 1;
                    }
                }
                b';' if depth == 0 => return index + 1,
                _ => {}
            }
        }
        text.len()
    }

    /// The first test-only attribute this counter drops. `#[cfg(test)]` is the
    /// plain mark. A macOS test item uses the compound mark, which does not
    /// contain that text.
    fn next_cfg_test_attr(rest: &str) -> Option<usize> {
        ["#[cfg(test)]", "#[cfg(all(test, target_os = \"macos\"))]"]
            .into_iter()
            .filter_map(|marker| rest.find(marker))
            .min()
    }

    fn cfg_test_attr_end(rest: &str, start: usize) -> usize {
        rest[start..]
            .find(']')
            .map(|at| start + at + 1)
            .unwrap_or(rest.len())
    }

    /// The byte index just past the `}` that closes the block opening at
    /// `open` (`open` indexes the `{`). Line and block comments, string
    /// literals, raw strings, byte/char literals and lifetimes are skipped, so
    /// braces in code text do not move the depth. Checked against a Rust token
    /// stream for every non-test source file in `elastos/crates`.
    fn block_end(text: &str, open: usize) -> usize {
        let bytes = text.as_bytes();
        let mut depth = 0usize;
        let mut index = open;
        while index < bytes.len() {
            match bytes[index] {
                b'/' if bytes.get(index + 1) == Some(&b'/') => {
                    index = text[index..]
                        .find('\n')
                        .map_or(bytes.len(), |at| index + at + 1);
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    index = text[index..]
                        .find("*/")
                        .map_or(bytes.len(), |at| index + at + 2);
                }
                b'"' => index = string_end(text, index),
                b'\'' => index = char_or_lifetime_end(bytes, index),
                b'r' => match raw_string_end(text, index) {
                    Some(end) => index = end,
                    None => index += 1,
                },
                b'b' if matches!(bytes.get(index + 1), Some(b'"') | Some(b'\'')) => {
                    index = if bytes[index + 1] == b'"' {
                        string_end(text, index + 1)
                    } else {
                        char_or_lifetime_end(bytes, index + 1)
                    };
                }
                b'{' => {
                    depth += 1;
                    index += 1;
                }
                b'}' => {
                    depth -= 1;
                    index += 1;
                    if depth == 0 {
                        return index;
                    }
                }
                _ => index += 1,
            }
        }
        bytes.len()
    }

    /// One past the closing quote of the string opening at `open`.
    fn string_end(text: &str, open: usize) -> usize {
        let bytes = text.as_bytes();
        let mut index = open + 1;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' => index += 2,
                b'"' => return index + 1,
                _ => index += 1,
            }
        }
        bytes.len()
    }

    /// One past a char literal opening at `open`, or past the quote of a
    /// lifetime (which does not close).
    fn char_or_lifetime_end(bytes: &[u8], open: usize) -> usize {
        let first = open + 1;
        if bytes.get(first) == Some(&b'\\') {
            let mut index = first + 1;
            while index < bytes.len() && bytes[index] != b'\'' {
                index += 1;
            }
            return (index + 1).min(bytes.len());
        }
        if bytes.get(first + 1) == Some(&b'\'') {
            return first + 2;
        }
        open + 1
    }

    /// One past the closing delimiter of the raw string opening at `open`, if
    /// one opens there (`r"`, `r#"`, `br##"`).
    fn raw_string_end(text: &str, open: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut index = open + 1;
        let mut hashes = 0usize;
        while bytes.get(index) == Some(&b'#') {
            hashes += 1;
            index += 1;
        }
        if bytes.get(index) != Some(&b'"') {
            return None;
        }
        let close = format!("\"{}", "#".repeat(hashes));
        text[index + 1..]
            .find(&close)
            .map(|at| index + 1 + at + close.len())
    }

    /// The byte range of the first `tests` module item in `text`, if any. The
    /// module is dropped with the attribute lines above it, from the `mod`
    /// keyword through its closing brace, so production code written after it
    /// stays in the text and no dangling `#[cfg(test)]` is left to apply to the
    /// next item.
    fn test_module_range(text: &str) -> Option<std::ops::Range<usize>> {
        const MARKERS: [&str; 3] = [
            "\nmod tests {",
            "\npub(crate) mod tests {",
            "\npub mod tests {",
        ];
        let (start, marker) = MARKERS
            .iter()
            .filter_map(|marker| text.find(marker).map(|start| (start, *marker)))
            .min_by_key(|(start, _)| *start)?;
        let mut begin = start;
        while begin > 0 {
            let previous_end = begin - 1;
            let previous_start = text[..previous_end].rfind('\n').map_or(0, |at| at + 1);
            if text[previous_start..previous_end]
                .trim_start()
                .starts_with("#[")
            {
                begin = previous_start;
            } else {
                break;
            }
        }
        let open = start + marker.len() - 1;
        Some(begin..block_end(text, open))
    }

    /// The production text of a source file with each `tests` module dropped by
    /// brace match, then `#[cfg(test)]` items and statement-level
    /// `#[cfg(test)]` lines dropped, then comment lines dropped. A macOS test
    /// item marked `#[cfg(all(test, target_os = "macos"))]` is dropped the same
    /// way. This is stricter than `production_text`, whose first-marker cut
    /// keeps a `#[cfg(test)]` item written before the test module and drops all
    /// production code written after one.
    fn production_text_ignoring_cfg_test(source: &str) -> String {
        let mut kept_source = String::new();
        let mut rest = source;
        while let Some(range) = test_module_range(rest) {
            kept_source.push_str(&rest[..range.start]);
            rest = &rest[range.end..];
        }
        kept_source.push_str(rest);
        let source: &str = &kept_source;
        let mut kept = String::new();
        let mut rest = source;
        while let Some(start) = next_cfg_test_attr(rest) {
            kept.push_str(&rest[..start]);
            let after = &rest[cfg_test_attr_end(rest, start)..];
            let trimmed = after.trim_start();
            let skipped = after.len() - trimmed.len();
            let item_end = cfg_test_item_end(trimmed);
            rest = &after[skipped + item_end..];
        }
        kept.push_str(rest);
        kept.lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The walker's tree-wide `(file, count)` list for one production literal,
    /// with `#[cfg(test)]` items dropped.
    fn production_counts_ignoring_cfg_test(needle: &str) -> Vec<(String, usize)> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        production_files(crates, &mut files);
        let mut found = Vec::new();
        for file in files {
            let text = production_text_ignoring_cfg_test(&std::fs::read_to_string(&file).unwrap());
            let count = uses_outside_definitions(&text, needle, needle.ends_with('('));
            if count > 0 {
                let name = file
                    .strip_prefix(crates)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((name, count));
            }
        }
        found.sort();
        found
    }

    fn expected_counts(pairs: &[(&str, usize)]) -> Vec<(String, usize)> {
        let mut expected: Vec<(String, usize)> = pairs
            .iter()
            .map(|(file, count)| (file.to_string(), *count))
            .collect();
        expected.sort();
        expected
    }

    /// R6-1 row r3: source pins over the production text of `elastos/crates`,
    /// same filters as `every_place_that_fills_a_ceiling_asks_the_one_bounds_function`
    /// (comment lines dropped, test modules left out, paths whose name contains
    /// "tests" skipped). These are REVIEW TRIGGERS, not proofs: a second
    /// production literal or caller turns the walker's list red and forces a
    /// ruling, and the type seal covers code outside the two minting modules.
    ///
    /// What this cannot show: a call split across lines, a construction written
    /// as a struct-update (`..`), and a workspace member outside `elastos/crates`.
    #[test]
    fn r6_typed_principal_pins_hold_tree_wide() {
        // The one production construction of each witness, the struct
        // definition excluded (the definition is not a construction).
        assert_eq!(
            production_counts("VerifiedLaunchGrant {"),
            expected_counts(&[("elastos-server/src/api/gateway_home_token.rs", 1)]),
            "VerifiedLaunchGrant construction literal"
        );
        assert_eq!(
            production_counts("AdmissionContext {"),
            expected_counts(&[("elastos-server/src/agent_admission.rs", 1)]),
            "AdmissionContext construction literal"
        );
        // The production callers of each constructor.
        assert_eq!(
            production_counts("BridgePrincipal::from_grant("),
            expected_counts(&[("elastos-server/src/api/gateway_home_token.rs", 2)]),
            "BridgePrincipal::from_grant callers"
        );
        assert_eq!(
            production_counts("BridgePrincipal::from_admission("),
            expected_counts(&[("elastos-server/src/runtime.rs", 1)]),
            "BridgePrincipal::from_admission callers"
        );
        // Routes read the typed launcher for agent admission and audit, plus
        // `resident_launch`'s audit-owner read. `run_signer` reads it for the
        // agent check and again in `LaunchInput::Selector` to bind delivery
        // to the admitted person for both new and reused residents.
        // `start_resident_by_bundle_observed` and supervisor each read it once.
        // Runtime converts it once, for both launch boundaries, together with
        // the person's or agent's public identity. It asks once more whether
        // the launcher is an agent, which is told its own identity unasked.
        // A viewer is opened for the person of its launch: Runtime reads the id
        // to look up what they opened, and once more to hand it to the viewer.
        assert_eq!(
            production_counts("principal_str"),
            expected_counts(&[
                ("elastos-server/src/api/routes.rs", 3),
                ("elastos-server/src/runtime.rs", 6),
                ("elastos-server/src/supervisor.rs", 1),
            ]),
            "principal_str uses"
        );
        assert_eq!(
            production_counts("into_bridge_principal_string"),
            expected_counts(&[
                ("elastos-server/src/runtime.rs", 1),
                ("elastos-server/src/supervisor.rs", 1),
            ]),
            "into_bridge_principal_string uses"
        );
        // Constructions, not a return type whose brace shares the line.
        // A type alias or a `use ... as` alias of BridgeContext is refused:
        // either one could construct the struct under another name.
        assert!(
            bridge_context_alias_lines().is_empty(),
            "BridgeContext alias: {:?}",
            bridge_context_alias_lines()
        );
        assert_eq!(
            bridge_context_construction_counts(),
            expected_counts(&[
                ("elastos-server/src/runtime.rs", 1),
                ("elastos-server/src/supervisor.rs", 1),
            ]),
            "BridgeContext constructions"
        );
    }

    /// G1-r4 (r4 §3, kept by r6 §0): the production `SupervisorRequest`
    /// variant set and `LaunchCapsule`'s field set are exact literals read
    /// from the shared supervisor protocol's production text, and every production site that
    /// builds a bridge principal or hands one to a bridge is pinned as a
    /// `(file, count)` list with the same walker as the row above. A new
    /// variant, a new field or a new caller turns this row red and forces a
    /// ruling. It is a review trigger, not a proof that a future variant is
    /// safe: the walker cannot see a call split across lines, and it walks
    /// `elastos/crates` only.
    #[test]
    fn r6_g1_supervisor_variants_and_principal_sites_hold_tree_wide() {
        let supervisor = production_text(include_str!("supervisor_protocol.rs"));
        let body = {
            let rest = &supervisor[supervisor.find("pub enum SupervisorRequest {").unwrap()..];
            &rest[..rest.find("\n}\n").expect("the enum closes at column 0")]
        };
        let variants: Vec<&str> = body
            .lines()
            .map(str::trim_start)
            .filter(|line| {
                line.chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase())
            })
            .filter_map(|line| line.split('{').next().map(str::trim))
            .collect();
        assert_eq!(
            variants,
            [
                "EnsureCapsule",
                "LaunchCapsule",
                "StopCapsule",
                "WaitCapsule",
                "CapsuleStatus",
                "DownloadExternal",
                "StartGateway",
            ],
            "SupervisorRequest variant set"
        );
        let launch = {
            let rest = &body[body.find("LaunchCapsule {").unwrap()..];
            &rest[..rest
                .find("\n    },")
                .expect("the variant closes at field indent")]
        };
        let mut fields: Vec<&str> = launch
            .lines()
            .map(str::trim)
            .filter(|line| {
                line.chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_lowercase())
            })
            .filter_map(|line| line.split(':').next())
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "admitted_cid",
                "capsule_args",
                "guest_payload",
                "interactive",
                "name",
                "principal_id"
            ],
            "LaunchCapsule field set"
        );

        // The production sites that build a bridge principal or hand one to a
        // bridge. Staged and explicit development Component CLI starts install
        // their attached hostcall in run_cmd::configure_component_bridge;
        // Runtime holds each admitted manifest ceiling before that call runs.
        // `BridgeContext` and the two constructors are pinned above.
        for (needle, expected) in [
            (
                "set_bridge_principal",
                &[("elastos-server/src/runtime.rs", 1)][..],
            ),
            (
                "set_bridge_hostcall",
                &[
                    ("elastos-server/src/capsule_cmd.rs", 1),
                    ("elastos-server/src/run_cmd.rs", 1),
                ][..],
            ),
            // `run_signer`, `start_by_bundle`, and `start_resident_by_bundle`
            // (detached Bus v2 resident start by CID).
            ("start_loaded", &[("elastos-server/src/runtime.rs", 3)][..]),
            (
                "start_local_admitted",
                &[("elastos-server/src/runtime.rs", 1)][..],
            ),
            (
                "start_agent_once",
                &[("elastos-server/src/api/routes.rs", 1)][..],
            ),
            ("run_local_admitted", &[][..]),
            (
                "spawn_resource_bridge",
                &[("elastos-server/src/supervisor.rs", 1)][..],
            ),
            ("handle_remote_request", &[][..]),
            (
                "handle_remote_request_with_audit_dir",
                &[
                    ("elastos-server/src/capsule_cmd.rs", 1),
                    ("elastos-server/src/resource_bridge.rs", 1),
                    ("elastos-server/src/run_cmd.rs", 1),
                ][..],
            ),
            // The wrapper without a launch provider is test-only.
            ("handle_component_resource_request", &[][..]),
            (
                "handle_component_resource_request_with_launch",
                // Runtime asks through old_app_files::answer, which first looks for
                // files that an older version of the same app saved.
                &[
                    ("elastos-server/src/old_app_files.rs", 1),
                    ("elastos-server/src/old_app_files/files.rs", 3),
                ][..],
            ),
            (
                "old_app_files::answer",
                &[("elastos-server/src/runtime.rs", 1)][..],
            ),
        ] {
            assert_eq!(
                production_counts(needle),
                expected_counts(expected),
                "{needle} callers"
            );
        }
        let run = production_text(include_str!("run_cmd.rs"));
        assert_eq!(
            run.matches("configure_component_bridge(&runtime, &data_dir);")
                .count(),
            2,
            "both staged and explicit development Component starts install the hostcall"
        );
        assert_eq!(
            run.matches(".bridge_bounds_for_capsule(capsule_id)")
                .count(),
            1,
            "the CLI hostcall reads the admitted instance's ceiling"
        );
    }

    /// G3b (r6 §3 M-c, r5 §4; A3): the guest payload is moved whole and read
    /// once. Every production use of `guest_payload` under `elastos/crates` is
    /// pinned by `(file, count)` with the same walker as the r3 row above: the
    /// field, the request literal, the HTTP entrance's refusal read, the
    /// gateway's in-process literal, the supervisor's destructure and moves,
    /// the register_started_vm_route parameter and its whole-value move into
    /// VmCapsuleProvider, and the one serialisation read. The
    /// serialisation is also pinned once as an exact literal, so the read
    /// cannot move or grow an inspection. A new use, a new file or a second
    /// read turns this row red and forces a ruling. These are review triggers,
    /// not proofs: a developer who adds one must also edit the pinned list.
    ///
    /// What this cannot show: a call split across lines, a struct-update
    /// construction, and a workspace member outside `elastos/crates`.
    #[test]
    fn the_guest_payload_is_moved_whole_and_read_once() {
        assert_eq!(
            production_counts("guest_payload"),
            expected_counts(&[
                ("elastos-server/src/api/handlers/supervisor_api.rs", 7),
                ("elastos-server/src/gateway_cmd.rs", 1),
                ("elastos-server/src/supervisor.rs", 8),
                ("elastos-server/src/supervisor_protocol.rs", 1),
            ]),
            "guest_payload uses"
        );
        assert_eq!(
            production_text(include_str!("supervisor.rs"))
                .matches("serde_json::to_vec(&guest_payload)")
                .count(),
            1,
            "the one host read of the guest payload"
        );
    }

    /// Every place that fills a capsule's ceiling asks the one function that
    /// decides it, and none of those files reads a manifest's capability list
    /// or storage permissions itself. So a rule placed in that function (such
    /// as: a manifest with asks is bounded by them and by nothing else) holds
    /// wherever a capsule is started. This test counts callers; what the
    /// function returns is held by its own tests. The three production callers
    /// under `elastos/crates` are pinned here: a fourth has to be added here.
    /// A staged Component reaches runtime::hold_launch_context through
    /// start_by_bundle and start_loaded, so run_cmd fills no ceiling itself.
    ///
    /// What this cannot show: a workspace member outside `elastos/crates`
    /// (two live under `capsules/`; neither calls the function today), a call
    /// split across lines, and a fourth file that fills a ceiling straight
    /// from a manifest's capability list without calling the function at all.
    #[test]
    fn every_place_that_fills_a_ceiling_asks_the_one_bounds_function() {
        for (file, source, fill) in [
            (
                "runtime.rs",
                concat!(
                    include_str!("runtime_retention.rs"),
                    include_str!("runtime_activation_end.rs"),
                    include_str!("runtime.rs"),
                ),
                "let mut ceiling = handle.manifest.resource_authority_bounds();",
            ),
            (
                "supervisor.rs",
                include_str!("supervisor.rs"),
                "manifest_capabilities: manifest.resource_authority_bounds(),",
            ),
            (
                "capsule_cmd.rs",
                include_str!("capsule_cmd.rs"),
                "let manifest_capabilities = manifest.resource_authority_bounds();",
            ),
        ] {
            let production = production_text(source);
            assert_eq!(production.matches(fill).count(), 1, "{file}: {fill}");
            for direct in ["manifest.capabilities", "permissions.storage"] {
                assert!(!production.contains(direct), "{file} reads {direct}");
            }
        }
        let run = production_text(include_str!("run_cmd.rs"));
        for direct in ["manifest.capabilities", "permissions.storage"] {
            assert!(!run.contains(direct), "run_cmd.rs reads {direct}");
        }

        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        production_files(crates, &mut files);
        let mut callers = Vec::new();
        for file in files {
            let text = production_text(&std::fs::read_to_string(&file).unwrap());
            let calls = text.matches(".resource_authority_bounds()").count();
            if calls > 0 {
                let name = file
                    .strip_prefix(crates)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                callers.push((name, calls));
            }
        }
        callers.sort();
        let expected = [
            "elastos-server/src/capsule_cmd.rs",
            "elastos-server/src/runtime.rs",
            "elastos-server/src/supervisor.rs",
        ]
        .map(|name| (name.to_string(), 1));
        assert_eq!(callers, expected);
    }

    /// A temp data dir holding a stored Human record for `principal_id`.
    #[cfg(unix)]
    fn stored_human_dir(principal_id: &str) -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        temp
    }

    /// What `elastos:webspace/files` sends, on the sealed folder of a person:
    /// a save with a condition, the names, and one file less.
    #[cfg(unix)]
    #[test]
    fn an_app_keeps_lists_and_removes_files_in_its_own_folder() {
        let id = "person:local:active";
        let home = stored_human_dir(id);
        let dir = home.path();
        let protection = crate::auth::store_test_principal_root_protection(dir, id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(id.into());
        ctx.data_dir = Some(dir.into());
        let folder = format!("{}/.AppData/notes", protection.localhost_root);
        let call = |operation: &str, name: &str, mut body: serde_json::Value| {
            body["path"] = format!("{folder}{name}").into();
            let answer = protected_principal_root_resource_response(&ctx, operation, &body);
            answer.unwrap()["result"].take()
        };
        let names = || {
            let listed = call("list", "", serde_json::json!({"everything_inside": true}));
            let rows = listed["data"].as_array().cloned().unwrap();
            let name = |row: &serde_json::Value| row["name"].as_str().unwrap().to_owned();
            rows.iter().map(name).collect::<Vec<_>>()
        };
        let save = |condition: serde_json::Value| {
            let mut body = condition;
            body["content"] = serde_json::json!({"b64": "AP8="});
            call("write", "/a", body)
        };
        assert!(names().is_empty());
        let saved = save(serde_json::json!({"create_only": true}));
        assert_eq!(saved["status"], "ok", "{saved}");
        let read = call("read", "/a", serde_json::json!({"check_revision": true}));
        assert_eq!(read["data"]["content"]["b64"], "AP8=");
        assert_eq!(read["data"]["revision"], saved["data"]["revision"]);
        for stale in [
            serde_json::json!({"create_only": true}),
            serde_json::json!({"if_revision": "old"}),
        ] {
            assert_eq!(save(stale)["code"], "revision_conflict");
        }
        assert_eq!(names(), ["a"]);
        let one = serde_json::json!({"one_file": true});
        assert_eq!(call("delete", "/a", one.clone())["status"], "ok");
        assert_eq!(call("delete", "/a", one)["code"], "not_found");
        assert!(names().is_empty());

        // The right is one to what is in the folder. A plain list is as before.
        let resource = |body: serde_json::Value| {
            let request = serde_json::json!({
                "uri": "localhost://Users/self/.AppData/notes", "operation": "list", "body": body,
            });
            let dispatch = resource_invoke_dispatch(&request, Some(id), Some(dir)).unwrap();
            dispatch.resource
        };
        let inside = resource(serde_json::json!({"everything_inside": true}));
        assert_eq!(inside, format!("{folder}/*"));
        assert_eq!(resource(serde_json::json!({})), folder);
    }

    /// The whole way of an address from an app's call to the grant, in every
    /// spelling that a disk may take for the folder of another app. A right to all
    /// files of the person covers that folder, so the rule of the app's own folder
    /// decides, and a spelling that this rule does not know is no address here.
    #[cfg(unix)]
    #[test]
    fn no_spelling_in_a_call_of_an_app_leads_to_the_folder_of_another_app() {
        use crate::app_data::AppData;
        let id = "person:local:spelling";
        let home = stored_human_dir(id);
        let dir = home.path();
        let root = crate::auth::principal_localhost_root(id);
        let person = root.rsplit('/').next().unwrap();
        let notes = AppData::new("did:key:zA", "notes");
        let tasks = AppData::new("did:key:zB", "tasks");
        let folder = |app: &AppData| {
            let uri = format!("{root}/.AppData/{}", app.folder());
            let path = rooted_localhost_fs_path(dir, &uri).unwrap();
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("note.txt"), b"kept").unwrap();
            path.canonicalize().unwrap()
        };
        let (ours, theirs) = (folder(&notes), folder(&tasks));
        // Where a call leads on the disk, when nothing on the way refuses it.
        let leads = |address: &str, place: &str, op: &str, own_rule: bool| {
            let mut call = serde_json::json!({"id": 1, "request": {"type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/notes/note.txt", "operation": op,
                "body": {}}});
            *match place {
                "uri" => &mut call["request"]["uri"],
                _ => &mut call["request"]["body"]["path"],
            } = address.into();
            let line = match own_rule {
                true => notes.own_request(&call.to_string()).ok()?,
                false => call.to_string(),
            };
            let call: serde_json::Value = serde_json::from_str(&line).unwrap();
            let dispatch = resource_invoke_dispatch(&call["request"], Some(id), Some(dir)).ok()?;
            let path = dispatch.request["path"].as_str().unwrap();
            let path = path.strip_prefix("localhost://").unwrap();
            let found = dir.join(path.trim_matches('/')).canonicalize();
            Some((dispatch.resource, found.ok()))
        };

        let plain = format!(
            "localhost://Users/self/.AppData/{}/note.txt",
            tasks.folder()
        );
        let (resource, found) = leads(&plain, "uri", "read", false).unwrap();
        assert!(
            found.unwrap().starts_with(&theirs),
            "the walk finds the folder"
        );
        let everything = ["localhost://Users/self/*".into()];
        let covers = manifest_allows_resource(&everything, &resource, "read", Some(id), Some(dir));
        assert!(covers, "the grant alone would let it through");
        let own = "localhost://Users/self/.AppData/notes/note.txt";
        for place in ["uri", "path"] {
            let (_, found) = leads(own, place, "read", true).unwrap();
            assert!(found.unwrap().starts_with(&ours));
        }

        let areas = [
            "localhost://Users",
            "localhost://users",
            "localhost://USERS",
            "localhost:///Users",
            "localhost://./Users",
            "localhost://Users/.",
            "localhost://Users/",
            "LOCALHOST://Users",
            " localhost://Users",
            "localhost:// Users",
            "localhost://Local/../Users",
            "localhost://Users\u{17f}/../Users",
            "elastos://Users",
            "Users",
            "users",
            "/Users",
            "./Users",
            "u\u{17f}ers",
            "localhost://U\u{17f}ers",
            "localhost://UsersAI/../Users",
        ];
        let capitals = person.to_uppercase();
        let persons = [
            "self",
            "SELF",
            person,
            &capitals,
            "self/Documents/..",
            "./self",
            "self/.",
        ];
        let datas = [
            ".AppData",
            ".appdata",
            ".APPDATA",
            "/.AppData",
            "./.AppData",
            ".AppData/.",
            ".AppData/",
            " .AppData",
            ".AppData ",
            ".AppData/notes/..",
            ".AppData/notes/../.",
            "Documents/../.AppData",
            ".App\u{200c}Data",
            "%2eAppData",
            ".AppData%2f..",
            ".\u{ff21}ppData",
        ];
        let name = tasks.folder().to_owned();
        let folders = [
            name.clone(),
            name.to_uppercase(),
            format!("./{name}"),
            "tasks".into(),
        ];
        let mut refused = 0;
        let mut addresses = Vec::new();
        for area in areas {
            for person in persons {
                for data in datas {
                    let inside = folders
                        .iter()
                        .map(|folder| format!("{data}/{folder}/note.txt"));
                    addresses.extend(inside.map(|inside| format!("{area}/{person}/{inside}")));
                }
            }
        }
        for address in addresses {
            for (op, _) in crate::provider_resource::localhost_operation_inputs() {
                for place in ["uri", "path"] {
                    match leads(&address, place, op, true) {
                        Some((_, Some(found))) => {
                            assert!(!found.starts_with(&theirs), "{op} {place} {address:?}")
                        }
                        Some((_, None)) => {}
                        None => refused += 1,
                    }
                }
            }
        }
        assert!(refused > 100_000, "only {refused} were refused");
    }

    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn wire_u10_locked_root_refuses_reads_and_writes_before_dispatch() {
        let id = "person:local:active";
        let home = stored_human_dir(id);
        let dir = home.path();
        elastos_identity::load_or_create_did(dir).unwrap();
        crate::HomeKeyVault::unlock_for_test(dir).unwrap();
        let protection = crate::auth::store_test_principal_root_protection(dir, id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(id.into());
        ctx.data_dir = Some(dir.into());
        let path = format!("{}/Documents/locked.txt", protection.localhost_root);
        let request = serde_json::json!({"path": path, "content": "keep private"});
        let call = |op| protected_principal_root_resource_response(&ctx, op, &request).unwrap();
        crate::HomeKeyVault::lock(dir);
        for op in ["write", "read"] {
            assert_eq!(call(op)["code"], "home_locked", "{op}");
        }
        assert!(!rooted_localhost_fs_path(dir, &path).unwrap().exists());
        crate::HomeKeyVault::unlock_for_test(dir).unwrap();
        assert_eq!(call("write")["result"]["status"], "ok");
        assert_eq!(call("read")["result"]["status"], "ok");
        crate::HomeKeyVault::lock(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_principal_root_comes_only_from_its_stored_record() {
        let id = "person:local:stored-root";
        let temp = stored_human_dir(id);
        let state = crate::auth::load_auth_state(temp.path()).unwrap();
        assert_eq!(state.principals.len(), 1);
        let record = &state.principals[0];
        assert_eq!(record.principal_id, id);
        assert_eq!(record.kind, crate::auth::PrincipalKind::Human);
        let root = crate::auth::principal_localhost_root(id);
        assert_eq!(record.localhost_root, root);
        let request = serde_json::json!({"type": "resource_invoke", "uri": "localhost://Users/self/a.md", "operation": "read", "body": {}});
        let resolve = |dir: &Path| resource_invoke_dispatch(&request, Some(id), Some(dir));
        let resolved = resolve(temp.path()).unwrap().resource;
        assert_eq!(resolved, format!("{root}/a.md"));
        let missing = resolve(tempfile::tempdir().unwrap().path()).err().unwrap();
        assert!(missing.contains("has no stored record"), "{missing}");
        std::fs::write(crate::auth::auth_state_path(temp.path()).unwrap(), b"{").unwrap();
        let unparsed = resolve(temp.path()).err().unwrap();
        assert!(unparsed.contains("failed to parse"), "{unparsed}");
    }

    /// A5-S3a-2: a stored Agent owns UsersAI/self only; a Human owns no UsersAI root.
    #[cfg(unix)]
    #[test]
    fn a_stored_agent_is_scoped_to_its_own_usersai_root() {
        let id = crate::auth::valid_agent::ID;
        let temp = tempfile::tempdir().unwrap();
        crate::auth::valid_agent::plant(temp.path());
        let root = crate::auth::valid_agent::ROOT;
        let (want, dir) = (format!("{root}/a.md"), Some(temp.path()));
        assert!(root.starts_with("localhost://UsersAI/"), "{root}");
        let scope = |uri: &str| scope_current_user_alias(uri, Some(id), dir);
        let not_area = |area: &str| format!("{area} is not this principal's root area");
        assert_eq!(scope("localhost://UsersAI/self/a.md").unwrap(), want);
        assert_eq!(scope(&want).unwrap(), want);
        let human_root = format!("{}/a.md", crate::auth::valid_agent::USERS_ROOT);
        for uri in ["localhost://Users/self/a.md", &human_root] {
            assert_eq!(scope(uri).unwrap_err(), not_area("Users"));
        }
        let foreign = scope("localhost://UsersAI/000000000000000000000000/a.md").unwrap_err();
        assert!(foreign.contains("roots must use UsersAI/self"), "{foreign}");
        let allows = |bound: &str, r: &str| {
            manifest_allows_resource(&[bound.into()], r, "read", Some(id), dir)
        };
        assert!(allows("localhost://UsersAI/self/*", &want));
        assert!(!allows("localhost://Users/self/*", &human_root));
        let (h, human) = ("person:local:h", stored_human_dir("person:local:h"));
        let refused =
            scope_current_user_alias("localhost://UsersAI/self", Some(h), Some(human.path()));
        assert_eq!(refused.unwrap_err(), not_area("UsersAI"));
    }
    #[cfg(unix)]
    /// F-S3-protected: the protected write path takes the stored Agent root,
    /// so the same id's Users root is refused with a data dir present.
    #[test]
    fn the_protected_path_refuses_a_stored_agent_the_users_root_of_its_id() {
        let id = crate::auth::valid_agent::ID;
        let temp = tempfile::tempdir().unwrap();
        crate::auth::valid_agent::plant(temp.path());
        let mut ctx = bridge_context();
        ctx.principal_id = Some(id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        let path = format!("{}/a.md", crate::auth::valid_agent::USERS_ROOT);
        let request = serde_json::json!({"path": path, "content": "x"});
        let refused = protected_principal_root_resource_response(&ctx, "write", &request).unwrap();
        assert_eq!(refused["code"], "principal_context_required", "{refused}");
        let message = refused["message"].as_str().unwrap();
        assert!(message.starts_with("localhost://Users roots"), "{message}");
    }

    /// Guests have no localhost operation under an agent's signing-key
    /// directory, including a case-folded or dotted spelling. Delete of a
    /// UsersAI ancestor of that directory is refused too. Agent journals
    /// under `Users/.AppData/Agents` keep their own rule.
    #[cfg(unix)]
    #[test]
    fn guest_localhost_refuses_agent_signing_custody() {
        let id = crate::auth::valid_agent::ID;
        let temp = tempfile::tempdir().unwrap();
        crate::auth::valid_agent::plant(temp.path());
        let root = crate::auth::valid_agent::ROOT;
        let mut ctx = bridge_context();
        ctx.principal_id = Some(id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        let paths = [
            format!("{root}/.AppData/ElastOS/Agent/signing-key.json"),
            format!("{root}/.AppData/ElastOS/Agent/signing-key-1.json"),
            format!("{root}/.appdata/elastos/agent/signing-key.json"),
            format!("{root}/.APPDATA/ELASTOS/AGENT/signing-key.json"),
            format!("{root}/.AppData/./ElastOS/Agent/signing-key.json"),
            format!("{root}/.AppData//ElastOS/Agent/signing-key.json"),
            format!("{root}/.AppData/ElastOS/Agent"),
            format!("{root}/.AppData/ElastOS/Agent/"),
        ];
        for path in &paths {
            for operation in ["read", "write", "delete", "list", "stat"] {
                let request = serde_json::json!({"path": path, "content": "no"});
                if matches!(operation, "read" | "write") {
                    let response =
                        protected_principal_root_resource_response(&ctx, operation, &request)
                            .unwrap_or_else(|| {
                                panic!("protected path did not refuse {operation} {path}")
                            });
                    assert_eq!(
                        response["code"], "operation_not_allowed",
                        "{operation} {path} {response}"
                    );
                    assert_eq!(
                        response["message"], "Runtime protects this agent's signing key",
                        "{operation} {path} {response}"
                    );
                    assert!(
                        !response.to_string().contains("signing_seed"),
                        "{operation} {path} {response}"
                    );
                }
                let dispatch = ResourceInvokeDispatch {
                    scheme: "localhost".to_string(),
                    operation: operation.to_string(),
                    request,
                    resource: path.clone(),
                    required_action: Action::Read,
                    use_spent: false,
                };
                let refusal = agents_area_dispatch_refusal(&dispatch)
                    .unwrap_or_else(|| panic!("dispatch did not refuse {operation} {path}"));
                assert_eq!(
                    refusal["code"], "operation_not_allowed",
                    "{operation} {path} {refusal}"
                );
                assert_eq!(
                    refusal["message"], "Runtime protects this agent's signing key",
                    "{operation} {path} {refusal}"
                );
                let capability =
                    agents_area_capability_refusal(path, operation).unwrap_or_else(|| {
                        panic!("capability request did not refuse {operation} {path}")
                    });
                assert_eq!(capability["code"], "operation_not_allowed", "{capability}");
            }
        }
        let note = format!("{root}/.AppData/ElastOS/notes/hello.txt");
        let note_dispatch = ResourceInvokeDispatch {
            scheme: "localhost".to_string(),
            operation: "read".to_string(),
            request: serde_json::json!({"path": note}),
            resource: note,
            required_action: Action::Read,
            use_spent: false,
        };
        assert!(agents_area_dispatch_refusal(&note_dispatch).is_none());
        let journal = format!(
            "{}/.AppData/Agents/demo-agent/journal",
            crate::auth::valid_agent::USERS_ROOT
        );
        assert!(agent_path_refusal(&journal, "read").is_none(), "{journal}");
        // A recursive delete of an ancestor would remove signing-key.json.
        // Read, list and stat of those ancestors stay open; only delete is
        // refused, including a case-folded or dotted spelling.
        let ancestors = [
            root.to_string(),
            format!("{root}/"),
            format!("{root}/.AppData"),
            format!("{root}/.appdata"),
            format!("{root}/.APPDATA"),
            format!("{root}/.AppData/"),
            format!("{root}/.AppData/./"),
            format!("{root}/.AppData/ElastOS"),
            format!("{root}/.appdata/elastos"),
            format!("{root}/.APPDATA/ELASTOS"),
            format!("{root}/.AppData/./ElastOS"),
            format!("{root}/.AppData//ElastOS"),
            "localhost://UsersAI/self".to_string(),
            "localhost://UsersAI/self/.AppData".to_string(),
            "localhost://UsersAI/self/.AppData/ElastOS".to_string(),
        ];
        for path in &ancestors {
            for operation in ["read", "list", "stat"] {
                assert!(
                    agent_path_refusal(path, operation).is_none(),
                    "{operation} {path}"
                );
            }
            let request = serde_json::json!({"path": path, "recursive": true});
            let dispatch = ResourceInvokeDispatch {
                scheme: "localhost".to_string(),
                operation: "delete".to_string(),
                request,
                resource: path.clone(),
                required_action: Action::Delete,
                use_spent: false,
            };
            let refusal = agents_area_dispatch_refusal(&dispatch)
                .unwrap_or_else(|| panic!("dispatch did not refuse delete {path}"));
            assert_eq!(refusal["code"], "operation_not_allowed", "delete {path}");
            assert_eq!(
                refusal["message"],
                "This folder holds an agent's signing key and cannot be deleted",
                "delete {path} {refusal}"
            );
            let capability = agents_area_capability_refusal(path, "delete")
                .unwrap_or_else(|| panic!("capability request did not refuse delete {path}"));
            assert_eq!(capability["code"], "operation_not_allowed", "{capability}");
            let mixed = agents_area_capability_refusal(path, "Delete")
                .unwrap_or_else(|| panic!("capability request did not refuse Delete {path}"));
            assert_eq!(mixed["code"], "operation_not_allowed", "{mixed}");
        }
        let sibling = format!("{root}/.AppData/ElastOS/notes");
        assert!(
            agent_path_refusal(&sibling, "delete").is_none(),
            "{sibling}"
        );
        let other = format!("{root}/Documents");
        assert!(agent_path_refusal(&other, "delete").is_none(), "{other}");
    }

    /// A5-S3c-0a (Q3): with no principal, the protected path names the
    /// area it refuses.
    #[test]
    fn the_protected_path_names_the_area_it_refuses_without_a_principal() {
        let ctx = bridge_context();
        let need = " requires a principal-scoped launch context";
        for area in ["localhost://Users", "localhost://UsersAI"] {
            let path = format!("{area}/000000000000000000000000/a.md");
            let request = serde_json::json!({"path": path, "content": "x"});
            let r = protected_principal_root_resource_response(&ctx, "write", &request).unwrap();
            assert_eq!(r["code"], "principal_context_required", "{r}");
            assert_eq!(r["message"], format!("{area}{need}"), "{r}");
        }
    }

    /// UsersAI refusals with no principal.
    #[test]
    fn usersai_without_a_principal_is_refused_with_its_area_named() {
        let refuse = |uri: &str| scope_current_user_alias(uri, None, None).unwrap_err();
        let need = " requires a principal-scoped launch context";
        let alias = refuse("localhost://UsersAI/self/a.md");
        assert_eq!(alias, format!("localhost://UsersAI/self{need}"));
        let explicit = refuse("localhost://UsersAI/000000000000000000000000/a.md");
        assert_eq!(explicit, format!("localhost://UsersAI{need}"));
    }

    /// The protected path refuses a missing
    /// record and an auth state that does not load.
    #[cfg(unix)]
    #[test]
    fn the_protected_path_refuses_a_missing_record_and_a_malformed_state() {
        let id = "person:local:protected-lookup";
        let temp = stored_human_dir("person:local:someone-else");
        let mut ctx = bridge_context();
        ctx.principal_id = Some(id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        let path = format!("{}/a.md", crate::auth::principal_localhost_root(id));
        let request = serde_json::json!({"path": path, "content": "x"});
        let refused = |ctx: &BridgeContext| {
            let r = protected_principal_root_resource_response(ctx, "write", &request).unwrap();
            assert_eq!(r["code"], "principal_context_required", "{r}");
            r["message"].as_str().unwrap().to_string()
        };
        assert!(refused(&ctx).contains("has no stored record"));
        std::fs::write(crate::auth::auth_state_path(temp.path()).unwrap(), b"{").unwrap();
        assert!(refused(&ctx).contains("failed to parse"));
    }
    #[cfg(unix)]
    /// F-S3b-area: UsersAI paths take the protected path. A stored Agent is
    /// refused a foreign UsersAI root there, and the remote bridge refuses
    /// UsersAI root storage instead of dispatching it.
    #[tokio::test]
    async fn usersai_root_storage_takes_the_protected_path() {
        let id = crate::auth::valid_agent::ID;
        let temp = tempfile::tempdir().unwrap();
        crate::auth::valid_agent::plant(temp.path());
        let root = crate::auth::valid_agent::ROOT;
        let mut ctx = bridge_context();
        ctx.principal_id = Some(id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        let foreign = "localhost://UsersAI/000000000000000000000000/a.md";
        let request = serde_json::json!({"path": foreign, "content": "x"});
        let refused = protected_principal_root_resource_response(&ctx, "write", &request).unwrap();
        assert_eq!(refused["code"], "principal_context_required", "{refused}");
        let line = r#"{"id":31,"request":{"type":"resource_invoke","uri":"localhost://UsersAI/self/a.md","operation":"read","token":"tok","body":{}}}"#;
        let bounds = any_action(vec![format!("{root}/a.md")]);
        let remote = handle_remote_request_with_audit_dir(
            line,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &bounds,
            Some(id),
            Some(temp.path()),
        )
        .await
        .unwrap();
        assert_eq!(
            remote["response"]["code"], "principal_context_required",
            "{remote}"
        );
        let message = remote["response"]["message"].as_str().unwrap();
        assert!(message.contains("protected storage bridge"), "{message}");
    }

    fn bridge_token(ctx: &BridgeContext, resource: &str, action: Action) -> String {
        let token = ctx.capability_manager.grant_for_principal_did(
            &ctx.capsule_id,
            ctx.principal_did.clone(),
            ResourceId::new(resource),
            action,
            TokenConstraints::default(),
            None,
        );
        encode_bridge_capability_token(&token)
    }

    const SOMEBODY: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

    /// What an app can find in an answer: every text in it, as it stands and
    /// decoded, as often as it still decodes.
    fn assert_nobody_is_named(answer: &serde_json::Value) {
        use base64::engine::general_purpose::{
            STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD,
        };
        use base64::Engine as _;
        let mut found = vec![answer.to_string().into_bytes()];
        let mut texts = vec![answer];
        while let Some(value) = texts.pop() {
            match value {
                serde_json::Value::String(text) => found.push(text.clone().into_bytes()),
                serde_json::Value::Array(all) => {
                    let bytes = all
                        .iter()
                        .map(|it| it.as_u64().and_then(|it| it.try_into().ok()));
                    found.extend(bytes.collect::<Option<Vec<u8>>>());
                    texts.extend(all);
                }
                serde_json::Value::Object(all) => texts.extend(all.values()),
                _ => {}
            }
        }
        while let Some(bytes) = found.pop() {
            for part in [SOMEBODY, &SOMEBODY["did:key:".len()..]] {
                assert!(
                    !bytes.windows(part.len()).any(|at| at == part.as_bytes()),
                    "the app reads who the person is: {answer}"
                );
            }
            if bytes.len() > 8 {
                for way in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
                    found.extend(way.decode(&bytes).ok());
                }
                found.extend(hex::decode(&bytes).ok());
            }
        }
    }

    /// Another app can neither ask for what Archive may do with an opened file
    /// nor reach it with a right to all files.
    #[tokio::test]
    async fn only_archive_looks_into_an_opened_archive() {
        let mut ctx = bridge_context();
        let wide = "elastos://object/*";
        ctx.manifest_capabilities = any_action(vec![wide.to_string()]);
        ctx.principal_id = Some("person:local:reader".into());
        let app = Some(ctx.clone());
        // Archive uses the localhost name. The old one means the same.
        for (scheme, operation, action) in [
            ("archive_entries", Action::Read),
            ("archive_preview_entry", Action::Read),
            ("archive_extract_entries", Action::Write),
        ]
        .into_iter()
        .flat_map(|(operation, action)| {
            ["localhost", "elastos"].map(|scheme| (scheme, operation, action))
        }) {
            let resource = format!("{scheme}://object/{operation}");
            let ask = serde_json::json!({
                "id": 1,
                "request": {"type": "request_capability", "resource": resource,
                    "action": action.to_string()},
            });
            let ask = ask.to_string();
            let told = handle_request(&ask, &app);
            let told = tokio::time::timeout(std::time::Duration::from_secs(5), told)
                .await
                .expect("nobody is asked")
                .unwrap();
            assert_eq!(told["response"]["message"], OPENED_ARCHIVE_DENIAL, "{told}");
            assert!(ctx.pending_store.list_pending().await.is_empty());

            let call = async |name: &str| {
                let right = ctx.capability_manager.grant_for_principal_did(
                    &ctx.capsule_id,
                    ctx.principal_did.clone(),
                    ResourceId::new(canonical_resource_name(name).unwrap()),
                    action,
                    TokenConstraints::default(),
                    None,
                );
                let call = serde_json::json!({
                    "id": 2,
                    "request": {"type": "resource_invoke", "uri": resource, "operation": operation,
                        "body": {}, "token": encode_bridge_capability_token(&right)},
                });
                let mut told = handle_request(&call.to_string(), &app).await.unwrap();
                told["response"].take()
            };
            let told = call(wide).await;
            assert_eq!(told["message"], OPENED_ARCHIVE_DENIAL, "{told}");
            // Archive's own right is let in. Then the question must be whole.
            let told = call(&resource).await;
            assert_eq!(told["result"]["code"], "rejected", "{told}");
        }
    }

    /// The person allows a document, and nothing else. The app gets an id for
    /// that, reads with it, and finds the person's identity in nothing it got.
    #[tokio::test]
    async fn an_app_with_another_right_does_not_learn_who_the_person_is() {
        let provider = Arc::new(CapturingProvider::default());
        let mut ctx = bridge_context();
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        ctx.manifest_capabilities = any_action(vec![uri.to_string()]);
        ctx.principal_did = Some(SOMEBODY.into());
        let (store, manager) = (ctx.pending_store.clone(), ctx.capability_manager.clone());
        let ask = serde_json::json!({
            "id": 1,
            "request": {"type": "request_capability", "resource": uri, "action": "read"},
        });
        let asking = {
            let ctx = Some(ctx.clone());
            tokio::spawn(async move { handle_request(&ask.to_string(), &ctx).await })
        };
        let request = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(request) = store.list_pending().await.into_iter().next() {
                    break request;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the app asks");
        // The Runtime's own record stays bound to the person.
        assert_eq!(request.principal_did.as_deref(), Some(SOMEBODY));
        let grant = manager.grant_for_principal_did(
            request.session_id.as_str(),
            request.principal_did.clone(),
            request.resource.clone(),
            request.action,
            TokenConstraints::default(),
            None,
        );
        let session = elastos_runtime::capability::GrantDuration::Session;
        store
            .grant_request(request.id.as_str(), grant.clone(), session)
            .await
            .unwrap();
        let answer = asking.await.unwrap().unwrap();
        assert_eq!(answer["response"]["type"], "capability_token", "{answer}");
        assert_nobody_is_named(&answer);
        let id = answer["response"]["token"].as_str().unwrap();
        assert_eq!(id, encode_bridge_capability_token(&grant));
        let read = serde_json::json!({
            "id": 2,
            "request": {"type": "resource_invoke", "uri": uri, "operation": "read",
                "body": {"path": uri}, "token": id},
        });
        let read = handle_request(&read.to_string(), &Some(ctx.clone()))
            .await
            .unwrap();
        assert_eq!(read["response"]["result"]["status"], "ok", "{read}");
        assert_nobody_is_named(&read);
        assert_eq!(provider.requests().await.len(), 1);
        // Only that id is taken, not a grant as it is, also not one that names
        // nobody and is for an app that runs for nobody.
        for person in [Some(SOMEBODY.to_string()), None] {
            let mut ctx = ctx.clone();
            ctx.principal_did = person.clone();
            let bare = manager.grant_for_principal_did(
                &ctx.capsule_id,
                person,
                ResourceId::new(uri),
                Action::Read,
                TokenConstraints::default(),
                None,
            );
            let read = serde_json::json!({
                "id": 3,
                "request": {"type": "resource_invoke", "uri": uri, "operation": "read",
                    "body": {"path": uri}, "token": bare.to_base64().unwrap()},
            });
            let read = handle_request(&read.to_string(), &Some(ctx)).await.unwrap();
            assert_eq!(read["response"]["code"], "invalid_token", "{read}");
        }
        assert_eq!(provider.requests().await.len(), 1);
    }

    /// A one-time grant made for Alice's app. The same app cannot use it for
    /// Bob, an agent, or nobody, and trying does not use it up.
    #[tokio::test]
    async fn a_grant_for_one_person_is_refused_for_anyone_else() {
        let provider = Arc::new(CapturingProvider::default());
        let mut alice = bridge_context();
        crate::provider_claims::replace_builtin(&alice.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        alice.manifest_capabilities = any_action(vec![uri.to_string()]);
        alice.principal_did = Some("did:key:alice".into());
        let token = alice.capability_manager.grant_for_principal_did(
            &alice.capsule_id,
            alice.principal_did.clone(),
            ResourceId::new(uri),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        let read = serde_json::json!({
            "uri": uri, "operation": "read", "body": {"path": uri},
            "token": encode_bridge_capability_token(&token),
        });
        for other in [None, Some("did:key:bob"), Some("did:key:an-agent")] {
            let mut caller = alice.clone();
            caller.principal_did = other.map(str::to_string);
            let refused = authorize_and_dispatch_resource_invoke(&read, &caller).await;
            assert_eq!(refused["code"], "capability_denied", "{other:?}: {refused}");
        }
        assert!(provider.requests().await.is_empty());
        let answered = authorize_and_dispatch_resource_invoke(&read, &alice).await;
        assert_eq!(answered["result"]["status"], "ok", "{answered}");
        let again = authorize_and_dispatch_resource_invoke(&read, &alice).await;
        assert_eq!(again["code"], "capability_denied", "{again}");
        assert_eq!(provider.requests().await.len(), 1);
    }

    fn once_read_token(ctx: &BridgeContext, resource: &str) -> (CapabilityToken, String) {
        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(resource),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        let encoded = encode_bridge_capability_token(&token);
        (token, encoded)
    }

    fn capability_use_successes(ctx: &BridgeContext, token_id: &str) -> usize {
        ctx.capability_manager
            .audit_log()
            .recent_events(64)
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    elastos_runtime::primitives::audit::AuditEvent::CapabilityUse {
                        token_id: id,
                        success: true,
                        ..
                    } if id == token_id
                )
            })
            .count()
    }

    async fn read_invoke(
        ctx: &BridgeContext,
        uri: &str,
        token: &str,
        use_grant: bool,
    ) -> serde_json::Value {
        let mut body = serde_json::json!({"path": uri});
        if use_grant {
            body["use_grant"] = serde_json::Value::Bool(true);
        }
        let line = serde_json::json!({
            "id": 1,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": token,
                "body": body,
            }
        })
        .to_string();
        handle_request(&line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers")
    }

    /// One counted grant is one CapabilityUse. A read that fails after validate
    /// has spent it, and a present of that same grant is the same check.
    #[tokio::test]
    async fn a_once_grant_records_exactly_one_capability_use() {
        let ctx = bridge_context();
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/pic.png";
        let (token, encoded) = once_read_token(&ctx, uri);
        let failed = read_invoke(&ctx, uri, &encoded, false).await;
        assert_eq!(failed["response"]["use_spent"], true, "{failed}");
        assert_ne!(failed["response"]["type"], "resource_result", "{failed}");
        assert_eq!(capability_use_successes(&ctx, &token.id().to_string()), 1);
        assert!(!ctx.capability_manager.can_still_validate(&token).await);
        let again = read_invoke(&ctx, uri, &encoded, false).await;
        assert_eq!(again["response"]["code"], "capability_denied", "{again}");
        assert_eq!(capability_use_successes(&ctx, &token.id().to_string()), 1);

        let (shown, shown_encoded) = once_read_token(&ctx, uri);
        let present = read_invoke(&ctx, uri, &shown_encoded, true).await;
        assert_eq!(present["response"]["type"], "resource_result", "{present}");
        assert_eq!(present["response"]["result"]["status"], "ok", "{present}");
        assert_eq!(present["response"]["use_spent"], true, "{present}");
        assert_eq!(capability_use_successes(&ctx, &shown.id().to_string()), 1);
        assert!(!ctx.capability_manager.can_still_validate(&shown).await);
        let after = read_invoke(&ctx, uri, &shown_encoded, false).await;
        assert_eq!(after["response"]["code"], "capability_denied", "{after}");
        assert_eq!(capability_use_successes(&ctx, &shown.id().to_string()), 1);
    }

    /// The present check is the read-only form of the same grant. It does not
    /// count. The following `use_grant` read is the one CapabilityUse.
    #[tokio::test]
    async fn a_present_check_does_not_count_and_the_use_grant_does() {
        let ctx = bridge_context();
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/pic.png";
        let (token, encoded) = once_read_token(&ctx, uri);
        let body = serde_json::json!({"path": uri, "count_use": false});
        let line = serde_json::json!({
            "id": 1,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": &encoded,
                "body": &body,
            }
        })
        .to_string();
        let checked = handle_request(&line, &Some(ctx.clone()))
            .await
            .expect("check");
        assert_eq!(checked["response"]["type"], "resource_result", "{checked}");
        assert!(checked["response"].get("use_spent").is_none(), "{checked}");
        assert_eq!(capability_use_successes(&ctx, &token.id().to_string()), 0);
        assert!(ctx.capability_manager.can_still_validate(&token).await);
        let spent = read_invoke(&ctx, uri, &encoded, true).await;
        assert_eq!(spent["response"]["use_spent"], true, "{spent}");
        assert_eq!(capability_use_successes(&ctx, &token.id().to_string()), 1);
        assert!(!ctx.capability_manager.can_still_validate(&token).await);
        let again = serde_json::json!({
            "id": 2,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": &encoded,
                "body": &body,
            }
        })
        .to_string();
        let denied = handle_request(&again, &Some(ctx.clone()))
            .await
            .expect("spent check");
        assert_eq!(denied["response"]["code"], "capability_denied", "{denied}");
        assert_eq!(capability_use_successes(&ctx, &token.id().to_string()), 1);
    }

    /// A spent write grant stamps `use_spent` the same way a spent read does,
    /// so the Bus v2 host can close the grant for every spent invoke.
    #[cfg(unix)]
    #[tokio::test]
    async fn non_read_component_invoke_marks_use_spent() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:use-spent-write";
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);

        let object_uri = format!(
            "{}/.AppData/LocalHost/Chat/use-spent.json",
            protection.localhost_root
        );
        ctx.manifest_capabilities = any_action(vec![object_uri.clone()]);
        let write_token = bridge_token(&ctx, &object_uri, Action::Write);
        let write_line = serde_json::json!({
            "id": 31,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/LocalHost/Chat/use-spent.json",
                "operation": "write",
                "token": write_token,
                "body": {
                    "content": b"spent-write".to_vec(),
                    "append": false
                }
            }
        })
        .to_string();
        let written = handle_request(&write_line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        assert_eq!(written["response"]["type"], "resource_result", "{written}");
        assert_eq!(written["response"]["result"]["status"], "ok", "{written}");
        assert_eq!(
            written["response"]["use_spent"], true,
            "a granted write must stamp use_spent after spend: {written}"
        );
    }

    /// `use_grant` is the read-only present after spend. A write or delete that
    /// carries it must still hit the Agents refusal and the admitted effect,
    /// not settle as a silent ok.
    #[cfg(unix)]
    #[tokio::test]
    async fn non_read_use_grant_still_runs_agents_refusal_and_effect() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:use-grant-write";
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);

        let chat_uri = format!(
            "{}/.AppData/LocalHost/Chat/use-grant-write.json",
            protection.localhost_root
        );
        let agent_uri = format!(
            "{}/.AppData/Agents/demo-agent/tasks/task-1/journal",
            protection.localhost_root
        );
        ctx.manifest_capabilities = any_action(vec![
            format!("{}/.AppData/LocalHost/Chat/*", protection.localhost_root),
            format!("{}/.AppData/Agents/*", protection.localhost_root),
        ]);

        let write_token = bridge_token(&ctx, &chat_uri, Action::Write);
        let write_line = serde_json::json!({
            "id": 41,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/LocalHost/Chat/use-grant-write.json",
                "operation": "write",
                "token": write_token,
                "body": {
                    "content": b"use-grant-must-write".to_vec(),
                    "append": false,
                    "use_grant": true
                }
            }
        })
        .to_string();
        let written = handle_request(&write_line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        assert_eq!(written["response"]["type"], "resource_result", "{written}");
        assert_eq!(written["response"]["result"]["status"], "ok", "{written}");
        assert_eq!(written["response"]["use_spent"], true, "{written}");
        let read_token = bridge_token(&ctx, &chat_uri, Action::Read);
        let read_line = serde_json::json!({
            "id": 42,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/LocalHost/Chat/use-grant-write.json",
                "operation": "read",
                "token": read_token,
                "body": {}
            }
        })
        .to_string();
        let read = handle_request(&read_line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        let content: Vec<u8> =
            serde_json::from_value(read["response"]["result"]["data"]["content"].clone())
                .expect("written bytes");
        assert_eq!(
            content, b"use-grant-must-write",
            "write+use_grant must still run dispatch_admitted_effect: {read}"
        );

        let delete_token = bridge_token(&ctx, &agent_uri, Action::Delete);
        let delete_line = serde_json::json!({
            "id": 43,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/Agents/demo-agent/tasks/task-1/journal",
                "operation": "delete",
                "token": delete_token,
                "body": { "use_grant": true }
            }
        })
        .to_string();
        let deleted = handle_request(&delete_line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        assert_eq!(
            deleted["response"]["code"], "operation_not_allowed",
            "delete+use_grant under Agents must still run agents_area_dispatch_refusal: {deleted}"
        );
    }

    /// A plan grant whose dispatch was dropped is refused for the present
    /// check as well as for the counted present. Neither counts a use.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_present_check_of_a_refused_plan_grant_is_denied() {
        let ctx = bridge_context();
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/pic.png";
        let (token, encoded) = once_read_token(&ctx, uri);
        let request_id = format!("refused-check-{}", token.id());
        park_abandoned_grant_for_test(
            &request_id,
            ctx.capability_manager.clone(),
            ctx.pending_store.clone(),
            token.clone(),
            "pending-refused-check".to_string(),
        );
        refuse_abandoned_plan_grant(&request_id);
        let line = serde_json::json!({
            "id": 1,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": &encoded,
                "body": {"path": uri, "count_use": false},
            }
        })
        .to_string();
        let checked = handle_request(&line, &Some(ctx.clone()))
            .await
            .expect("check");
        let spent = read_invoke(&ctx, uri, &encoded, true).await;
        abandoned_grants().remove(&request_id);
        assert_eq!(
            checked["response"]["code"], "capability_denied",
            "{checked}"
        );
        assert_eq!(spent["response"]["code"], "capability_denied", "{spent}");
        assert_eq!(capability_use_successes(&ctx, &token.id().to_string()), 0);
        assert!(ctx.capability_manager.can_still_validate(&token).await);
    }

    #[test]
    fn test_parse_action_known() {
        assert!(parse_action("read").is_some());
        assert!(parse_action("write").is_some());
        assert!(parse_action("execute").is_some());
        assert!(parse_action("message").is_some());
        assert!(parse_action("delete").is_some());
        assert!(parse_action("admin").is_some());
        assert!(parse_action("buy").is_some());
    }

    #[test]
    fn test_parse_action_unknown_rejected() {
        assert!(parse_action("INVALID").is_none());
        assert!(parse_action("").is_none());
        assert!(parse_action("drop_table").is_none());
    }

    #[test]
    fn test_parse_action_case_insensitive() {
        assert!(parse_action("READ").is_some());
        assert!(parse_action("Write").is_some());
        assert!(parse_action("EXECUTE").is_some());
    }

    #[test]
    fn test_runtime_control_request_classification() {
        assert!(is_runtime_control_request("launch_capsule"));
        assert!(is_runtime_control_request("storage_read"));
        assert!(is_runtime_control_request("provider_call"));
        assert!(!is_runtime_control_request("resource_invoke"));
        assert!(!is_runtime_control_request("request_capability"));
    }

    /// The bridge adds `op` to the body, and a message still arrives whole.
    /// Any other field refuses it, a sender that the app names among them.
    #[test]
    fn an_apps_message_survives_the_bridges_own_fields() {
        let request = |body: serde_json::Value| {
            serde_json::json!({
                "uri": "elastos://messaging/inbox/send", "operation": "send", "body": body,
            })
        };
        let call = |body| {
            let dispatch = resource_invoke_dispatch(&request(body), Some("person:a"), None);
            super::app_message_call(&dispatch.unwrap())
                .map(|call| serde_json::to_value(call).unwrap())
        };
        let message = serde_json::json!({
            "message_id": "m-1", "to": "p", "body": "hi", "attachments": [],
        });
        for extra in ["from", "principal_id", "anything"] {
            let mut named = message.clone();
            named[extra] = "person:b".into();
            assert_eq!(call(named), None, "{extra}");
        }
        let expected = Some(serde_json::json!({"send": message}));
        assert_eq!(call(message), expected);
        assert_eq!(call(serde_json::json!({"to": "p", "body": "hi"})), None);
        let request = |body| {
            let request = serde_json::json!({
                "uri": "elastos://messaging/inbox/next_event", "operation": "next_event",
                "body": body,
            });
            let dispatch = resource_invoke_dispatch(&request, Some("person:a"), None);
            super::app_message_call(&dispatch.unwrap())
                .map(|call| serde_json::to_value(call).unwrap())
        };
        for body in [serde_json::json!({}), serde_json::json!({"finished": 7})] {
            let expected = Some(serde_json::json!({ "next_event": body }));
            assert_eq!(request(body), expected);
        }
        assert_eq!(request(serde_json::json!({"principal_id": "b"})), None);
    }

    #[test]
    fn resource_invoke_dispatch_uses_uri_resource_contract() {
        let dispatch = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": "localhost://Local/SharedByLocalUsersAndBots/Home/a.md",
                "operation": "read",
                "body": {}
            }),
            None,
            None,
        )
        .expect("localhost resource invoke should dispatch");

        assert_eq!(dispatch.scheme, "localhost");
        assert_eq!(dispatch.operation, "read");
        assert_eq!(
            dispatch.resource,
            "localhost://Local/SharedByLocalUsersAndBots/Home/a.md"
        );
        assert_eq!(
            dispatch
                .request
                .get("path")
                .and_then(|value| value.as_str()),
            Some("localhost://Local/SharedByLocalUsersAndBots/Home/a.md")
        );
    }

    /// A read grant allows localhost read and refuses localhost write.
    /// The required right is the one `resource_invoke_dispatch` took from the
    /// localhost row, checked by `CapabilityManager::validate`.
    #[tokio::test]
    async fn a_read_grant_refuses_a_localhost_write() {
        let ctx = bridge_context();
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let read = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "body": {}
            }),
            None,
            None,
        )
        .expect("localhost read reaches the capability check");
        let write = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": uri,
                "operation": "write",
                "body": {"content": "page"}
            }),
            None,
            None,
        )
        .expect("localhost write reaches the capability check");
        assert_eq!(read.resource, write.resource);

        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(&read.resource),
            Action::Read,
            TokenConstraints::default(),
            None,
        );
        ctx.capability_manager
            .validate(
                &token,
                &ctx.capsule_id,
                read.required_action,
                &ResourceId::new(&read.resource),
                None,
            )
            .await
            .expect("a read grant allows localhost read");
        let refused = ctx
            .capability_manager
            .validate(
                &token,
                &ctx.capsule_id,
                write.required_action,
                &ResourceId::new(&write.resource),
                None,
            )
            .await;
        assert!(
            matches!(
                refused,
                Err(elastos_runtime::capability::manager::ValidationError::WrongAction { .. })
            ),
            "a read grant refuses localhost write: {refused:?}"
        );
    }

    #[cfg(unix)]
    fn b4r_documents(principal_id: &str) -> (tempfile::TempDir, BridgeContext, String) {
        let temp = tempfile::tempdir().expect("temp dir");
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        // No listed asks, so the manifest ceiling allows read and write. A
        // plant that asks for Read is not refused here.
        ctx.manifest_capabilities =
            any_action(vec![format!("{}/Documents/*", protection.localhost_root)]);
        (temp, ctx, protection.localhost_root)
    }

    #[cfg(unix)]
    fn b4r_names(root: &str, name: &str) -> (String, String) {
        (
            format!("localhost://Users/self/Documents/{name}"),
            format!("{root}/Documents/{name}"),
        )
    }

    #[cfg(unix)]
    fn b4r_path(temp: &tempfile::TempDir, scoped: &str) -> std::path::PathBuf {
        let path = rooted_localhost_fs_path(temp.path(), scoped).expect("file-backed path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        path
    }

    #[cfg(unix)]
    async fn b4r_invoke(
        ctx: &BridgeContext,
        operation: &str,
        uri: &str,
        token: &str,
        content: Option<&str>,
    ) -> serde_json::Value {
        let mut body = serde_json::json!({});
        if let Some(content) = content {
            body["content"] = serde_json::Value::String(content.to_string());
        }
        let line = serde_json::json!({
            "id": 7,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": operation,
                "token": token,
                "body": body,
            }
        })
        .to_string();
        handle_request(&line, &Some(ctx.clone()))
            .await
            .expect("the bridge answers")
    }

    /// A read grant calling localhost write is `capability_denied` before the
    /// file is created or changed. The manifest ceiling allows the call.
    #[cfg(unix)]
    #[tokio::test]
    async fn b4r_read_grant_on_localhost_write_is_refused_before_effect() {
        let principal_id = "person:local:b4r-read-on-write";
        let (temp, ctx, root) = b4r_documents(principal_id);
        let (absent_uri, absent_scoped) = b4r_names(&root, "absent.txt");
        let (present_uri, present_scoped) = b4r_names(&root, "present.txt");
        let absent_path = b4r_path(&temp, &absent_scoped);
        let present_path = b4r_path(&temp, &present_scoped);
        let original = b"kept-bytes";
        std::fs::write(&present_path, original).expect("seed");
        assert!(!absent_path.exists());

        let absent = b4r_invoke(
            &ctx,
            "write",
            &absent_uri,
            &bridge_token(&ctx, &absent_scoped, Action::Read),
            Some("should-not-land"),
        )
        .await;
        let absent_code = absent["response"]["code"].as_str();
        assert_ne!(
            absent_code,
            Some("manifest_capability_denied"),
            "manifest ceiling refused before the token check: {absent}"
        );
        assert_eq!(
            absent_code,
            Some("capability_denied"),
            "read grant on localhost write is capability_denied before the effect; status={} file_exists={} response={absent}",
            absent["response"]["result"]["status"].as_str().unwrap_or(""),
            absent_path.exists(),
        );
        assert!(
            !absent_path.exists(),
            "a refused write does not create the file"
        );

        let present = b4r_invoke(
            &ctx,
            "write",
            &present_uri,
            &bridge_token(&ctx, &present_scoped, Action::Read),
            Some("should-not-replace"),
        )
        .await;
        assert_eq!(
            present["response"]["code"].as_str(),
            Some("capability_denied"),
            "read grant on an existing file is capability_denied: {present}"
        );
        assert_eq!(
            std::fs::read(&present_path).expect("pre-existing file remains"),
            original,
            "a refused write leaves the file bytes unchanged"
        );

        let granted = b4r_invoke(
            &ctx,
            "write",
            &absent_uri,
            &bridge_token(&ctx, &absent_scoped, Action::Write),
            Some("landed"),
        )
        .await;
        assert_eq!(
            granted["response"]["result"]["status"], "ok",
            "a write grant reaches storage: {granted}"
        );
        assert_eq!(
            crate::auth::read_principal_root_object(
                temp.path(),
                principal_id,
                &root,
                &absent_scoped,
                &absent_path,
            )
            .expect("stored object"),
            b"landed"
        );
    }

    /// A write grant calling localhost read is `capability_denied`.
    #[cfg(unix)]
    #[tokio::test]
    async fn b4r_write_grant_on_localhost_read_is_refused() {
        let (temp, ctx, root) = b4r_documents("person:local:b4r-write-on-read");
        let (uri, scoped) = b4r_names(&root, "note.txt");
        let path = b4r_path(&temp, &scoped);
        let original = b"read-target";
        std::fs::write(&path, original).expect("seed");

        let response = b4r_invoke(
            &ctx,
            "read",
            &uri,
            &bridge_token(&ctx, &scoped, Action::Write),
            None,
        )
        .await;
        assert_ne!(
            response["response"]["code"].as_str(),
            Some("manifest_capability_denied"),
            "manifest ceiling refused before the token check: {response}"
        );
        assert_eq!(
            response["response"]["code"].as_str(),
            Some("capability_denied"),
            "write grant on localhost read is capability_denied: {response}"
        );
        assert_eq!(std::fs::read(&path).expect("file remains"), original);
    }

    /// Base `85f93f3b9` displays the webspace write right as the bytes `write`.
    #[test]
    fn b4r_webspace_write_required_right_is_unchanged_from_base() {
        let right = provider_operation_action("webspace", "write")
            .expect("webspace write has a required right");
        assert_eq!(right.to_string().as_bytes(), b"write");
    }

    #[test]
    fn resource_invoke_refuses_parent_segments_in_either_path() {
        let safe = "localhost://Public/allowed.txt";
        for parent in [
            "localhost://Public/../outside.txt",
            "localhost://Public/.. /",
        ] {
            for (uri, path) in [(parent, safe), (safe, parent)] {
                let request = serde_json::json!({
                    "uri": uri, "operation": "read", "body": {"path": path}
                });
                let error = resource_invoke_dispatch(&request, None, None)
                    .err()
                    .expect("each invoke path must be safe independently");
                assert_eq!(error.code, "invalid_resource_invoke");
                assert_eq!(error.message, "localhost paths cannot contain ..");
            }
        }
    }

    #[test]
    fn resource_invoke_dispatch_rejects_unscoped_current_user_alias() {
        let result = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": "localhost://Users/self/Documents/a.md",
                "operation": "read",
                "body": {}
            }),
            None,
            None,
        );
        assert!(
            result.is_err(),
            "capsule-kernel Users/self requires a principal context"
        );
        let error = result.err().unwrap();

        assert_eq!(
            error,
            "localhost://Users/self requires a principal-scoped launch context"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resource_invoke_dispatch_scopes_current_user_alias_with_principal() {
        let principal_id = "person:local:test-principal";
        let temp = stored_human_dir(principal_id);
        let expected_root = crate::auth::principal_localhost_root(principal_id);
        let dispatch = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": "localhost://Users/self/Documents/a.md",
                "operation": "read",
                "body": {}
            }),
            Some(principal_id),
            Some(temp.path()),
        )
        .expect("principal-scoped current-user alias should dispatch");

        let expected_path = format!("{expected_root}/Documents/a.md");
        assert_eq!(dispatch.resource, expected_path);
        assert_eq!(
            dispatch
                .request
                .get("path")
                .and_then(|value| value.as_str()),
            Some(expected_path.as_str())
        );
    }

    #[cfg(unix)]
    #[test]
    fn resource_invoke_dispatch_allows_active_explicit_principal_root() {
        let principal_id = "person:local:test-principal";
        let temp = stored_human_dir(principal_id);
        let principal_root = crate::auth::principal_localhost_root(principal_id);
        let path = format!("{principal_root}/Documents/a.md");
        let dispatch = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": path,
                "operation": "read",
                "body": {}
            }),
            Some(principal_id),
            Some(temp.path()),
        )
        .expect("active explicit principal root should dispatch");

        assert_eq!(dispatch.resource, path);
    }

    #[cfg(unix)]
    #[test]
    fn resource_invoke_dispatch_rejects_foreign_principal_root() {
        let active_principal_id = "person:local:active";
        let temp = stored_human_dir(active_principal_id);
        let foreign_root = crate::auth::principal_localhost_root("person:local:foreign");
        let result = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": format!("{foreign_root}/Documents/a.md"),
                "operation": "read",
                "body": {}
            }),
            Some(active_principal_id),
            Some(temp.path()),
        );

        assert_eq!(
            result.err().as_deref(),
            Some("localhost://Users roots must use Users/self or the active principal root")
        );
    }

    #[test]
    fn resource_invoke_dispatch_derives_chain_network() {
        let dispatch = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": "elastos://chain/esc-mainnet/block_number",
                "operation": "block_number",
                "body": {}
            }),
            None,
            None,
        )
        .expect("chain resource invoke should dispatch");

        assert_eq!(dispatch.scheme, "chain");
        assert_eq!(
            dispatch
                .request
                .get("network")
                .and_then(|value| value.as_str()),
            Some("esc-mainnet")
        );
        assert_eq!(
            dispatch.resource,
            "elastos://chain/esc-mainnet/block_number"
        );
    }

    #[test]
    fn resource_invoke_dispatch_refuses_non_object_body() {
        let targets = [
            (
                "localhost://Local/SharedByLocalUsersAndBots/Home/a.md",
                "read",
            ),
            ("elastos://chain/esc-mainnet/block_number", "block_number"),
            ("elastos://content/status", "status"),
        ];
        for (uri, operation) in targets {
            for body in [
                serde_json::json!(["a"]),
                serde_json::json!("a"),
                serde_json::json!(1),
                serde_json::json!(true),
            ] {
                let result = resource_invoke_dispatch(
                    &serde_json::json!({
                        "type": "resource_invoke",
                        "uri": uri,
                        "operation": operation,
                        "body": body
                    }),
                    None,
                    None,
                );
                assert_eq!(
                    result.err().as_deref(),
                    Some("resource_invoke body must be a JSON object"),
                    "{uri} with body {body}"
                );
            }
            let dispatch = resource_invoke_dispatch(
                &serde_json::json!({
                    "type": "resource_invoke",
                    "uri": uri,
                    "operation": operation,
                    "body": null
                }),
                None,
                None,
            )
            .unwrap_or_else(|err| panic!("{uri} with null body should dispatch: {err}"));
            assert_eq!(dispatch.request["op"], operation);
        }
    }

    #[test]
    fn resource_invoke_dispatch_rejects_wallet_signing_and_raw_contract() {
        for (uri, operation) in [
            (
                "elastos://wallet/eip155:20/sign/transaction_intent",
                "request_signature",
            ),
            ("elastos://wallet/account/list", "accounts"),
            ("elastos://wallet/meta/status", "wallet_contract"),
        ] {
            let error = resource_invoke_dispatch(
                &serde_json::json!({
                    "type": "resource_invoke",
                    "uri": uri,
                    "operation": operation,
                    "body": {
                        "principal_id": "caller-selected-principal",
                        "token": "caller-selected-token"
                    }
                }),
                None,
                None,
            )
            .err()
            .expect("generic Wallet operations must fail closed");

            assert!(error.contains("private Runtime Wallet Bus"), "{error}");
        }
    }

    #[test]
    fn resource_invoke_dispatch_bounds_wallet_status_body() {
        let dispatch = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": "elastos://wallet/meta/status",
                "operation": "status",
                "body": {
                    "principal_id": "caller-selected-principal",
                    "token": "caller-selected-token",
                    "request": {"op": "wallet_contract"}
                }
            }),
            None,
            None,
        )
        .expect("read-only Wallet status should remain available");

        assert_eq!(dispatch.scheme, "wallet");
        assert_eq!(dispatch.operation, "status");
        assert_eq!(dispatch.resource, WALLET_STATUS_RESOURCE);
        assert_eq!(dispatch.required_action, Action::Read);
        assert_eq!(dispatch.request, serde_json::json!({"op": "status"}));
    }

    #[test]
    fn test_bridge_capability_token_encoding_matches_runtime_transport() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_key = signing_key.verifying_key();

        let mut token = CapabilityToken::new(
            "test-capsule".to_string(),
            verifying_key.to_bytes(),
            ResourceId::new("elastos://peer/*"),
            Action::Execute,
            TokenConstraints::default(),
            SecureTimestamp::now(),
            None,
        );
        token.sign(&signing_key);

        let encoded = encode_bridge_capability_token(&token);
        assert!(!encoded.starts_with('{'));

        let decoded = crate::app_grant_id::grant_behind(&encoded).expect("the app's id opens here");
        assert_eq!(token.id(), decoded.id());
        assert_eq!(token.capsule(), decoded.capsule());
        assert_eq!(token.action(), decoded.action());
    }

    #[test]
    fn a_token_unix_expiry_is_on_the_grant_line() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let mut dated = CapabilityToken::new(
            "test-capsule".to_string(),
            verifying_key.to_bytes(),
            ResourceId::new("localhost://Users/self/Pictures/a.png"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::at(1),
            Some(SecureTimestamp::at(10)),
        );
        dated.sign(&signing_key);
        assert_eq!(capability_token_response(&dated)["expires_at_ms"], 10_000);
        // The same line for a program whose Runtime answers over HTTP. That
        // Runtime names the limits. Release 2.0.2 does not: its grant is
        // passed on and handed back unread, so it needs no form of its own.
        let answer = serde_json::json!({"max_uses": 1, "expires_at_ms": 10_000});
        let line = remote_capability_token_response("an-id", &answer);
        assert_eq!(line["max_uses"], 1);
        assert_eq!(line["expires_at_ms"], 10_000);
        let bare = dated.to_base64().unwrap();
        let line = remote_capability_token_response(&bare, &serde_json::json!({}));
        let unread = serde_json::json!({"type": "capability_token", "token": bare});
        assert_eq!(line, unread);
        let mut open = CapabilityToken::new(
            "test-capsule".to_string(),
            verifying_key.to_bytes(),
            ResourceId::new("localhost://Users/self/Pictures/a.png"),
            Action::Read,
            TokenConstraints::default(),
            SecureTimestamp::at(1),
            None,
        );
        open.sign(&signing_key);
        assert!(capability_token_response(&open)
            .get("expires_at_ms")
            .is_none());
    }

    /// `elastos run` and `elastos capsule`: the program asks over HTTP, and the
    /// real routes of this Runtime give it the id of its grant and take only it.
    #[tokio::test]
    async fn a_program_attached_over_http_holds_and_uses_only_the_id_of_its_grant() {
        use elastos_runtime::capability::GrantDuration;
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::api::server::tests::server_config(&dir).await;
        let provider = Arc::new(CapturingProvider::default());
        let registry = Arc::new(ProviderRegistry::new());
        crate::provider_claims::replace_builtin(&registry, "localhost", provider.clone())
            .await
            .unwrap();
        config.provider_registry = Some(registry);
        config.attach_secret = Some("attach-fixture".into());
        let (manager, pending) = (
            config.capability_manager.clone(),
            config.pending_store.clone(),
        );
        let router = crate::api::server::build_router(config).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let attached: serde_json::Value = reqwest::Client::new()
            .post(format!("{url}/api/auth/attach"))
            .json(&serde_json::json!({"secret": "attach-fixture", "scope": "client"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let session = attached["token"].as_str().expect("a client session");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let ceiling = any_action(vec![uri.to_string()]);
        let ask = |request: serde_json::Value| {
            let line = serde_json::json!({"id": 1, "request": request}).to_string();
            let (url, ceiling) = (&url, &ceiling);
            async move { handle_remote_request(&line, url, session, "program", ceiling, None).await }
        };
        let request = serde_json::json!({
            "type": "request_capability", "resource": uri, "action": "read"
        });
        let told = std::cell::OnceCell::new();
        let program = async { told.set(ask(request).await).unwrap() };
        let approve = async {
            loop {
                if let Some(asked) = pending.list_requests().await.pop() {
                    let token = manager.grant(
                        asked.session_id.as_str(),
                        asked.resource.clone(),
                        asked.action,
                        TokenConstraints::new(0, false, None, Some(2)),
                        None,
                    );
                    let id = asked.id.as_str();
                    let given = pending.grant_request(id, token.clone(), GrantDuration::Once);
                    given.await.unwrap();
                    break token;
                }
                assert!(told.get().is_none(), "nobody was asked: {told:?}");
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let ((), token) = tokio::join!(program, approve);
        let granted = told.into_inner().unwrap().unwrap();
        let held = granted["response"]["token"].as_str().expect("the grant");
        assert_eq!(held, encode_bridge_capability_token(&token));
        assert_eq!(granted["response"]["max_uses"], 2, "{granted}");
        let read = |held: String| {
            ask(serde_json::json!({
                "type": "resource_invoke", "uri": uri, "operation": "read",
                "body": {"path": uri}, "token": held,
            }))
        };
        // The same grant as it is: signed, live and this session's own.
        let bare = read(token.to_base64().unwrap()).await;
        assert!(bare.is_err(), "{bare:?}");
        assert!(provider.requests().await.is_empty());
        let answer = read(held.to_string()).await.unwrap();
        assert_eq!(answer["response"]["result"]["status"], "ok", "{answer}");
        assert_eq!(provider.requests().await.len(), 1);
        served.abort();
    }

    /// A command that ends takes back what its own app still asks, and nothing
    /// of another one. The owner can then not say yes to an app that is gone.
    #[tokio::test]
    async fn a_program_that_ends_takes_back_only_its_own_open_questions() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::api::server::tests::server_config(&dir).await;
        config.attach_secret = Some("attach-fixture".into());
        let pending = config.pending_store.clone();
        let router = crate::api::server::build_router(config).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::new();
        let mut asked = Vec::new();
        for _ in 0..2 {
            let attach = client.post(format!("{url}/api/auth/attach"));
            let secret = serde_json::json!({"secret": "attach-fixture", "scope": "client"});
            let attached = attach.json(&secret).send().await.unwrap();
            let attached: serde_json::Value = attached.json().await.unwrap();
            let session = attached["token"].as_str().unwrap().to_string();
            let answer = client
                .post(format!("{url}/api/capability/request"))
                .bearer_auth(&session)
                .json(&serde_json::json!({
                    "resource": "localhost://Local/a.md", "action": "read", "reason": "x"
                }))
                .send()
                .await
                .unwrap();
            let answer: serde_json::Value = answer.json().await.unwrap();
            asked.push((session, answer["request_id"].as_str().unwrap().to_string()));
        }
        assert_eq!(pending.list_pending().await.len(), 2);
        crate::runtime_control::take_back_questions(&url, &asked[0].0)
            .await
            .unwrap();
        let open = pending.list_pending().await;
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id.as_str(), asked[1].1);
        let gone = pending.get_request(&asked[0].1).await.unwrap();
        assert!(gone.is_denied(), "{:?}", gone.status);
        served.abort();
    }

    #[tokio::test]
    async fn handle_remote_request_rejects_non_loopback_api_url() {
        let err = handle_remote_request(
            r#"{"id":1,"request":{"type":"ping"}}"#,
            "https://example.com",
            "client-token",
            "test-capsule",
            &[],
            None,
        )
        .await
        .unwrap_err();

        assert!(err
            .to_string()
            .contains("attached component bridge requires a local runtime API URL"));
    }

    #[tokio::test]
    async fn runtime_info_reports_the_release_version_the_cli_shows() {
        let response = handle_remote_request(
            r#"{"id":3,"request":{"type":"get_runtime_info"}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &[],
            None,
        )
        .await
        .expect("runtime info is answered locally");

        assert_eq!(response["response"]["version"], env!("ELASTOS_VERSION"));
    }

    #[tokio::test]
    async fn handle_remote_request_rejects_raw_runtime_control_api() {
        let response = handle_remote_request(
            r#"{"id":8,"request":{"type":"launch_capsule","cid":"QmExample","config":{}}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &[],
            None,
        )
        .await
        .expect("browser host adapter should reject runtime control before HTTP dispatch");

        assert_eq!(response["id"], 8);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "not_capsule_kernel_abi");
    }

    #[tokio::test]
    async fn handle_remote_request_refuses_non_object_resource_body() {
        let response = handle_remote_request(
            r#"{"id":44,"request":{"type":"resource_invoke","uri":"localhost://Local/SharedByLocalUsersAndBots/Home/a.md","operation":"read","body":["a"]}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &[],
            None,
        )
        .await
        .expect("attached bridge should refuse a non-object body before HTTP dispatch");

        assert_eq!(response["id"], 44);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "invalid_resource_invoke");
    }

    #[tokio::test]
    async fn handle_remote_request_refuses_foreign_object_at_protected_bridge_gate() {
        let response = handle_remote_request(
            r#"{"id":45,"request":{"type":"resource_invoke","uri":"elastos://object/read","operation":"read","token":"tok","body":{"principal_id":"person:local:object-other","uri":"localhost://Users/Users/other/Documents/secret.txt"}}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &["elastos://object/*".to_string().into()],
            Some("person:local:object-owner"),
        )
        .await
        .expect("attached bridge should refuse object before HTTP dispatch");

        assert_eq!(response["id"], 45);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "principal_context_required");
        assert_eq!(
            response["response"]["message"],
            "principal-root storage requires an in-runtime protected storage bridge"
        );
    }

    #[tokio::test]
    async fn attached_bridge_refuses_object_before_http_dispatch() {
        for uri in [
            "elastos://object/read",
            "elastos://object?x",
            "elastos://object#x",
        ] {
            let line = serde_json::json!({
                "id": 46,
                "request": {
                    "type": "resource_invoke", "uri": uri, "operation": "read", "token": "tok",
                    "body": {"principal_id": "person:local:object-owner", "uri": "localhost://Users/Users/owner/Documents/a.md"},
                },
            }).to_string();
            let response = handle_remote_request(
                &line,
                "http://127.0.0.1:12345",
                "client-token",
                "test-capsule",
                &["elastos://object/*".to_string().into()],
                Some("person:local:object-owner"),
            )
            .await
            .unwrap_or_else(|error| panic!("{uri}: {error}"));

            assert_eq!(response["id"], 46);
            assert_eq!(response["response"]["code"], "principal_context_required");
            assert_eq!(
                response["response"]["message"],
                "principal-root storage requires an in-runtime protected storage bridge"
            );
        }
    }

    /// An app that runs for nobody with an identity hears so at once, and does
    /// not wait for an answer that nobody can give. One that runs for a person
    /// asks by the exact name, or not at all.
    #[tokio::test]
    async fn an_app_asks_who_the_person_is_by_name_and_only_a_person() {
        let person = Some("did:key:person".to_string());
        let exact = "a right that is only about the person is asked by its exact name and action";
        let nobody = "this app runs for nobody with a public identity";
        let name = "localhost://people/self/identity".to_string();
        let mut asked = vec![
            (name.clone(), "read", None, nobody),
            (
                "elastos://people/self/identity".into(),
                "read",
                None,
                nobody,
            ),
            (name, "write", person.clone(), exact),
        ];
        let odd = crate::principal_did::odd_spellings();
        asked.extend(odd.into_iter().map(|odd| {
            // A name that no app may write at all is refused as such.
            let spelled = elastos_common::localhost::canonical_resource_name(&odd);
            let reason = spelled.err().unwrap_or(exact);
            (odd, "read", person.clone(), reason)
        }));
        for (resource, action, did, reason) in asked {
            let mut bridge = bridge_context();
            bridge.principal_did = did;
            bridge.manifest_capabilities = any_action(vec![resource.clone()]);
            let line = serde_json::json!({
                "id": 47,
                "request": {"type": "request_capability", "resource": resource, "action": action},
            });
            let pending = bridge.pending_store.clone();
            let answer = handle_request(&line.to_string(), &Some(bridge))
                .await
                .unwrap();
            let why = answer["response"]["message"].as_str().unwrap_or_default();
            // A star over everything also covers people's folders.
            let refused = why == reason || why.contains("localhost user area root");
            assert!(refused, "{action} {resource}: {answer}");
            assert!(pending.list_requests().await.is_empty(), "{resource}");
        }
    }

    /// An agent has an identity of its own, and still cannot ask for a person's:
    /// nobody is asked, so nobody can give it by mistake.
    #[tokio::test]
    async fn an_agent_cannot_ask_who_the_person_is() {
        let names = ["localhost://people/self/identity".to_string()]
            .into_iter()
            .chain(crate::principal_did::odd_spellings());
        for resource in names {
            let mut bridge = bridge_context();
            bridge.principal_id = Some("agent:v2:0123456789abcdef0123456789abcdef".into());
            bridge.principal_did = Some("did:key:agent".into());
            bridge.manifest_capabilities = any_action(vec![resource.clone()]);
            let line = serde_json::json!({
                "id": 48,
                "request": {"type": "request_capability", "resource": resource, "action": "read"},
            });
            let pending = bridge.pending_store.clone();
            let answer = handle_request(&line.to_string(), &Some(bridge))
                .await
                .unwrap();
            let why = answer["response"]["message"].as_str().unwrap_or_default();
            // A star over everything also covers people's folders.
            let spelled = elastos_common::localhost::canonical_resource_name(&resource);
            let own = match crate::principal_did::is_the_question(&resource) {
                true => "an agent knows its own identity and cannot ask for the person's",
                false => "an agent cannot ask for what is only about a person",
            };
            let refused =
                why == spelled.err().unwrap_or(own) || why.contains("localhost user area root");
            assert!(refused, "{resource}: {answer}");
            assert!(pending.list_requests().await.is_empty(), "{resource}");
        }
    }

    #[tokio::test]
    async fn attached_bridge_refuses_dot_spelled_user_area_roots_before_http() {
        let root = "localhost://UsersAI/.";
        for request in [
            serde_json::json!({
                "type": "resource_invoke", "uri": root, "operation": "list",
                "token": "test-token", "body": {},
            }),
            serde_json::json!({
                "type": "resource_invoke",
                "uri": "localhost://Local/SharedByLocalUsersAndBots/Home/harmless",
                "operation": "delete", "token": "test-token",
                "body": {"path": "UsersAI/.", "recursive": true},
            }),
            serde_json::json!({
                "type": "request_capability", "resource": root, "action": "read",
            }),
        ] {
            let line = serde_json::json!({"id": 45, "request": request}).to_string();
            let response = handle_remote_request(
                &line,
                "http://127.0.0.1:12345",
                "client-token",
                "test-capsule",
                &["localhost://UsersAI".to_string().into()],
                Some("person:local:active"),
            )
            .await
            .expect("attached bridge should reject before HTTP dispatch");
            assert_eq!(response["response"]["type"], "error");
            assert_eq!(
                response["response"]["message"],
                "Capsules cannot access a localhost user area root"
            );
        }
    }

    #[tokio::test]
    async fn handle_remote_request_denies_users_self_before_runtime_prompt() {
        let response = handle_remote_request(
            r#"{"id":12,"request":{"type":"request_capability","resource":"localhost://Users/self/Documents/*","action":"read"}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &[],
            None,
        )
        .await
        .expect("attached component bridge should reject before runtime dispatch");

        assert_eq!(response["id"], 12);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "principal_context_required");
    }

    #[tokio::test]
    async fn handle_remote_request_enforces_manifest_bound_before_provider_proxy() {
        let response = handle_remote_request(
            r#"{"id":15,"request":{"type":"resource_invoke","uri":"localhost://Local/SharedByLocalUsersAndBots/Home/denied/a.md","operation":"read","token":"tok","body":{}}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &any_action(vec![
                "localhost://Local/SharedByLocalUsersAndBots/Home/allowed/*".to_string(),
            ]),
            None,
        )
        .await
        .expect("attached bridge should reject before provider proxy dispatch");

        assert_eq!(response["id"], 15);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "manifest_capability_denied");
        // A manifest without asks is refused in the words it always was:
        // the resource, and no action. The lab's conformance tests and any
        // capsule that matches on the sentence depend on it.
        assert_eq!(
            response["response"]["message"],
            "capsule manifest does not declare authority for \
             localhost://Local/SharedByLocalUsersAndBots/Home/denied/a.md"
        );
    }

    /// The attached bridge (a component run from the command line against a
    /// running Runtime) holds a manifest's asks the same way, before it
    /// sends anything. With one ask, read on a folder: a write there, and a
    /// request to be granted the write, are each refused by the ceiling; the
    /// request's action is written in upper case, and is judged as the
    /// Runtime will read it. A listener the test owns stands in for the
    /// Runtime: a refusal sends it nothing, and each control is received by
    /// it, once, at the route it belongs to. The controls are the read
    /// under the same ask (the request for it again in upper case), and
    /// the same write under a ceiling that names no action.
    #[tokio::test]
    async fn the_attached_bridge_holds_a_capsule_with_asks_to_their_actions() {
        let folder = "localhost://Local/SharedByLocalUsersAndBots/Home/allowed";
        let read_only = vec![AuthorityBound {
            resource: format!("{folder}/*"),
            actions: Some(vec![elastos_common::AskAction::Read]),
        }];
        let any = any_action(vec![format!("{folder}/*")]);
        let invoke = |operation: &str| {
            format!(
                r#"{{"id":15,"request":{{"type":"resource_invoke","uri":"{folder}/a.md","operation":"{operation}","token":"held","body":{{"content":[1],"append":false}}}}}}"#
            )
        };
        let request = |action: &str| {
            format!(
                r#"{{"id":16,"request":{{"type":"request_capability","resource":"{folder}/a.md","action":"{action}"}}}}"#
            )
        };
        // A listener this test owns stands in for the Runtime. It keeps the
        // request line of everything it is sent and answers each with an
        // error, so what reached it is counted and nothing is acted on.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = received.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut first = String::new();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut first).is_ok() {
                    seen.lock().unwrap().push(first.trim().to_string());
                }
                let refuse = "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                let _ = stream.write_all(refuse.as_bytes());
            }
        });
        let answer = |line: String, ceiling: Vec<AuthorityBound>| {
            let address = address.clone();
            async move {
                let capsule = "test-capsule";
                handle_remote_request(&line, &address, "client-token", capsule, &ceiling, None)
                    .await
            }
        };
        let reached = || received.lock().unwrap().clone();
        let by_the_ceiling = |answer: &Result<serde_json::Value>| {
            let code = answer
                .as_ref()
                .ok()
                .map(|it| it["response"]["code"].clone());
            code == Some(serde_json::json!("manifest_capability_denied"))
        };

        for line in [invoke("write"), request("WRITE")] {
            let refused = answer(line.clone(), read_only.clone()).await;
            assert!(by_the_ceiling(&refused), "{line}: {refused:?}");
            let message = refused.unwrap()["response"]["message"].to_string();
            assert!(
                message.contains(&format!("to write {folder}/a.md")),
                "{message}"
            );
        }
        assert_eq!(reached(), Vec::<String>::new(), "a refusal sends nothing");
        // Each control passes every check made before anything is sent: the
        // listener receives exactly one request for it, an invoke at the
        // provider route and a request at the capability route.
        let controls = [
            (invoke("read"), read_only.clone(), "/api/provider/"),
            (
                request("READ"),
                read_only.clone(),
                "/api/capability/request",
            ),
            (invoke("write"), any.clone(), "/api/provider/"),
            (request("WRITE"), any, "/api/capability/request"),
        ];
        for (sent, (line, ceiling, route)) in controls.into_iter().enumerate() {
            let went_on = answer(line.clone(), ceiling).await;
            assert!(!by_the_ceiling(&went_on), "{line}: {went_on:?}");
            let reached = reached();
            assert_eq!(reached.len(), sent + 1, "{line}: {reached:?}");
            let request_line = &reached[sent];
            assert!(
                request_line.starts_with("POST ") && request_line.contains(route),
                "{line}: {request_line}"
            );
        }
    }

    #[tokio::test]
    async fn attached_bridge_wallet_contract_fails_before_http_dispatch() {
        let response = handle_remote_request(
            r#"{"id":16,"request":{"type":"resource_invoke","uri":"elastos://wallet/meta/status","operation":"wallet_contract","token":"caller-token","body":{"principal_id":"caller-selected-principal","request":{"operation":{"kind":"list_accounts"}}}}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &any_action(vec!["elastos://wallet/*".to_string()]),
            None,
        )
        .await
        .expect("attached bridge should reject raw Wallet Bus dispatch before HTTP");

        assert_eq!(response["id"], 16);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "invalid_resource_invoke");
    }

    /// Whoever asks for a blockchain name or a name of other people under
    /// `localhost://` is told what to write, for a request and for a call.
    #[tokio::test]
    async fn ns1_a_blockchain_name_under_localhost_is_told_to_use_elastos() {
        let mut ctx = launched(&bridge_context(), "guest", &[]);
        for name in [
            "localhost://chain/esc/balance",
            "localhost://peer/list",
            "localhost://content/fetch",
            "localhost://messaging/inbox/send",
        ] {
            ctx.manifest_capabilities = any_action(vec![name.to_string()]);
            for line in [
                launch_request(name, "read"),
                launch_read(name, "none", serde_json::json!({})),
            ] {
                let local = handle_request(&line, &Some(ctx.clone())).await.unwrap();
                assert_eq!(
                    local["response"]["message"],
                    "a name for a blockchain, published content or other people uses \
                     elastos://, not localhost://",
                    "{line}: {local}"
                );
                assert!(ctx.pending_store.list_requests().await.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn ns1_bridges_refuse_reserved_aliases_before_pending_or_http() {
        let mut ctx = launched(&bridge_context(), "guest", &[]);
        // A regression that starts an approval wait returns cancelled immediately.
        let stop = Arc::new(ActivationStopFlag::default());
        stop.requested.store(true, Ordering::Release);
        ctx.stop = Some(stop.clone());
        for (name, code) in [
            ("localhost://./launch/content/*", "not_found"),
            ("elastos:///launch/content/*", "not_found"),
            ("localhost:///wallet/account/list", "generic_wallet_denied"),
            ("elastos://./Wallet#status", "generic_wallet_denied"),
            ("localhost:///browser/internet", "denied"),
            ("elastos://browser/./internet", "denied"),
            ("localhost://chat/app/*", "denied"),
            ("localhost://chat/*", "denied"),
        ] {
            ctx.manifest_capabilities = any_action(vec![name.to_string()]);
            let line = launch_request(name, "read");
            let local = handle_request(&line, &Some(ctx.clone())).await.unwrap();
            assert_eq!(local["response"]["code"], code, "{name}: {local}");
            assert!(ctx.pending_store.list_requests().await.is_empty());
            assert!(!stop.cancelled.load(Ordering::Acquire));
            let remote = handle_remote_request(
                &line,
                "http://127.0.0.1:9",
                "client",
                "guest",
                &ctx.manifest_capabilities,
                None,
            )
            .await
            .unwrap();
            assert_eq!(remote["response"], local["response"], "{name}");
        }
    }

    #[tokio::test]
    async fn attached_bridge_rejects_wallet_capability_before_http_dispatch() {
        let response = handle_remote_request(
            r#"{"id":17,"request":{"type":"request_capability","resource":"elastos://wallet/account/list","action":"read"}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &any_action(vec!["elastos://wallet/*".to_string()]),
            None,
        )
        .await
        .expect("attached bridge should reject Wallet authority before HTTP");

        assert_eq!(response["id"], 17);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "generic_wallet_denied");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handle_remote_request_rejects_users_root_storage_without_protected_bridge() {
        let principal_id = "person:local:active";
        let temp = stored_human_dir(principal_id);
        let object_uri = format!(
            "{}/Documents/a.md",
            crate::auth::principal_localhost_root(principal_id)
        );
        let response = handle_remote_request_with_audit_dir(
            r#"{"id":13,"request":{"type":"resource_invoke","uri":"localhost://Users/self/Documents/a.md","operation":"read","token":"tok","body":{}}}"#,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &any_action(vec![object_uri]),
            Some(principal_id),
            Some(temp.path()),
        )
        .await
        .expect("attached bridge should reject before provider dispatch");

        assert_eq!(response["id"], 13);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "principal_context_required");
        assert!(response["response"]["message"]
            .as_str()
            .unwrap()
            .contains("protected storage bridge"));
    }

    /// F4.3 (r3/r4, options §2.2): direct drive of the attached bridge entry,
    /// not a real attached launch. A real launch needs a live operator
    /// Runtime and a staged component capsule (costed in the facts); that
    /// form of the test remains an open question. With the `None` that
    /// route 4's CLI entrances pass, a Users/self resource_invoke is refused
    /// before dispatch as `invalid_resource_invoke`; with `Some(person)` the
    /// protected-bridge refusal names the principal context. Neither reads nor
    /// writes real data placed under the person's root.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_attached_bridge_serves_no_principal_root() {
        let principal_id = "person:local:active";
        let temp = stored_human_dir(principal_id);
        let object_uri = format!(
            "{}/Documents/a.md",
            crate::auth::principal_localhost_root(principal_id)
        );
        let disk = rooted_localhost_fs_path(temp.path(), &object_uri).unwrap();
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::fs::write(&disk, b"person's real data").unwrap();
        let line = r#"{"id":13,"request":{"type":"resource_invoke","uri":"localhost://Users/self/Documents/a.md","operation":"read","token":"tok","body":{}}}"#;
        let capabilities = any_action(vec![object_uri]);
        let without_principal = handle_remote_request_with_audit_dir(
            line,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &capabilities,
            None,
            Some(temp.path()),
        )
        .await
        .unwrap();
        assert_eq!(without_principal["id"], 13);
        assert_eq!(without_principal["response"]["type"], "error");
        assert_eq!(
            without_principal["response"]["code"],
            "invalid_resource_invoke"
        );
        assert_eq!(
            without_principal["response"]["message"],
            "localhost://Users/self requires a principal-scoped launch context"
        );

        let with_principal = handle_remote_request_with_audit_dir(
            line,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &capabilities,
            Some(principal_id),
            Some(temp.path()),
        )
        .await
        // A dispatch error folds into the response so the code assertion, not
        // an unwrap, is the row's observable failure.
        .unwrap_or_else(|err| serde_json::json!({"dispatch_error": format!("{err:#}")}));
        assert_eq!(
            with_principal["response"]["code"], "principal_context_required",
            "{with_principal}"
        );
        assert_eq!(
            with_principal["response"]["message"],
            "principal-root storage requires an in-runtime protected storage bridge"
        );

        assert_eq!(
            std::fs::read(&disk).unwrap(),
            b"person's real data",
            "the person's file is not written"
        );
        for response in [&without_principal, &with_principal] {
            assert!(
                !response.to_string().contains("person's real data"),
                "nothing from the person's root is returned: {response}"
            );
        }
    }
    #[cfg(unix)]
    /// S5-rem-f43-agent-id (route 4 fence): the
    /// same direct drive of the attached bridge entry as F4.3, run once with a
    /// stored agent's id. An agent's own root area takes the protected path, so
    /// the request is refused by name; neither the agent's root nor the
    /// location the id rule points at under `Users` is read, written or
    /// returned. F4.3 keeps the `None` case: it is refused before a principal
    /// is looked at, so an agent id adds nothing to it.
    #[tokio::test]
    async fn an_attached_bridge_serves_no_agent_root() {
        let agent_id = crate::auth::valid_agent::ID;
        // The id rule points at the same digest under `Users`; an agent's
        // stored record points at its minted `UsersAI` root instead.
        assert_eq!(
            crate::auth::principal_localhost_root(agent_id),
            crate::auth::valid_agent::USERS_ROOT
        );
        let temp = tempfile::tempdir().unwrap();
        let record = crate::auth::valid_agent::plant(temp.path());
        assert_eq!(record.kind, crate::auth::PrincipalKind::Agent);
        assert_eq!(record.localhost_root, crate::auth::valid_agent::ROOT);
        let agent_uri = format!("{}/Documents/a.md", crate::auth::valid_agent::ROOT);
        let id_rule_uri = format!("{}/Documents/a.md", crate::auth::valid_agent::USERS_ROOT);
        let disk = rooted_localhost_fs_path(temp.path(), &agent_uri).unwrap();
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::fs::write(&disk, b"agent's real data").unwrap();
        let id_rule_disk = rooted_localhost_fs_path(temp.path(), &id_rule_uri).unwrap();
        std::fs::create_dir_all(id_rule_disk.parent().unwrap()).unwrap();
        std::fs::write(&id_rule_disk, b"id-rule real data").unwrap();
        let line = r#"{"id":14,"request":{"type":"resource_invoke","uri":"localhost://UsersAI/self/Documents/a.md","operation":"read","token":"tok","body":{}}}"#;
        let capabilities = any_action(vec![agent_uri]);
        let response = handle_remote_request_with_audit_dir(
            line,
            "http://127.0.0.1:12345",
            "client-token",
            "test-capsule",
            &capabilities,
            Some(agent_id),
            Some(temp.path()),
        )
        .await
        // A dispatch error folds into the response so the code assertion, not
        // an unwrap, is the row's observable failure.
        .unwrap_or_else(|err| serde_json::json!({"dispatch_error": format!("{err:#}")}));
        assert_eq!(
            response["response"]["code"], "principal_context_required",
            "{response}"
        );
        assert_eq!(
            response["response"]["message"],
            "principal-root storage requires an in-runtime protected storage bridge"
        );

        assert_eq!(
            std::fs::read(&disk).unwrap(),
            b"agent's real data",
            "the agent's file is not written"
        );
        assert_eq!(
            std::fs::read(&id_rule_disk).unwrap(),
            b"id-rule real data",
            "the file at the id rule's location is not written"
        );
        for bytes in [b"agent's real data", b"id-rule real data"] {
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(
                !response.to_string().contains(text),
                "nothing from either location is returned: {response}"
            );
        }
    }

    #[tokio::test]
    async fn handle_request_rejects_raw_runtime_control_api() {
        let response = handle_request(
            r#"{"id":7,"request":{"type":"launch_capsule","cid":"QmExample","config":{}}}"#,
            &None,
        )
        .await
        .expect("bridge should produce a fail-closed response");

        assert_eq!(response["id"], 7);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "not_capsule_kernel_abi");
    }

    #[cfg(unix)]
    async fn socket_reply(input: &[u8], eof: bool, idle: bool) -> Option<serde_json::Value> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::time::{pause, resume, timeout};
        let (socket, guest) = tokio::net::UnixStream::pair().unwrap();
        let (reader, mut writer) = socket.into_split();
        let mut lines = BufReader::new(reader).lines();
        let exchange = async {
            if idle {
                for id in [1, 2] {
                    let ping = format!("{{\"id\":{id},\"request\":{{\"type\":\"ping\"}}}}\n");
                    let sent = writer.write_all(ping.as_bytes()).await;
                    assert!(sent.is_ok(), "guest disconnected before ping {id}");
                    let line = lines.next_line().await.unwrap().unwrap();
                    let pong: serde_json::Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(pong["id"], id);
                    assert_eq!(pong["response"]["type"], "pong");
                    if id == 1 {
                        pause();
                        tokio::time::sleep(Duration::from_secs(11)).await;
                        resume();
                    }
                }
            }
            let start = Instant::now();
            writer.write_all(input).await.unwrap();
            if eof {
                writer.shutdown().await.unwrap();
            }
            let reply = lines.next_line().await.unwrap();
            if idle {
                assert!(start.elapsed() >= Duration::from_secs(10));
            }
            assert_eq!(lines.next_line().await.unwrap(), None);
            reply.map(|line| serde_json::from_str(&line).unwrap())
        };
        // 11 s idle + 10 s for the started frame + 3 s I/O. Other cases only need I/O.
        let limit = Duration::from_secs(if idle { 24 } else { 3 });
        let session = futures_util::future::join(exchange, serve_resource_connection(guest, None));
        let result = timeout(limit, session).await;
        result.expect("bridge waited for a newline").0
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u05_socket_stops_on_invalid_utf8() {
        let input = b"\xff\n{\"id\":1,\"request\":{\"type\":\"ping\"}}\n";
        assert_eq!(socket_reply(input, true, false).await, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u05_socket_keeps_idle_guest() {
        let reply = socket_reply(b"{", false, true).await.unwrap();
        assert_eq!(reply["response"]["code"], "request_timeout");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u05_socket_refuses_without_newline() {
        let input = vec![b'x'; MAX_RESOURCE_FRAME_BYTES + 1];
        let reply = socket_reply(&input, false, false).await.unwrap();
        assert_eq!(reply["response"]["code"], "request_too_large");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u05_socket_refuses_partial_request() {
        let ping = br#"{"id":3,"request":{"type":"ping"}}"#;
        let reply = socket_reply(ping, true, false).await.unwrap();
        assert_eq!(reply["response"]["code"], "incomplete_request");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u05_socket_accepts_exact_limit() {
        let mut ping = br#"{"id":7,"request":{"type":"ping"}}"#.to_vec();
        ping.resize(MAX_RESOURCE_FRAME_BYTES - 1, b' ');
        ping.push(b'\n');
        let reply = socket_reply(&ping, true, false).await.unwrap();
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["response"]["type"], "pong");
    }

    #[tokio::test]
    async fn handle_request_rejects_oversized_frame_before_json_parse() {
        let line = "x".repeat(MAX_RESOURCE_FRAME_BYTES + 1);
        let response = handle_request(&line, &None)
            .await
            .expect("oversized bridge frame should produce a structured error");

        assert_eq!(response["id"], 0);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "request_too_large");
    }

    #[tokio::test]
    async fn handle_remote_request_rejects_oversized_frame_before_http_setup() {
        let line = "x".repeat(MAX_RESOURCE_FRAME_BYTES + 1);
        let response = handle_remote_request(
            &line,
            "https://example.com",
            "client-token",
            "test-capsule",
            &[],
            None,
        )
        .await
        .expect("oversized attached bridge frame should produce a structured error");

        assert_eq!(response["id"], 0);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "request_too_large");
    }

    #[cfg(unix)]
    #[test]
    fn serialize_bridge_response_replaces_oversized_response() {
        let response = serde_json::json!({
            "id": 44,
            "response": {
                "type": "resource_result",
                "result": {
                    "content": "x".repeat(MAX_RESOURCE_FRAME_BYTES)
                }
            }
        });

        let bytes = serialize_bridge_response(response);
        assert!(bytes.len() <= MAX_RESOURCE_FRAME_BYTES);
        let decoded: serde_json::Value =
            serde_json::from_slice(bytes.strip_suffix(b"\n").unwrap()).unwrap();
        assert_eq!(decoded["id"], 44);
        assert_eq!(decoded["response"]["type"], "error");
        assert_eq!(decoded["response"]["code"], "response_too_large");
    }

    /// The one name of Sharing is granted at once to that app of Home's own
    /// release. Any other app is refused before anybody is asked, also with a
    /// manifest and a pattern that would cover the name.
    #[tokio::test]
    async fn only_homes_own_sharing_app_gets_its_name() {
        let own = |app: Option<&str>| {
            let mut ctx = bridge_context();
            let names = [
                "localhost://services/*",
                "localhost://system/*",
                "localhost://*",
            ];
            ctx.manifest_capabilities = names
                .into_iter()
                .map(|resource| AuthorityBound {
                    resource: resource.into(),
                    actions: None,
                })
                .collect();
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                release_app: app.map(str::to_owned),
                ..Default::default()
            }));
            ctx
        };
        let ask = async |ctx: &BridgeContext, resource: &str, action: &str| {
            let line = serde_json::json!({"id": 1, "request": {
                "type": "request_capability", "resource": resource, "action": action}});
            let answer = handle_request(&line.to_string(), &Some(ctx.clone())).await;
            answer.unwrap()["response"].clone()
        };
        let sharing = own(Some("services"));
        for action in ["read", "write"] {
            for name in ["localhost://services/offers", "elastos://services/offers"] {
                let answer = ask(&sharing, name, action).await;
                assert_eq!(answer["type"], "capability_token", "{name}: {answer}");
            }
        }
        for (ctx, resource, action) in [
            (&sharing, "localhost://services/*", "read"),
            (&sharing, "localhost://services/offers", "admin"),
            (
                &own(Some("documents")),
                "localhost://services/offers",
                "read",
            ),
            (&own(None), "localhost://services/offers", "read"),
            (&own(None), "localhost://services/offers", "write"),
            (&own(None), "localhost://services/*", "write"),
        ] {
            let answer = ask(ctx, resource, action).await;
            assert_eq!(answer["code"], "denied", "{resource}: {answer}");
            assert!(ctx.pending_store.list_pending().await.is_empty());
        }

        // System has both names, and Sharing does not have System's.
        let system = own(Some("system"));
        for name in ["localhost://system/home", "localhost://services/offers"] {
            for action in ["read", "write"] {
                let answer = ask(&system, name, action).await;
                assert_eq!(answer["type"], "capability_token", "{name}: {answer}");
            }
        }
        for (ctx, resource, action) in [
            (&sharing, "localhost://system/home", "read"),
            (&system, "localhost://system/home", "admin"),
            (&system, "localhost://system/*", "read"),
            (&own(Some("library")), "localhost://system/home", "write"),
            (&own(None), "localhost://system/home", "read"),
            (&own(None), "localhost://system/*", "write"),
        ] {
            let answer = ask(ctx, resource, action).await;
            assert_eq!(answer["code"], "denied", "{resource}: {answer}");
            assert!(ctx.pending_store.list_pending().await.is_empty());
        }

        // Without Home on the other side there is nobody who could answer.
        let answer = ask(&sharing, "localhost://services/offers", "read").await;
        let call = |ctx: &BridgeContext, uri: &str| {
            let line = serde_json::json!({"id": 2, "request": {"type": "resource_invoke",
                "uri": uri, "operation": "list", "token": answer["token"], "body": {}}});
            let ctx = Some(ctx.clone());
            async move { handle_request(&line.to_string(), &ctx).await.unwrap()["response"].clone() }
        };
        let said = call(&sharing, "localhost://services/offers").await;
        let expected = if cfg!(unix) { "unavailable" } else { "denied" };
        assert_eq!(said["result"]["code"], expected, "{said}");
        let said = call(&sharing, "localhost://services/other").await;
        assert_eq!(said["type"], "error", "{said}");
    }

    /// Home's settings are what a person opens System for. Any other app that
    /// asks for them waits for the person, also with the name of a Home app.
    #[tokio::test]
    async fn only_system_gets_the_settings_of_home_without_a_card() {
        let settings = "elastos://home/settings";
        for (app, action, at_once) in [
            (Some("system"), "read", true),
            (Some("system"), "write", true),
            (Some("services"), "write", false),
            (Some("library"), "read", false),
            (None, "read", false),
            (None, "write", false),
        ] {
            let mut ctx = bridge_context();
            ctx.manifest_capabilities = vec![AuthorityBound {
                resource: settings.into(),
                actions: None,
            }];
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                release_app: app.map(str::to_owned),
                ..Default::default()
            }));
            let line = serde_json::json!({"id": 1, "request": {
                "type": "request_capability", "resource": settings, "action": action}});
            let bridge = Some(ctx.clone());
            let line = line.to_string();
            let card = async {
                while ctx.pending_store.list_pending().await.is_empty() {
                    tokio::task::yield_now().await;
                }
            };
            // The person takes their time, so a card is there before an answer.
            let given = tokio::select! {
                answer = handle_request(&line, &bridge) => {
                    let answer = answer.unwrap()["response"].clone();
                    assert_eq!(answer["type"], "capability_token", "{app:?} {action}: {answer}");
                    true
                }
                () = card => false,
            };
            assert_eq!(given, at_once, "{app:?} {action}");
        }
    }

    /// Home's own Inbox has its service at once. Every other app is asked about,
    /// whatever its name is, and a pattern gives nobody a service.
    #[tokio::test]
    async fn only_homes_own_inbox_gets_its_service_without_a_question() {
        let of = |app: Option<&str>| {
            let mut ctx = bridge_context();
            let named = ["elastos://home/inbox", "elastos://home/library"];
            ctx.manifest_capabilities = any_action(named.map(String::from).to_vec());
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                release_app: app.map(str::to_owned),
                ..Default::default()
            }));
            ctx
        };
        let ask = |ctx: &BridgeContext, resource: &str, action: &str| {
            let line = serde_json::json!({"id": 1, "request": {
                "type": "request_capability", "resource": resource, "action": action}});
            let ctx = Some(ctx.clone());
            async move { handle_request(&line.to_string(), &ctx).await.unwrap()["response"].clone() }
        };
        let inbox = of(Some("inbox"));
        for action in ["read", "write"] {
            let answer = ask(&inbox, "elastos://home/inbox", action).await;
            assert_eq!(answer["type"], "capability_token", "{action}: {answer}");
        }
        assert!(inbox.pending_store.list_pending().await.is_empty());
        for (ctx, resource) in [
            (&inbox, "elastos://home/library"),
            (&of(Some("library")), "elastos://home/inbox"),
            // An app that somebody published, also when it is called inbox.
            (&of(None), "elastos://home/inbox"),
        ] {
            let asked = ask(ctx, resource, "read");
            tokio::pin!(asked);
            tokio::select! {
                answer = &mut asked => panic!("{resource}: {answer}"),
                () = async {
                    while ctx.pending_store.list_pending().await.is_empty() {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
        }
        let pattern = ask(&inbox, "elastos://home/*", "read").await;
        assert_eq!(pattern["type"], "error", "{pattern}");
    }

    /// Home's own Assistant has the conversations at once, as its page had. Every
    /// other app that names them waits for the person's answer.
    #[tokio::test]
    async fn only_homes_own_assistant_gets_the_conversations_without_a_question() {
        const RECORD: &str = crate::provider_resource::ASSISTANT_WORKSPACE;
        let of = |app: Option<&str>| {
            let mut ctx = bridge_context();
            let named = [RECORD, "elastos://home/library"].map(String::from);
            ctx.manifest_capabilities = any_action(named.to_vec());
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                release_app: app.map(str::to_owned),
                ..Default::default()
            }));
            ctx
        };
        let ask = |ctx: &BridgeContext, resource: &str, action: &str| {
            let line = serde_json::json!({"id": 1, "request": {
                "type": "request_capability", "resource": resource, "action": action}});
            let ctx = Some(ctx.clone());
            async move { handle_request(&line.to_string(), &ctx).await.unwrap()["response"].clone() }
        };
        let own = of(Some("assistant"));
        for action in ["read", "write"] {
            let answer = ask(&own, RECORD, action).await;
            assert_eq!(answer["type"], "capability_token", "{action}: {answer}");
        }
        assert!(own.pending_store.list_pending().await.is_empty());
        for (ctx, resource) in [
            (&own, "elastos://home/library"),
            (&of(Some("library")), RECORD),
            // An app that somebody published, also when it is called assistant.
            (&of(None), RECORD),
        ] {
            let asked = ask(ctx, resource, "read");
            tokio::pin!(asked);
            tokio::select! {
                answer = &mut asked => panic!("{resource}: {answer}"),
                () = async {
                    while ctx.pending_store.list_pending().await.is_empty() {
                        tokio::task::yield_now().await;
                    }
                } => {}
            }
        }
    }

    #[tokio::test]
    async fn handle_request_rejects_old_provider_call_shape() {
        let response = handle_request(
            r#"{"id":10,"request":{"type":"provider_call","scheme":"did","op":"get_did","body":{},"token":"tok"}}"#,
            &None,
        )
        .await
        .expect("bridge should reject old provider-call ABI");

        assert_eq!(response["id"], 10);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "not_capsule_kernel_abi");
    }

    #[tokio::test]
    async fn bridge_request_at_capacity_retires_dead_grants_and_is_admitted() {
        use elastos_runtime::capability::pending::{GrantDuration, Settler};
        use elastos_runtime::capability::pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS};
        use elastos_runtime::capability::TokenConstraints;
        let mut ctx = bridge_context();
        ctx.principal_did = Some("did:key:person".into());
        let (store, manager) = (ctx.pending_store.clone(), ctx.capability_manager.clone());
        let resource = ResourceId::new("localhost://Local/SharedByLocalUsersAndBots/Home/a.txt");
        for n in 0..MAX_PENDING_REQUESTS {
            let session = format!("spent-{}", n / MAX_PENDING_PER_SESSION);
            let id = elastos_runtime::session::SessionId::from_string(session.clone());
            let request = store
                .create_request(id, resource.clone(), Action::Read)
                .await;
            let once = TokenConstraints::new(0, false, None, Some(1));
            let token = manager.grant(&session, resource.clone(), Action::Read, once, None);
            let duration = GrantDuration::Session;
            store
                .grant_request(request.id.as_str(), token.clone(), duration)
                .await
                .unwrap();
            let used = manager.validate(&token, &session, Action::Read, &resource, None);
            used.await.expect("the once grant is used");
        }
        let newest = store
            .list_requests()
            .await
            .iter()
            .map(|r| r.requested_at.unix_secs)
            .max();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while elastos_common::SecureTimestamp::now().unix_secs <= newest.unwrap() {
            assert!(
                std::time::Instant::now() < deadline,
                "the clock passed the newest second"
            );
            tokio::task::yield_now().await;
        }
        let line = r#"{"id":13,"request":{"type":"request_capability","resource":"localhost://Local/SharedByLocalUsersAndBots/Home/a.txt","action":"read"}}"#;
        let task = tokio::spawn(async move { handle_request(line, &Some(ctx)).await });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let admitted = loop {
            if let Some(request) = store.list_pending().await.first() {
                break Some(request.id.to_string());
            }
            if task.is_finished() || std::time::Instant::now() >= deadline {
                break None;
            }
            tokio::task::yield_now().await;
        };
        let admitted = admitted.expect("the bridge admits a request once dead grants are retired");
        let row = store.get_request(&admitted).await.unwrap();
        assert_eq!(row.principal_did.as_deref(), Some("did:key:person"));
        store
            .deny_request_by(&admitted, "test done", Settler::Shell)
            .await
            .unwrap();
        let response = task.await.unwrap().expect("the bridge answers");
        assert_eq!(response["response"]["message"], "test done");
    }

    #[tokio::test]
    async fn numbered_exit_refuses_invoke_and_capability_before_dispatch() {
        let ctx = Some(bridge_context());
        for scheme in ["exit:01-02", "EXIT:01-02"] {
            let uri = format!("elastos://{scheme}/open_stream");
            for (kind, expected) in [
                ("resource_invoke", "invalid_resource_invoke"),
                ("request_capability", "system_backend_denied"),
            ] {
                let line = serde_json::json!({"id":8,"request":{"type":kind,"uri":uri,
                    "resource":uri,"operation":"open_stream","action":"execute"}})
                .to_string();
                let reply = tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    handle_request(&line, &ctx),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(reply["response"]["code"], expected, "{reply}");
                assert!(reply["response"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("system backends"));
            }
        }
    }

    #[tokio::test]
    async fn handle_request_denies_system_backend_capability_before_pending() {
        let ctx = bridge_context();
        let pending_store = ctx.pending_store.clone();
        let response = handle_request(
            r#"{"id":8,"request":{"type":"request_capability","resource":"elastos://ipfs-provider/add","action":"write"}}"#,
            &Some(ctx),
        )
        .await
        .expect("bridge should fail closed before creating a pending request");

        assert_eq!(response["id"], 8);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "system_backend_denied");
        assert!(
            pending_store.list_pending().await.is_empty(),
            "system backend denials must not create approval prompts"
        );
    }

    #[tokio::test]
    async fn handle_request_denies_unsupported_capability_scheme_before_pending() {
        let ctx = bridge_context();
        let pending_store = ctx.pending_store.clone();
        let response = handle_request(
            r#"{"id":9,"request":{"type":"request_capability","resource":"https://example.com/raw","action":"read"}}"#,
            &Some(ctx),
        )
        .await
        .expect("bridge should fail closed before creating a pending request");

        assert_eq!(response["id"], 9);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "unsupported_resource");
        assert!(
            pending_store.list_pending().await.is_empty(),
            "unsupported resource denials must not create approval prompts"
        );
    }

    #[tokio::test]
    async fn handle_request_denies_users_self_without_principal_before_pending() {
        let ctx = bridge_context();
        let pending_store = ctx.pending_store.clone();
        let response = handle_request(
            r#"{"id":11,"request":{"type":"request_capability","resource":"localhost://Users/self/Documents/*","action":"read"}}"#,
            &Some(ctx),
        )
        .await
        .expect("bridge should require principal context before creating a pending request");

        assert_eq!(response["id"], 11);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "principal_context_required");
        assert!(
            pending_store.list_pending().await.is_empty(),
            "principal-context denials must not create approval prompts"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handle_request_denies_foreign_user_root_before_pending() {
        let mut ctx = bridge_context();
        ctx.principal_id = Some("person:local:active".to_string());
        let temp = stored_human_dir("person:local:active");
        ctx.data_dir = Some(temp.path().to_path_buf());
        let pending_store = ctx.pending_store.clone();
        let foreign_root = crate::auth::principal_localhost_root("person:local:foreign");
        let response = handle_request(
            &format!(
                r#"{{"id":12,"request":{{"type":"request_capability","resource":"{foreign_root}/Documents/*","action":"read"}}}}"#
            ),
            &Some(ctx),
        )
        .await
        .expect("bridge should reject foreign principal roots before creating a pending request");

        assert_eq!(response["id"], 12);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "principal_context_required");
        assert_eq!(
            response["response"]["message"],
            "localhost://Users roots must use Users/self or the active principal root"
        );
        assert!(
            pending_store.list_pending().await.is_empty(),
            "foreign-root denials must not create approval prompts"
        );
    }

    /// A manifest's asks at the bridge itself, with one ask: read on one
    /// object. A write to it is refused by the ceiling, although the capsule
    /// holds a write token for it, and nothing is written. A request to be
    /// granted the write is refused before any prompt is made. A request for
    /// the read is inside the ask and is put to the shell like any other:
    /// the ask itself grants nothing, and when the shell says no the answer
    /// is that no. The control is the same ask with write listed: the same
    /// write goes through.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_bridge_holds_a_capsule_with_asks_to_their_actions() {
        use elastos_common::AskAction;
        use elastos_runtime::capability::pending::Settler;
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:active";
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        let alias = "localhost://Users/self/.AppData/LocalHost/Chat/state.json";
        let object_uri = format!(
            "{}/.AppData/LocalHost/Chat/state.json",
            protection.localhost_root
        );
        let asking = |actions: Vec<AskAction>| {
            vec![AuthorityBound {
                resource: object_uri.clone(),
                actions: Some(actions),
            }]
        };
        let write_line = |ctx: &BridgeContext| {
            serde_json::json!({
                "id": 21,
                "request": {
                    "type": "resource_invoke", "uri": alias, "operation": "write",
                    "token": bridge_token(ctx, &object_uri, Action::Write),
                    "body": {"content": b"chat state".to_vec(), "append": false}
                }
            })
            .to_string()
        };
        let stored = rooted_localhost_fs_path(temp.path(), &object_uri).unwrap();

        ctx.manifest_capabilities = asking(vec![AskAction::Read]);
        let refused = handle_request(&write_line(&ctx), &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        assert_eq!(refused["response"]["code"], "manifest_capability_denied");
        assert_eq!(
            refused["response"]["message"],
            format!("capsule manifest does not declare authority to write {object_uri}")
        );
        assert!(!stored.exists(), "nothing was written");

        let request = |action: &str| {
            format!(
                r#"{{"id":31,"request":{{"type":"request_capability","resource":"{alias}","action":"{action}"}}}}"#
            )
        };
        let store = ctx.pending_store.clone();
        let refused = handle_request(&request("write"), &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        assert_eq!(refused["response"]["code"], "manifest_capability_denied");
        assert_eq!(
            refused["response"]["message"],
            format!("capsule manifest does not declare authority to write {object_uri}")
        );
        assert!(store.list_pending().await.is_empty(), "no prompt was made");

        let (line, asker) = (request("read"), ctx.clone());
        let task = tokio::spawn(async move { handle_request(&line, &Some(asker)).await });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let put_to_the_shell = loop {
            if let Some(request) = store.list_pending().await.first() {
                break Some((request.id.to_string(), request.action));
            }
            if task.is_finished() || std::time::Instant::now() >= deadline {
                break None;
            }
            tokio::task::yield_now().await;
        };
        let (id, action) = put_to_the_shell.expect("a request inside the ask reaches the shell");
        assert_eq!(action, Action::Read);
        store
            .deny_request_by(&id, "the shell says no", Settler::Shell)
            .await
            .unwrap();
        let answer = task.await.unwrap().expect("the bridge answers");
        assert_eq!(answer["response"]["code"], "denied");
        assert_eq!(answer["response"]["message"], "the shell says no");

        ctx.manifest_capabilities = asking(vec![AskAction::Read, AskAction::Write]);
        let written = handle_request(&write_line(&ctx), &Some(ctx.clone()))
            .await
            .expect("the bridge answers");
        assert_eq!(written["response"]["result"]["status"], "ok", "{written}");
        assert!(stored.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handle_request_uses_protected_principal_root_object_for_users_self_writes() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:active";
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);

        let object_uri = format!(
            "{}/.AppData/LocalHost/Chat/state.json",
            protection.localhost_root
        );
        ctx.manifest_capabilities = any_action(vec![object_uri.clone()]);
        let write_token = bridge_token(&ctx, &object_uri, Action::Write);
        let write_line = serde_json::json!({
            "id": 21,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/LocalHost/Chat/state.json",
                "operation": "write",
                "token": write_token,
                "body": {
                    "content": b"secret-chat-state".to_vec(),
                    "append": false
                }
            }
        })
        .to_string();
        let ctx_opt = Some(ctx.clone());
        let write_response = handle_request(&write_line, &ctx_opt)
            .await
            .expect("protected write should produce a bridge response");

        assert_eq!(write_response["id"], 21);
        assert_eq!(write_response["response"]["type"], "resource_result");
        assert_eq!(write_response["response"]["result"]["status"], "ok");

        let path = rooted_localhost_fs_path(temp.path(), &object_uri).unwrap();
        let stored = std::fs::read_to_string(path).unwrap();
        assert!(stored.contains("elastos.principal-root.object/v1"));
        assert!(stored.contains(&protection.data_key_id));
        assert!(!stored.contains("secret-chat-state"));

        let read_token = bridge_token(&ctx, &object_uri, Action::Read);
        let read_line = serde_json::json!({
            "id": 22,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/.AppData/LocalHost/Chat/state.json",
                "operation": "read",
                "token": read_token,
                "body": {}
            }
        })
        .to_string();
        let read_response = handle_request(&read_line, &ctx_opt)
            .await
            .expect("protected read should produce a bridge response");
        let content: Vec<u8> =
            serde_json::from_value(read_response["response"]["result"]["data"]["content"].clone())
                .unwrap();
        assert_eq!(content, b"secret-chat-state");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u14_missing_records_refuse_local_and_attached_agent_asks() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let owner = "person:local:bridge-owner";
        crate::auth::store_test_human_principal(dir, owner);
        let agent = crate::agents::tests::plant_for_dispatch(dir, owner, owner);
        let mut bridge = bridge_context();
        bridge.data_dir = Some(dir.to_owned());
        bridge.principal_id = Some(agent.clone());
        bridge.principal_did = crate::agents::agent_did_for_principal(dir, &agent).unwrap();
        assert!(bridge.principal_did.is_some());
        let resource = "localhost://Local/SharedByLocalUsersAndBots/Home/example.md";
        bridge.manifest_capabilities = any_action(vec![resource.into()]);
        let _auth_dir = crate::api::gateway::set_test_home_launch_auth_data_dir(dir);
        let line = launch_request(resource, "read");
        let path = crate::agents::agent_file_path(dir).unwrap();
        let original = std::fs::read(&path).unwrap();
        crate::agents::refuse_inactive_agent(dir, &agent).unwrap();
        std::fs::remove_file(&path).unwrap();
        let auth = crate::auth::auth_state_path(dir).unwrap();
        let before = std::fs::read(&auth).unwrap();
        crate::agents::refuse_inactive_agent(dir, owner).unwrap();
        let expected =
            "agents are unavailable: the agent file does not match this Home's signed record";
        let err = crate::agents::refuse_inactive_agent(dir, &agent).unwrap_err();
        assert_eq!(crate::agents::refusal_text(&err).as_deref(), Some(expected));
        let local = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_request(&line, &Some(bridge.clone())),
        )
        .await
        .expect("the refusal must precede the shell prompt")
        .unwrap();
        let attached = handle_remote_request_with_audit_dir(
            &line,
            "http://127.0.0.1:1",
            "client-token",
            &bridge.capsule_id,
            &bridge.manifest_capabilities,
            Some(&agent),
            Some(dir),
        )
        .await
        .unwrap();
        for answer in [local, attached] {
            assert_eq!(answer["response"]["code"], "agent_inactive");
            assert_eq!(answer["response"]["message"], expected);
        }
        assert!(bridge.pending_store.list_requests().await.is_empty());
        assert!(!path.exists());
        assert_eq!(std::fs::read(auth).unwrap(), before);
        crate::auth::atomic_write(&path, &original).unwrap();
        crate::agents::refuse_inactive_agent(dir, &agent).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_home_bridge_uses_parent_principal_storage() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let principal = "person:local:documents-reader";
        crate::auth::store_test_human_principal(parent.path(), principal);
        let root = crate::auth::store_test_principal_root_protection(parent.path(), principal)
            .localhost_root;
        let uri = format!("{root}/Documents/ap5-installed.md");
        let alias = "localhost://Users/self/Documents/ap5-installed.md";
        let path = rooted_localhost_fs_path(parent.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let plaintext = b"# Installed Documents";
        crate::auth::write_principal_root_object(
            parent.path(),
            principal,
            &root,
            &uri,
            &path,
            plaintext,
        )
        .unwrap();

        let _auth_dir = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        let component = Arc::new(elastos_compute::providers::ComponentProvider::new());
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_str(include_str!("../../../../capsules/documents/capsule.json"))
                .unwrap();
        let mut ctx = Some(bridge_context());
        let bridge = ctx.as_mut().unwrap();
        bridge.principal_id = Some(principal.into());
        bridge.principal_did = Some(SOMEBODY.into());
        bridge.data_dir = Some(child.path().into());
        bridge.manifest_capabilities = any_action(vec![alias.into()]);

        let request_read = |resource: &str| {
            serde_json::json!({
                "id": 1,
                "request": { "type": "request_capability", "resource": resource, "action": "read" }
            })
            .to_string()
        };
        for resource in [alias, uri.as_str()] {
            // Each activation owns one launch read. The app is loaded only to
            // install that binding; no guest code runs.
            let app = include_str!("../../../tests/fixtures/components/v2-resident.wat");
            let handle = component
                .load_admitted(wat::parse_str(app).unwrap(), manifest.clone())
                .await
                .unwrap();
            component
                .set_launch_document(&handle.id, uri.clone())
                .await
                .unwrap();
            ctx.as_mut().unwrap().capsule_id = handle.id.0.clone();
            let grant = handle_request_with_launch(&request_read(resource), &ctx, Some(&component))
                .await
                .unwrap();
            assert_eq!(grant["response"]["type"], "capability_token", "{grant}");
            assert_nobody_is_named(&grant);
            let token = grant["response"]["token"].as_str().unwrap().to_string();
            let read = handle_request(&journal_checked_read_line(2, resource, token), &ctx)
                .await
                .unwrap();
            assert_eq!(read["response"]["result"]["status"], "ok", "{read}");
            assert_nobody_is_named(&read);
            assert_eq!(
                read["response"]["result"]["data"]["content"],
                read_content_value(plaintext, true)
            );
        }

        let foreign = crate::auth::principal_localhost_root("person:local:other-reader");
        let refused = handle_request(
            &request_read(&format!("{foreign}/Documents/ap5-installed.md")),
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(
            refused["response"]["code"], "principal_context_required",
            "{refused}"
        );
        let agent = crate::agents::tests::plant_for_dispatch(parent.path(), principal, principal);
        crate::agents::tests::stop_dispatch_agent(parent.path(), principal, &agent, false);
        let resource = "localhost://Local/SharedByLocalUsersAndBots/Home/ap5-installed.md";
        let bridge = ctx.as_mut().unwrap();
        bridge.principal_id = Some(agent);
        bridge.manifest_capabilities = any_action(vec![resource.into()]);
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            handle_request(&request_read(resource), &ctx),
        )
        .await
        .expect("inactive agent must be refused before a shell prompt")
        .unwrap();
        assert_eq!(refused["response"]["code"], "agent_inactive", "{refused}");
        assert!(
            crate::auth::stored_principal_record(child.path(), principal)
                .unwrap()
                .is_none()
        );
        assert!(!rooted_localhost_fs_path(child.path(), &uri)
            .unwrap()
            .exists());
    }

    #[tokio::test]
    async fn managed_home_refuses_library_and_the_ai_before_anybody_is_asked() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let person = "person:local:installed-app";
        crate::auth::store_test_human_principal(parent.path(), person);
        let _auth_dir = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        let asks = [
            ("localhost://object/list", "read"),
            ("elastos://object/list", "read"),
            ("localhost://object/*", "read"),
            ("localhost://model/offers", "read"),
            ("elastos://model/runs/create", "execute"),
        ];
        let archive = "localhost://object/archive_entries";
        let app_in = |home: &Path| {
            let mut ctx = bridge_context();
            ctx.principal_id = Some(person.into());
            ctx.principal_did = Some(SOMEBODY.into());
            ctx.data_dir = Some(home.into());
            let mut names: Vec<String> = asks.map(|(name, _)| name.into()).to_vec();
            names.push(archive.into());
            ctx.manifest_capabilities = any_action(names);
            (ctx.pending_store.clone(), Some(ctx))
        };
        // Archive's own question comes as far as the check that asks which app this is.
        let (_, app) = app_in(child.path());
        let line = launch_request(archive, "read");
        let refused = handle_request(&line, &app).await.unwrap();
        assert_eq!(refused["response"]["message"], OPENED_ARCHIVE_DENIAL);
        for (resource, action) in asks {
            let line = launch_request(resource, action);
            let (questions, app) = app_in(child.path());
            let answer = handle_request(&line, &app);
            let refused = tokio::time::timeout(Duration::from_secs(2), answer)
                .await
                .unwrap_or_else(|_| panic!("somebody was asked about {resource}"))
                .unwrap();
            assert_eq!(refused["response"]["code"], "denied", "{refused}");
            assert_eq!(refused["response"]["message"], NOT_FOR_INSTALLED_APPS);
            assert!(questions.list_requests().await.is_empty());

            // Home's own Runtime has both, so there the person is asked.
            let (questions, app) = app_in(parent.path());
            let asked = async {
                while questions.list_requests().await.is_empty() {
                    tokio::task::yield_now().await;
                }
            };
            tokio::select! {
                answer = handle_request(&line, &app) => panic!("nobody was asked: {answer:?}"),
                () = asked => {}
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_home_principal_operations_stay_off_child_provider() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let principal = "person:local:legacy-documents-reader";
        crate::auth::store_test_human_principal(parent.path(), principal);
        let root =
            crate::auth::principal_stored_localhost_root(Some(parent.path()), principal).unwrap();
        let uri = format!("{root}/Documents/legacy.md");
        let alias = "localhost://Users/self/Documents/legacy.md";
        let path = rooted_localhost_fs_path(parent.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let plaintext = b"# Legacy Documents";
        std::fs::write(&path, plaintext).unwrap();

        let _auth_dir = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal.into());
        ctx.data_dir = Some(child.path().into());
        ctx.manifest_capabilities = any_action(vec![
            alias.into(),
            "localhost://Users/self/Documents".into(),
        ]);
        let child_provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(
            &ctx.provider_registry,
            "test",
            child_provider.clone(),
        )
        .await
        .unwrap();

        let mut replies = Vec::new();
        for operation in ["read", "write", "stat", "list", "delete"] {
            let (alias, uri) = if operation == "list" {
                (
                    "localhost://Users/self/Documents",
                    format!("{root}/Documents"),
                )
            } else {
                (alias, uri.clone())
            };
            let action = provider_operation_action("localhost", operation).unwrap();
            let token = bridge_token(&ctx, &uri, action);
            let body = if operation == "write" {
                serde_json::json!({"content": [42], "append": false})
            } else {
                serde_json::json!({})
            };
            let response = authorize_and_dispatch_resource_invoke(
                &serde_json::json!({
                    "uri": alias,
                    "operation": operation,
                    "token": token,
                    "body": body,
                }),
                &ctx,
            )
            .await;
            replies.push((operation, response));
        }
        let child_requests = child_provider.requests().await;
        assert!(
            child_requests.is_empty()
                && replies.iter().all(|(_, response)| {
                    response["code"] == "principal_root_protection_required"
                }),
            "replies: {replies:?}; child provider requests: {child_requests:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), plaintext);
        assert!(!rooted_localhost_fs_path(child.path(), &uri)
            .unwrap()
            .exists());
    }

    // S3 (spike): the Agent Host task journal lives under the launching
    // person's root at .AppData/Agents/<agent-id>/tasks/<task-id>/journal.
    #[cfg(unix)]
    const JOURNAL_SELF_URI: &str =
        "localhost://Users/self/.AppData/Agents/demo-agent/tasks/task-1/journal";

    #[cfg(unix)]
    fn journal_context(principal_id: &str) -> (tempfile::TempDir, BridgeContext, String) {
        let temp = tempfile::tempdir().unwrap();
        let protection =
            crate::auth::store_test_principal_root_protection(temp.path(), principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        ctx.manifest_capabilities = any_action(vec![format!(
            "{}/.AppData/Agents/demo-agent/*",
            protection.localhost_root
        )]);
        let object_uri = format!(
            "{}/.AppData/Agents/demo-agent/tasks/task-1/journal",
            protection.localhost_root
        );
        (temp, ctx, object_uri)
    }

    #[cfg(unix)]
    fn journal_write_line(
        id: u64,
        uri: &str,
        token: Option<String>,
        content: &[u8],
        precondition: serde_json::Value,
    ) -> String {
        let mut body = serde_json::json!({ "content": content.to_vec(), "append": false });
        if let Some(extra) = precondition.as_object() {
            for (key, value) in extra {
                body[key] = value.clone();
            }
        }
        let mut request = serde_json::json!({
            "type": "resource_invoke",
            "uri": uri,
            "operation": "write",
            "body": body,
        });
        if let Some(token) = token {
            request["token"] = token.into();
        }
        serde_json::json!({ "id": id, "request": request }).to_string()
    }

    #[cfg(unix)]
    fn journal_path(temp: &tempfile::TempDir, object_uri: &str) -> std::path::PathBuf {
        rooted_localhost_fs_path(temp.path(), object_uri).unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_journal_write_without_a_grant_never_reaches_storage() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let line = journal_write_line(
            41,
            JOURNAL_SELF_URI,
            None,
            b"journal v1",
            serde_json::json!({}),
        );
        let response = handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "missing_token");
        assert!(!journal_path(&temp, &object_uri).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_grant_or_another_tasks_grant_cannot_write_the_journal() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let other_task = object_uri.replace("/tasks/task-1/", "/tasks/task-2/");
        for (resource, action) in [
            (object_uri.as_str(), Action::Read),
            (other_task.as_str(), Action::Write),
        ] {
            let token = bridge_token(&ctx, resource, action);
            let line = journal_write_line(
                42,
                JOURNAL_SELF_URI,
                Some(token),
                b"journal v1",
                serde_json::json!({}),
            );
            let response = handle_request(&line, &Some(ctx.clone())).await.unwrap();
            assert_eq!(
                response["response"]["code"], "capability_denied",
                "{resource}"
            );
            assert!(!journal_path(&temp, &object_uri).exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn another_principals_journal_is_refused_before_the_grant_check() {
        let (temp, ctx, _object_uri) = journal_context("person:local:journal-owner");
        let foreign_root = crate::auth::principal_localhost_root("person:local:someone-else");
        let foreign = format!("{foreign_root}/.AppData/Agents/demo-agent/tasks/task-1/journal");
        let token = bridge_token(&ctx, &foreign, Action::Write);
        let line = journal_write_line(
            43,
            &foreign,
            Some(token),
            b"journal v1",
            serde_json::json!({}),
        );
        let response = handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(response["response"]["code"], "invalid_resource_invoke");
        assert_eq!(
            response["response"]["message"],
            "localhost://Users roots must use Users/self or the active principal root"
        );
        assert!(!journal_path(&temp, &foreign).exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_granted_journal_write_is_stored_encrypted_under_the_launching_person() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let token = bridge_token(&ctx, &object_uri, Action::Write);
        let line = journal_write_line(
            44,
            JOURNAL_SELF_URI,
            Some(token),
            b"EAHJ journal v1",
            serde_json::json!({ "create_only": true }),
        );
        let response = handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(response["response"]["result"]["status"], "ok");
        let stored = std::fs::read_to_string(journal_path(&temp, &object_uri)).unwrap();
        assert!(stored.contains("elastos.principal-root.object/v1"));
        assert!(!stored.contains("EAHJ journal v1"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_oversized_journal_write_is_refused_by_the_frame_cap() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let token = bridge_token(&ctx, &object_uri, Action::Write);
        let line = journal_write_line(
            45,
            JOURNAL_SELF_URI,
            Some(token),
            &vec![b'x'; MAX_RESOURCE_FRAME_BYTES],
            serde_json::json!({}),
        );
        let response = handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(response["response"]["code"], "request_too_large");
        assert!(!journal_path(&temp, &object_uri).exists());
    }

    /// The protected write accepts `create_only` and `if_revision`, writes
    /// through write_principal_root_object_if_revision, and returns the new revision.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stale_journal_revision_is_refused_and_the_stored_journal_is_kept() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let write = |id: u64, content: &[u8], precondition: serde_json::Value| {
            let token = bridge_token(&ctx, &object_uri, Action::Write);
            let line = journal_write_line(id, JOURNAL_SELF_URI, Some(token), content, precondition);
            let ctx = Some(ctx.clone());
            async move { handle_request(&line, &ctx).await.unwrap() }
        };
        let first = write(
            51,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(first["response"]["result"]["status"], "ok");
        let v1 = first["response"]["result"]["data"]["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let again = write(
            52,
            b"journal v1 again",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(again["response"]["result"]["code"], "revision_conflict");
        let second = write(53, b"journal v2", serde_json::json!({ "if_revision": v1 })).await;
        assert_eq!(second["response"]["result"]["status"], "ok");
        let stale = write(
            54,
            b"journal v1 replayed",
            serde_json::json!({ "if_revision": v1 }),
        )
        .await;
        assert_eq!(stale["response"]["result"]["code"], "revision_conflict");
        let path = journal_path(&temp, &object_uri);
        let principal_id = "person:local:journal-owner";
        let root = crate::auth::principal_localhost_root(principal_id);
        assert_eq!(
            crate::auth::read_principal_root_object(
                temp.path(),
                principal_id,
                &root,
                &object_uri,
                &path
            )
            .unwrap(),
            b"journal v2"
        );
    }

    /// A write under .AppData/Agents/ must carry create_only or if_revision, so a
    /// journal is never overwritten blind.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unconditional_journal_write_is_refused() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let token = bridge_token(&ctx, &object_uri, Action::Write);
        let line = journal_write_line(
            55,
            JOURNAL_SELF_URI,
            Some(token),
            b"blind",
            serde_json::json!({}),
        );
        let response = handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(response["response"]["code"], "revision_required");
        assert!(!journal_path(&temp, &object_uri).exists());
    }

    #[cfg(unix)]
    fn journal_read_line(id: u64, uri: &str, token: String) -> String {
        serde_json::json!({
            "id": id,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": token,
                "body": {},
            }
        })
        .to_string()
    }

    #[cfg(unix)]
    fn journal_checked_read_line(id: u64, uri: &str, token: String) -> String {
        serde_json::json!({
            "id": id,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": token,
                "body": { "check_revision": true, "offset": 0, "length": 64 },
            }
        })
        .to_string()
    }

    #[cfg(unix)]
    fn journal_window_line(
        id: u64,
        uri: &str,
        token: String,
        check_revision: bool,
        length: u64,
    ) -> String {
        serde_json::json!({
            "id": id,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": token,
                "body": { "check_revision": check_revision, "offset": 0, "length": length },
            }
        })
        .to_string()
    }

    /// A v1 window slices a larger protected object. The same length with the
    /// v2 check refuses it before the body is read.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_v1_window_of_a_protected_object_is_not_the_v2_cap() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let written = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"0123456789abcdefghij",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(written["response"]["result"]["status"], "ok");
        let token = bridge_token(&ctx, &object_uri, Action::Read);
        let v1 = handle_request(
            &journal_window_line(80, JOURNAL_SELF_URI, token.clone(), false, 4),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(v1["response"]["result"]["status"], "ok", "{v1}");
        assert_eq!(
            v1["response"]["result"]["data"]["content"],
            serde_json::json!([48, 49, 50, 51]),
            "a v1 window stays a byte array"
        );
        let path = journal_path(&temp, &object_uri);
        let body_reads = || {
            crate::auth::principal_object_io::reads(temp.path())
                .iter()
                .filter(|read| read.as_path() == path)
                .count()
        };
        let before = body_reads();
        let v2 = handle_request(
            &journal_window_line(81, JOURNAL_SELF_URI, token, true, 4),
            &Some(ctx),
        )
        .await
        .unwrap();
        assert_eq!(v2["response"]["result"]["code"], "invalid", "{v2}");
        assert_eq!(
            v2["response"]["result"]["message"],
            "object is over the read cap"
        );
        assert_eq!(
            body_reads(),
            before,
            "the over-cap refusal reads no object body"
        );
    }

    /// Exact plaintext at 64 KiB and at 16 MiB is read. One byte over is refused.
    /// Users/self and UsersAI/self both. An older, non-canonical head keeps
    /// the three-quarter ceiling.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_protected_read_allows_the_exact_cap_and_refuses_one_byte_over() {
        const KIB: usize = 1024;
        let caps = [64 * KIB, 16 * KIB * KIB];
        let human = "person:local:exact-cap";
        let agent = crate::auth::valid_agent::ID;
        for (principal, root_of, alias) in [
            (
                human,
                crate::auth::principal_localhost_root(human),
                "localhost://Users/self",
            ),
            (
                agent,
                crate::auth::valid_agent::ROOT.to_string(),
                "localhost://UsersAI/self",
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            if principal == agent {
                crate::auth::valid_agent::plant(temp.path());
                crate::auth::store_test_principal_root_protection_for(
                    temp.path(),
                    principal,
                    &root_of,
                );
            } else {
                crate::auth::store_test_principal_root_protection(temp.path(), principal);
                crate::auth::store_test_human_principal(temp.path(), principal);
            }
            let mut ctx = bridge_context();
            ctx.principal_id = Some(principal.to_string());
            ctx.data_dir = Some(temp.path().to_path_buf());
            ctx.manifest_capabilities = any_action(vec![format!("{root_of}/*")]);
            for cap in caps {
                let name = format!("Documents/cap-{cap}.bin");
                let object = format!("{root_of}/{name}");
                let alias_uri = format!("{alias}/{name}");
                let path = rooted_localhost_fs_path(temp.path(), &object).unwrap();
                let exact = vec![b'a'; cap];
                crate::auth::write_principal_root_object(
                    temp.path(),
                    principal,
                    &root_of,
                    &object,
                    &path,
                    &exact,
                )
                .unwrap();
                let token = bridge_token(&ctx, &object, Action::Read);
                let read = handle_request(
                    &journal_window_line(90, &alias_uri, token.clone(), true, cap as u64 + 1),
                    &Some(ctx.clone()),
                )
                .await
                .unwrap();
                assert_eq!(
                    read["response"]["result"]["status"], "ok",
                    "{alias} {cap}: {read}"
                );
                let b64 = read["response"]["result"]["data"]["content"]["b64"]
                    .as_str()
                    .unwrap();
                let got = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64)
                    .unwrap();
                assert_eq!(got.len(), cap, "{alias}");
                assert_eq!(got[0], b'a');
                assert_eq!(got[cap - 1], b'a');
                let over = vec![b'b'; cap + 1];
                crate::auth::write_principal_root_object(
                    temp.path(),
                    principal,
                    &root_of,
                    &object,
                    &path,
                    &over,
                )
                .unwrap();
                let refused = handle_request(
                    &journal_window_line(91, &alias_uri, token, true, cap as u64 + 1),
                    &Some(ctx.clone()),
                )
                .await
                .unwrap();
                assert_eq!(
                    refused["response"]["result"]["code"], "invalid",
                    "{refused}"
                );
                assert_eq!(
                    refused["response"]["result"]["message"],
                    "object is over the read cap"
                );
            }
        }
    }

    #[cfg(unix)]
    async fn journal_write(
        ctx: &BridgeContext,
        object_uri: &str,
        uri: &str,
        content: &[u8],
        precondition: serde_json::Value,
    ) -> serde_json::Value {
        let token = bridge_token(ctx, object_uri, Action::Write);
        let line = journal_write_line(60, uri, Some(token), content, precondition);
        handle_request(&line, &Some(ctx.clone())).await.unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_append_to_a_journal_is_refused() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let first = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        let v1 = first["response"]["result"]["data"]["revision"]
            .as_str()
            .unwrap()
            .to_string();
        for precondition in [
            serde_json::json!({ "append": true }),
            serde_json::json!({ "append": true, "if_revision": v1 }),
        ] {
            let response =
                journal_write(&ctx, &object_uri, JOURNAL_SELF_URI, b" more", precondition).await;
            assert_eq!(response["response"]["code"], "append_not_allowed");
        }
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        let path = journal_path(&temp, &object_uri);
        assert_eq!(
            crate::auth::read_principal_root_object(
                temp.path(),
                "person:local:journal-owner",
                &root,
                &object_uri,
                &path
            )
            .unwrap(),
            b"journal v1"
        );
    }

    /// Several parts of an app add to one file of the person at the same time.
    #[cfg(unix)]
    #[test]
    fn what_two_add_to_a_file_at_the_same_time_is_all_there() {
        const EACH: usize = 12;
        let person = "person:local:journal-owner";
        let (temp, ctx, _) = journal_context(person);
        let root = crate::auth::principal_localhost_root(person);
        let uri = format!("{root}/Notes/list.txt");
        let path = rooted_localhost_fs_path(temp.path(), &uri).unwrap();
        std::thread::scope(|scope| {
            for who in ["a", "b", "c"] {
                let (ctx, uri) = (&ctx, &uri);
                scope.spawn(move || {
                    for _ in 0..EACH {
                        let line = serde_json::json!({
                            "uri": uri, "path": uri, "content": format!("{who}\n"), "append": true,
                        });
                        let said = protected_principal_root_resource_response(ctx, "write", &line);
                        let said = said.expect("a protected file");
                        assert_eq!(said["result"]["status"], "ok", "{said}");
                    }
                });
            }
        });
        let there =
            crate::auth::read_principal_root_object(temp.path(), person, &root, &uri, &path);
        let there = String::from_utf8(there.unwrap()).unwrap();
        for who in ["a", "b", "c"] {
            assert_eq!(
                there.lines().filter(|line| *line == who).count(),
                EACH,
                "{who}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_journal_on_a_root_without_protection_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:unprotected";
        let root = crate::auth::principal_localhost_root(principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let object_uri = format!("{root}/.AppData/Agents/demo-agent/tasks/task-1/journal");
        for precondition in [
            serde_json::json!({ "create_only": true }),
            serde_json::json!({}),
        ] {
            let response = journal_write(
                &ctx,
                &object_uri,
                JOURNAL_SELF_URI,
                b"journal v1",
                precondition,
            )
            .await;
            assert_eq!(
                response["response"]["code"],
                "principal_root_protection_required"
            );
        }
        assert!(provider.requests().await.is_empty());
        assert!(!journal_path(&temp, &object_uri).exists());
        // Outside .AppData/Agents/ an unprotected root still goes to the provider, as before.
        let other = format!("{root}/Documents/note.txt");
        let token = bridge_token(&ctx, &other, Action::Write);
        let line = journal_write_line(
            61,
            "localhost://Users/self/Documents/note.txt",
            Some(token),
            b"hello",
            serde_json::json!({}),
        );
        handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(provider.requests().await.len(), 1);
    }

    /// The helper that saves and deletes in such a root may lock nothing in its
    /// box. Home asks it only when Library is not in the middle of a move.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_save_and_a_delete_on_a_root_without_protection_wait_for_a_move() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:unprotected";
        let root = crate::auth::principal_localhost_root(principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let note = format!("{root}/Documents/note.txt");
        let body = serde_json::json!({"content": [42], "append": false});
        let ask = |operation: &str, action: Action, body: serde_json::Value| {
            let request = serde_json::json!({
                "uri": note, "operation": operation, "body": body,
                "token": bridge_token(&ctx, &note, action),
            });
            let ctx = ctx.clone();
            async move { authorize_and_dispatch_resource_invoke(&request, &ctx).await }
        };
        let changes = [
            ("write", Action::Write, body),
            ("delete", Action::Delete, serde_json::json!({})),
        ];
        for (number, (operation, action, body)) in changes.into_iter().enumerate() {
            let library_moves = crate::library::no_move_during("write", &note).await;
            assert!(library_moves.is_some());
            // Looking changes nothing and waits for nobody.
            ask("stat", Action::Read, serde_json::json!({})).await;
            assert_eq!(provider.requests().await.len(), 2 * number + 1);
            let change = tokio::spawn(ask(operation, action, body));
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let asked = provider.requests().await.len();
            assert_eq!(asked, 2 * number + 1, "{operation} did not wait");
            drop(library_moves);
            let answer = change.await.unwrap();
            assert_eq!(answer["type"], "resource_result", "{operation}: {answer}");
            assert_eq!(provider.requests().await.len(), 2 * number + 2);
        }
    }

    /// A helper that is in the middle of a request. It finishes that also when
    /// nobody waits for the answer any more, or it never does.
    #[cfg(unix)]
    #[derive(Default)]
    struct BusyHelper {
        path: std::path::PathBuf,
        begun: tokio::sync::Notify,
        may_end: Arc<tokio::sync::Notify>,
        ended: tokio::sync::Notify,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for BusyHelper {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("not used".into()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["localhost"]
        }

        fn name(&self) -> &'static str {
            "busy-localhost"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            let (path, may_end) = (self.path.clone(), self.may_end.clone());
            let deletes = request["op"] == "delete";
            let work = tokio::spawn(async move {
                may_end.notified().await;
                match deletes {
                    true => std::fs::remove_file(path).is_ok(),
                    false => std::fs::write(path, b"new text").is_ok(),
                }
            });
            self.begun.notify_one();
            let done = work.await.unwrap();
            Ok(serde_json::json!({"status": if done { "ok" } else { "error" }}))
        }

        async fn shutdown(&self) -> Result<(), ProviderError> {
            self.ended.notify_one();
            Ok(())
        }
    }

    /// A Home whose person has no protection yet, with a note in Documents.
    #[cfg(unix)]
    async fn home_with_a_busy_helper() -> (tempfile::TempDir, BridgeContext, Arc<BusyHelper>, String)
    {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:unprotected";
        let root = crate::auth::principal_localhost_root(principal_id);
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        let note = format!("{root}/Documents/a.txt");
        let path = elastos_common::localhost::rooted_localhost_fs_path(temp.path(), &note).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"old text").unwrap();
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let helper = Arc::new(BusyHelper {
            path,
            ..BusyHelper::default()
        });
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", helper.clone())
            .await
            .expect("test provider claim");
        (temp, ctx, helper, note)
    }

    /// The app is stopped, or its caller leaves, while the helper saves or deletes.
    /// A rename in Library still waits for the helper, so it moves what is saved.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_rename_waits_for_the_helper_when_the_app_has_left() {
        for (operation, action) in [("write", Action::Write), ("delete", Action::Delete)] {
            let (temp, ctx, helper, note) = home_with_a_busy_helper().await;
            let body = match operation {
                "write" => serde_json::json!({"content": b"new text", "append": false}),
                _ => serde_json::json!({}),
            };
            let request = serde_json::json!({
                "uri": note, "operation": operation, "body": body,
                "token": bridge_token(&ctx, &note, action),
            });
            let app = tokio::spawn(async move {
                authorize_and_dispatch_resource_invoke(&request, &ctx).await
            });
            helper.begun.notified().await;
            app.abort();
            assert!(app.await.unwrap_err().is_cancelled());

            let library = crate::library::ObjectProvider::new(
                temp.path().to_path_buf(),
                std::sync::Weak::new(),
            );
            let rename = tokio::spawn(async move {
                let rename = serde_json::json!({
                    "op": "rename", "principal_id": "person:local:unprotected",
                    "uri": note, "name": "b.txt",
                });
                library.send_raw(&rename).await.unwrap()
            });
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert!(
                !rename.is_finished(),
                "{operation}: the rename did not wait"
            );
            helper.may_end.notify_one();
            let renamed = tokio::time::timeout(std::time::Duration::from_secs(60), rename);
            let renamed = renamed.await.expect("the turn never ends").unwrap();
            assert!(!helper.path.exists(), "{operation}: {renamed}");
            let moved = std::fs::read(helper.path.with_file_name("b.txt")).ok();
            if operation == "write" {
                assert_eq!(renamed["status"], "ok", "{renamed}");
                assert_eq!(moved.unwrap(), b"new text");
            } else {
                assert_eq!(renamed["status"], "error", "{renamed}");
                assert_eq!(moved, None);
            }
        }
    }

    /// A helper that never answers is ended, and only then may Library move the
    /// file. The person is told, and no app waits for that helper again.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_helper_that_never_answers_is_ended_and_holds_no_folder() {
        let (temp, ctx, helper, note) = home_with_a_busy_helper().await;
        let request = serde_json::json!({
            "uri": note, "operation": "delete", "body": {},
            "token": bridge_token(&ctx, &note, Action::Delete),
        });
        let asked = (request.clone(), ctx.clone());
        let app = tokio::spawn(async move {
            authorize_and_dispatch_resource_invoke(&asked.0, &asked.1).await
        });
        // No time runs before: another test may have the turn.
        helper.begun.notified().await;
        let hour = std::time::Duration::from_secs(3600);
        let ended = tokio::time::timeout(hour, helper.ended.notified()).await;
        assert!(ended.is_ok(), "nothing ends it");
        let answer = app.await.unwrap();
        assert_eq!(answer["code"], "provider_error", "{answer}");
        assert!(crate::library::no_move_during("delete", &note)
            .await
            .is_some());
        let told = crate::local_apps::local_apps_refusal(temp.path()).unwrap();
        assert!(told.ends_with("Restart Home."), "{told}");
        let mut again = request;
        again["token"] = bridge_token(&ctx, &note, Action::Delete).into();
        let again = authorize_and_dispatch_resource_invoke(&again, &ctx).await;
        let off = crate::local_apps::LOCAL_APPS_OFF_TO_OTHERS;
        assert!(again.to_string().contains(off), "{again}");
        crate::local_apps::set_local_apps_refusal(temp.path(), None);
    }

    /// Paths that reach the journal file but are not its canonical URI. The file
    /// path and token matching drop empty and `.` segments.
    #[cfg(unix)]
    const ODD_JOURNAL_URIS: [&str; 4] = [
        "localhost://Users/self//.AppData/Agents/demo-agent/tasks/task-1/journal",
        "localhost://Users/self/./.AppData/Agents/demo-agent/tasks/task-1/journal",
        "localhost://Users/self/.AppData/Agents/demo-agent//tasks/task-1/journal",
        "localhost://Users/self/.AppData/./Agents/demo-agent/tasks/task-1/journal",
    ];

    #[cfg(unix)]
    #[tokio::test]
    async fn a_journal_path_with_empty_or_dot_segments_is_refused() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let first = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        let v1 = first["response"]["result"]["data"]["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let stored = std::fs::read(journal_path(&temp, &object_uri)).unwrap();
        for uri in ODD_JOURNAL_URIS {
            for precondition in [
                serde_json::json!({}),
                serde_json::json!({ "if_revision": v1 }),
                serde_json::json!({ "create_only": true }),
            ] {
                let response =
                    journal_write(&ctx, &object_uri, uri, b"{}", precondition.clone()).await;
                assert_eq!(
                    response["response"]["code"], "invalid_localhost_path",
                    "{uri} {precondition}"
                );
            }
            let token = bridge_token(&ctx, &object_uri, Action::Read);
            let read = handle_request(&journal_read_line(62, uri, token), &Some(ctx.clone()))
                .await
                .unwrap();
            assert_eq!(read["response"]["code"], "invalid_localhost_path", "{uri}");
        }
        assert_eq!(
            std::fs::read(journal_path(&temp, &object_uri)).unwrap(),
            stored
        );
        let token = bridge_token(&ctx, &object_uri, Action::Read);
        let read = handle_request(
            &journal_read_line(63, JOURNAL_SELF_URI, token),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            read["response"]["result"]["data"]["content"],
            serde_json::json!(b"journal v1".to_vec())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_odd_journal_path_on_a_root_without_protection_never_reaches_the_provider() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:unprotected";
        let root = crate::auth::principal_localhost_root(principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let object_uri = format!("{root}/.AppData/Agents/demo-agent/tasks/task-1/journal");
        for uri in ODD_JOURNAL_URIS {
            let response =
                journal_write(&ctx, &object_uri, uri, b"{}", serde_json::json!({})).await;
            assert_eq!(
                response["response"]["code"], "invalid_localhost_path",
                "{uri}"
            );
        }
        let token = bridge_token(&ctx, &object_uri, Action::Read);
        let read = handle_request(
            &journal_read_line(64, JOURNAL_SELF_URI, token),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            read["response"]["code"],
            "principal_root_protection_required"
        );
        assert!(provider.requests().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_precondition_on_a_root_without_protection_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let principal_id = "person:local:unprotected";
        let root = crate::auth::principal_localhost_root(principal_id);
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        crate::auth::store_test_human_principal(temp.path(), principal_id);
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let other = format!("{root}/Documents/note.txt");
        for precondition in [
            serde_json::json!({ "create_only": true }),
            serde_json::json!({ "if_revision": "\"rev\"" }),
            serde_json::json!({ "create_only": "yes" }),
        ] {
            let response = journal_write(
                &ctx,
                &other,
                "localhost://Users/self/Documents/note.txt",
                b"hello",
                precondition.clone(),
            )
            .await;
            assert_eq!(
                response["response"]["code"], "principal_root_protection_required",
                "{precondition}"
            );
        }
        assert!(provider.requests().await.is_empty());
    }

    /// Spellings that a case-insensitive, Unicode-folding filesystem (APFS)
    /// would resolve to the journal, or that break the segment rule. Linux ext4
    /// keeps them apart, so the rule is tested on the strings themselves.
    const MISSPELLED_JOURNAL_PATHS: [&str; 7] = [
        ".AppData/Agent\u{17f}/demo-agent/tasks/task-1/journal",
        ".AppData/AGENTS/demo-agent/tasks/task-1/journal",
        ".appdata/agents/demo-agent/tasks/task-1/journal",
        ".APPDATA/Agents/demo-agent/tasks/task-1/journal",
        ".AppData/Agents/Demo-Agent/tasks/task-1/journal",
        ".AppData/Agents/demo-agent/Tasks/task-1/journal",
        ".AppData/Agents/demo-agent/tasks/-task/journal",
    ];

    #[test]
    fn the_agents_area_folds_unicode_case_and_allows_one_spelling() {
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        let exact = format!("{root}/.AppData/Agents/demo-agent/tasks/task-1/journal");
        assert_eq!(agent_path_refusal(&exact, "read"), None);
        assert_eq!(agent_path_refusal(&exact, "write"), None);
        for rest in MISSPELLED_JOURNAL_PATHS.iter().copied().chain([
            "/.AppData/Agents/demo-agent/tasks/task-1/journal",
            "./.AppData/Agents/demo-agent/tasks/task-1/journal",
            ".AppData//Agents/demo-agent/tasks/task-1/journal",
            ".AppData/Agents/demo-agent/./tasks/task-1/journal",
            ".AppData/Agents/demo-agent/../other/journal",
            ".AppData/Agents/demo agent/tasks/task-1/journal",
            ".AppData/Agents/dem\u{f6}-agent/tasks/task-1/journal",
            ".AppData/Agents/demo-agent/tasks/task-1/journal.",
            ".AppData/Agents/demo-agent./tasks/task-1/journal",
            ".AppData/Agents/demo-agent/tasks/task-1/journal...",
            ".AppData/Agents/demo-agent/tasks/task-1/journal ",
            ".AppData/Agents/demo-agent/tasks/task-1/journal\t",
            ".AppData/Agents/demo-agent/tasks/task-1/journal\n",
            ".AppData/Agents/demo-agent/tasks/task-1/journal/",
            ".AppData/Agents \t",
            ".AppDat\u{212a}/Agents/x",
        ]) {
            let rooted = format!("{root}/{rest}");
            if rest.starts_with(".AppDat\u{212a}") {
                // The Kelvin sign folds to "k", not "a": not the Agents area.
                assert!(!crate::provider_resource::in_agents_area(&rooted), "{rest}");
                continue;
            }
            assert!(crate::provider_resource::in_agents_area(&rooted), "{rest}");
            for operation in ["read", "write"] {
                assert_eq!(
                    agent_path_refusal(&rooted, operation).unwrap()["code"],
                    "invalid_localhost_path",
                    "{rest} {operation}"
                );
            }
        }
        for rest in [
            ".AppData/Agentsx/demo-agent",
            ".AppData/LocalHost/Chat/state.json",
            "Documents/Agents/journal",
            ".AppData",
        ] {
            let rooted = format!("{root}/{rest}");
            assert!(!crate::provider_resource::in_agents_area(&rooted), "{rest}");
            assert_eq!(agent_path_refusal(&rooted, "delete"), None, "{rest}");
        }
        let bare = format!("{root}/.AppData/Agents");
        assert_eq!(agent_path_refusal(&bare, "read"), None);
        assert_eq!(
            agent_path_refusal(&bare, "write").unwrap()["code"],
            "invalid_localhost_path"
        );
        let other_root = crate::auth::principal_localhost_root("person:local:someone-else");
        assert!(crate::provider_resource::in_agents_area(&format!(
            "{other_root}/.AppData/Agents/x"
        )));
        assert!(crate::provider_resource::in_agents_area(
            "localhost://Users/self/.AppData/Agents/x"
        ));
    }

    /// The alias path is absent (Linux ext4 keeps the names apart), or it is the
    /// journal itself (APFS folds case and Unicode): the same device and inode.
    #[cfg(unix)]
    fn absent_or_same_file(alias: &std::path::Path, journal: &std::path::Path) -> bool {
        let Ok(alias) = std::fs::metadata(alias) else {
            return true;
        };
        let journal = std::fs::metadata(journal).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            alias.dev() == journal.dev() && alias.ino() == journal.ino()
        }
        #[cfg(not(unix))]
        {
            let _ = (alias, journal);
            false
        }
    }

    #[cfg(unix)]
    #[test]
    fn absent_or_same_file_tells_the_journal_from_a_copy() {
        let temp = tempfile::tempdir().unwrap();
        let journal = temp.path().join("journal");
        std::fs::write(&journal, b"journal v1").unwrap();
        let link = temp.path().join("link");
        std::fs::hard_link(&journal, &link).unwrap();
        let copy = temp.path().join("copy");
        std::fs::write(&copy, b"journal v1").unwrap();
        assert!(absent_or_same_file(&temp.path().join("missing"), &journal));
        assert!(absent_or_same_file(&link, &journal));
        assert!(!absent_or_same_file(&copy, &journal));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_folded_or_misspelled_agents_path_is_refused_before_storage() {
        let (temp, mut ctx, object_uri) = journal_context("person:local:journal-owner");
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let first = journal_write(
            &ctx,
            &format!("{root}/*"),
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(first["response"]["result"]["status"], "ok", "{first}");
        let stored = std::fs::read(journal_path(&temp, &object_uri)).unwrap();
        for rest in MISSPELLED_JOURNAL_PATHS {
            let uri = format!("localhost://Users/self/{rest}");
            for precondition in [
                serde_json::json!({}),
                serde_json::json!({ "create_only": true }),
            ] {
                let response = journal_write(
                    &ctx,
                    &format!("{root}/*"),
                    &uri,
                    b"{}",
                    precondition.clone(),
                )
                .await;
                assert_eq!(
                    response["response"]["code"], "invalid_localhost_path",
                    "{rest} {precondition}"
                );
            }
            let token = bridge_token(&ctx, &format!("{root}/*"), Action::Read);
            let read = handle_request(&journal_read_line(65, &uri, token), &Some(ctx.clone()))
                .await
                .unwrap();
            assert_eq!(read["response"]["code"], "invalid_localhost_path", "{rest}");
            assert!(
                absent_or_same_file(
                    &journal_path(&temp, &format!("{root}/{rest}")),
                    &journal_path(&temp, &object_uri)
                ),
                "{rest}"
            );
            assert_eq!(
                std::fs::read(journal_path(&temp, &object_uri)).unwrap(),
                stored,
                "{rest}"
            );
        }
        assert_eq!(
            std::fs::read(journal_path(&temp, &object_uri)).unwrap(),
            stored
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_read_and_write_are_allowed_under_agents() {
        let (temp, mut ctx, object_uri) = journal_context("person:local:journal-owner");
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        let stored = std::fs::read(journal_path(&temp, &object_uri)).unwrap();
        for (operation, action, uri) in [
            ("delete", Action::Delete, JOURNAL_SELF_URI),
            ("mkdir", Action::Write, JOURNAL_SELF_URI),
            (
                "list",
                Action::Read,
                "localhost://Users/self/.AppData/Agents/demo-agent",
            ),
            ("stat", Action::Read, JOURNAL_SELF_URI),
            ("exists", Action::Read, JOURNAL_SELF_URI),
            (
                "delete",
                Action::Delete,
                "localhost://Users/self/.appdata/AGENTS/demo-agent",
            ),
        ] {
            let token = bridge_token(&ctx, &format!("{root}/*"), action);
            let line = serde_json::json!({
                "id": 66,
                "request": {
                    "type": "resource_invoke",
                    "uri": uri,
                    "operation": operation,
                    "token": token,
                    "body": {},
                }
            })
            .to_string();
            let response = handle_request(&line, &Some(ctx.clone())).await.unwrap();
            assert_eq!(
                response["response"]["code"], "operation_not_allowed",
                "{operation} {uri}"
            );
        }
        assert!(provider.requests().await.is_empty());
        assert_eq!(
            std::fs::read(journal_path(&temp, &object_uri)).unwrap(),
            stored
        );
        // Outside the Agents area a delete still goes to the provider, as before.
        let token = bridge_token(&ctx, &format!("{root}/*"), Action::Delete);
        let line = serde_json::json!({
            "id": 67,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/Documents/old.txt",
                "operation": "delete",
                "token": token,
                "body": {},
            }
        })
        .to_string();
        handle_request(&line, &Some(ctx.clone())).await.unwrap();
        assert_eq!(provider.requests().await.len(), 1);
    }

    /// The attached bridge (`elastos run` against a running Runtime) talks to
    /// `/api/provider/:scheme/:op` over HTTP. The Agents rule runs before any
    /// HTTP call: the API URL here has nothing listening, so a request that got
    /// past the rule would fail to connect instead of returning a refusal.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_attached_bridge_applies_the_agents_rule_before_http() {
        let manifest = any_action(vec!["localhost://Users/self/*".to_string()]);
        let temp = stored_human_dir("person:local:journal-owner");
        let journal = "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal";
        let folder = "localhost://Users/self/.AppData/Agents/agent-host";
        for (id, operation, uri, refused) in [
            (71, "delete", journal, "operation_not_allowed"),
            (72, "mkdir", journal, "operation_not_allowed"),
            (73, "list", folder, "operation_not_allowed"),
            (74, "stat", journal, "operation_not_allowed"),
            (75, "exists", journal, "operation_not_allowed"),
            (
                76,
                "delete",
                "localhost://Users/self/.appdata/AGENTS/agent-host",
                "operation_not_allowed",
            ),
            (
                77,
                "write",
                "localhost://Users/self/.AppData/Agent\u{17f}/agent-host/tasks/demo/journal",
                "invalid_localhost_path",
            ),
            (
                78,
                "read",
                "localhost://Users/self//.AppData/Agents/agent-host/tasks/demo/journal",
                "invalid_localhost_path",
            ),
        ] {
            let line = serde_json::json!({
                "id": id,
                "request": {
                    "type": "resource_invoke",
                    "uri": uri,
                    "operation": operation,
                    "token": "tok",
                    "body": {},
                }
            })
            .to_string();
            let response = handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:12345",
                "client-token",
                "test-capsule",
                &manifest,
                Some("person:local:journal-owner"),
                Some(temp.path()),
            )
            .await
            .unwrap_or_else(|err| panic!("{operation} {uri} reached HTTP: {err}"));
            assert_eq!(response["response"]["code"], refused, "{operation} {uri}");
        }
    }

    #[cfg(unix)]
    fn remote_invoke_audit(data_dir: &Path) -> Vec<(String, String, String, String)> {
        crate::auth::load_auth_state(data_dir)
            .unwrap()
            .audit
            .into_iter()
            .filter(|event| event.event_type.starts_with("component.invoke."))
            .map(|event| {
                (
                    event.event_type,
                    event.result,
                    event.challenge_id.unwrap_or_default(),
                    event.reason,
                )
            })
            .collect()
    }

    #[cfg(unix)]
    fn remote_invoke_line(id: u64, operation: &str, uri: &str, token: &str) -> String {
        serde_json::json!({
            "id": id,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": operation,
                "token": token,
                "body": {},
            }
        })
        .to_string()
    }

    /// Every refusal on the attached bridge leaves a "requested" and a
    /// "completed / denied" record with the same id, as local dispatch does,
    /// and the response names that id. Nothing listens on the API URL, so a
    /// request that got past a refusal would fail to connect.
    #[cfg(unix)]
    #[tokio::test]
    async fn attached_bridge_refusals_are_audited() {
        let temp = stored_human_dir("person:local:journal-owner");
        let manifest = any_action(vec!["localhost://Users/self/*".to_string()]);
        let journal = "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal";
        for (id, operation, uri, token, refused) in [
            (91, "delete", journal, "tok", "operation_not_allowed"),
            (
                92,
                "write",
                &format!("{journal}."),
                "tok",
                "invalid_localhost_path",
            ),
            (93, "read", journal, "", "missing_token"),
            (
                94,
                "read",
                "localhost://MyWebSite/index.html",
                "tok",
                "manifest_capability_denied",
            ),
            (
                95,
                "read",
                "localhost://Users/self/Documents/note",
                "tok",
                "principal_context_required",
            ),
        ] {
            let before = remote_invoke_audit(temp.path()).len();
            let response = handle_remote_request_with_audit_dir(
                &remote_invoke_line(id, operation, uri, token),
                "http://127.0.0.1:12345",
                "client-token",
                "test-capsule",
                &manifest,
                Some("person:local:journal-owner"),
                Some(temp.path()),
            )
            .await
            .unwrap_or_else(|err| panic!("{operation} {uri} reached HTTP: {err}"));
            assert_eq!(response["response"]["code"], refused, "{operation} {uri}");
            let events = remote_invoke_audit(temp.path());
            let new = &events[before..];
            assert_eq!(new.len(), 2, "{operation} {uri}: {new:?}");
            assert_eq!(
                (new[0].0.as_str(), new[0].1.as_str()),
                ("component.invoke.requested", "pending")
            );
            assert_eq!(
                (new[1].0.as_str(), new[1].1.as_str()),
                ("component.invoke.completed", "denied"),
                "{operation} {uri}"
            );
            assert_eq!(new[0].2, new[1].2);
            assert_eq!(response["response"]["audit"], new[1].2.as_str());
        }
    }

    /// A bad API URL is found after the "requested" record and leaves a
    /// "completed / error" record; other request types still fail at once.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bad_api_url_is_audited_as_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let result = handle_remote_request_with_audit_dir(
            &remote_invoke_line(97, "read", "localhost://MyWebSite/index.html", "tok"),
            "http://example.com:8080",
            "client-token",
            "test-capsule",
            &any_action(vec!["localhost://MyWebSite/*".to_string()]),
            Some("person:local:journal-owner"),
            Some(temp.path()),
        )
        .await;
        let err = result.expect_err("a remote API URL is refused");
        assert!(
            format!("{err:#}").contains("local runtime API URL"),
            "{err:#}"
        );
        let events = remote_invoke_audit(temp.path());
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(
            (events[0].0.as_str(), events[0].1.as_str()),
            ("component.invoke.requested", "pending")
        );
        assert_eq!(
            (events[1].0.as_str(), events[1].1.as_str()),
            ("component.invoke.completed", "error")
        );
        assert_eq!(events[0].2, events[1].2);
        let ping = handle_remote_request_with_audit_dir(
            r#"{"id":98,"request":{"type":"ping"}}"#,
            "http://example.com:8080",
            "client-token",
            "test-capsule",
            &[],
            None,
            Some(temp.path()),
        )
        .await;
        assert!(ping.is_err(), "a bad API URL still refuses every request");
        assert_eq!(remote_invoke_audit(temp.path()).len(), 2);
    }

    /// A provider reply that is not JSON (here a plain-text 403) is an error
    /// for the guest and still leaves a "completed / error" record.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_non_json_provider_reply_is_audited_as_an_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0u8; 16 * 1024];
            let _ = socket.read(&mut buffer).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\ncontent-type: text/plain\r\ncontent-length: 9\r\nconnection: close\r\n\r\nforbidden",
                )
                .await
                .unwrap();
        });
        let temp = tempfile::tempdir().unwrap();
        let result = handle_remote_request_with_audit_dir(
            &remote_invoke_line(96, "read", "localhost://MyWebSite/index.html", "tok"),
            &api_url,
            "client-token",
            "test-capsule",
            &any_action(vec!["localhost://MyWebSite/*".to_string()]),
            Some("person:local:journal-owner"),
            Some(temp.path()),
        )
        .await;
        server.await.unwrap();
        let err = result.expect_err("a plain-text reply is not a result");
        assert!(format!("{err:#}").contains("not JSON"), "{err:#}");
        let events = remote_invoke_audit(temp.path());
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(
            (events[0].0.as_str(), events[0].1.as_str()),
            ("component.invoke.requested", "pending")
        );
        assert_eq!(
            (events[1].0.as_str(), events[1].1.as_str()),
            ("component.invoke.completed", "error")
        );
        assert_eq!(events[0].2, events[1].2);
    }

    /// An attached component's model run gets a Bus-shaped refusal from the
    /// adapter before an HTTP call. The unreachable loopback address makes
    /// any attempted dispatch fail this test instead of returning a refusal.
    #[tokio::test]
    async fn an_attached_component_model_run_gets_a_structured_refusal() {
        let api_url = "http://127.0.0.1:0";
        let run_id = format!("run:sha256:{}", "a".repeat(64));
        for op in ["runs_create", "runs_get", "runs_events", "runs_cancel"] {
            let line = serde_json::json!({"id": 97, "request": {"type": "resource_invoke",
                "uri": format!("elastos://model/{op}"), "operation": op, "token": "tok",
                "body": {"run_id": run_id, "request_id": "model-v1:1:n", "offer_id": "m",
                    "operation": "text.generate", "input": {}}}});
            let manifest = ["elastos://model/*".into()];
            let response = handle_remote_request(
                &line.to_string(),
                api_url,
                "client-token",
                "test-capsule",
                &manifest,
                Some(ALICE),
            )
            .await
            .expect("the guest gets a structured refusal, not a bridge error");
            let code = &response["response"]["code"];
            assert_eq!(code, "principal_context_required", "{op}: {response}");
        }
    }

    /// Inside the Agents area only read and write may be asked for. Anything
    /// else is refused at once, on both handlers, without a pending request.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_forbidden_agents_capability_request_is_refused_at_once() {
        let (_temp, mut ctx, _) = journal_context("person:local:journal-owner");
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let started = std::time::Instant::now();
        for (id, action, resource) in [
            (
                79,
                "delete",
                "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal",
            ),
            (
                80,
                "execute",
                "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal",
            ),
            (
                81,
                "admin",
                "localhost://Users/self/.AppData/Agents/agent-host",
            ),
            (
                82,
                "delete",
                "localhost://Users/self/.appdata/agents/agent-host",
            ),
        ] {
            let line = serde_json::json!({
                "id": id,
                "request": {
                    "type": "request_capability",
                    "resource": resource,
                    "action": action,
                    "reason": "test",
                }
            })
            .to_string();
            let local = handle_request(&line, &Some(ctx.clone())).await.unwrap();
            assert_eq!(
                local["response"]["code"], "operation_not_allowed",
                "{action} {resource}"
            );
            let remote = handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:12345",
                "client-token",
                "test-capsule",
                &any_action(vec!["localhost://Users/self/*".to_string()]),
                Some("person:local:journal-owner"),
                Some(_temp.path()),
            )
            .await
            .unwrap_or_else(|err| panic!("{action} {resource} reached HTTP: {err}"));
            assert_eq!(
                remote["response"]["code"], "operation_not_allowed",
                "{action} {resource}"
            );
        }
        // The shell is never asked: no pending request, and no 30 s wait.
        assert!(ctx.pending_store.list_pending().await.is_empty());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // A misspelled read or write request is refused too.
        let line = serde_json::json!({
            "id": 83,
            "request": {
                "type": "request_capability",
                "resource": "localhost://Users/self/.AppData/Agents/Demo-Agent/tasks/demo/journal",
                "action": "write",
                "reason": "test",
            }
        })
        .to_string();
        let local = handle_request(&line, &Some(ctx.clone())).await.unwrap();
        assert_eq!(local["response"]["code"], "invalid_localhost_path");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_missing_journal_read_is_audited_as_an_error() {
        let (_temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let token = bridge_token(&ctx, &object_uri, Action::Read);
        let read = handle_request(
            &journal_read_line(84, JOURNAL_SELF_URI, token),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(read["response"]["type"], "resource_result");
        assert_eq!(read["response"]["result"]["status"], "error");
        let outcomes: Vec<String> = ctx
            .pending_store
            .audit_log()
            .recent_events(100)
            .iter()
            .filter_map(|event| match event {
                elastos_runtime::primitives::audit::AuditEvent::Custom {
                    event_type,
                    details,
                } if event_type == "component.invoke.completed" => {
                    details["outcome"].as_str().map(str::to_string)
                }
                _ => None,
            })
            .collect();
        assert_eq!(outcomes, vec!["error".to_string()]);
    }

    /// An app on Bus v2 hears that its file is not there, in words without a
    /// place on this computer. A file that Home cannot open is another answer.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_v2_read_tells_a_missing_file_from_one_that_does_not_open() {
        let (temp, ctx, uri) = journal_context("person:local:journal-owner");
        let path = journal_path(&temp, &uri);
        let answer = |body: serde_json::Value| {
            let token = bridge_token(&ctx, &uri, Action::Read);
            let mut line: serde_json::Value =
                serde_json::from_str(&journal_read_line(85, JOURNAL_SELF_URI, token)).unwrap();
            line["request"]["body"] = body;
            let ctx = Some(ctx.clone());
            async move {
                let read = handle_request(&line.to_string(), &ctx).await.unwrap();
                let result = &read["response"]["result"];
                let part = |name: &str| result[name].as_str().unwrap_or_default().to_string();
                (part("code"), part("message"))
            }
        };
        let whole = serde_json::json!({"check_revision": true, "offset": 0, "length": 64});
        let ranged =
            serde_json::json!({"check_revision": true, "ranged": true, "offset": 0, "length": 64});
        for body in [&whole, &ranged] {
            let (code, message) = answer(body.clone()).await;
            assert_eq!(code, "not_found", "{body}: {message}");
            assert_eq!(message, "failed to read: the file is not there");
        }
        // An app on Bus v1 gets the code that it always got.
        assert_eq!(answer(serde_json::json!({})).await.0, "read_failed");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"no file of Home").unwrap();
        for body in [&whole, &ranged] {
            assert_eq!(answer(body.clone()).await.0, "read_failed", "{body}");
        }
    }

    /// A localhost provider that answers every request with a failed result.
    struct FailingProvider;

    #[async_trait::async_trait]
    impl Provider for FailingProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw only".to_string()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["localhost"]
        }

        fn name(&self) -> &'static str {
            "failing-localhost"
        }

        async fn send_raw(
            &self,
            _request: &serde_json::Value,
        ) -> std::result::Result<serde_json::Value, ProviderError> {
            Ok(serde_json::json!({ "status": "error", "code": "read_failed" }))
        }
    }

    #[tokio::test]
    async fn a_failed_provider_result_is_audited_as_an_error() {
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = any_action(vec![
            "localhost://Local/SharedByLocalUsersAndBots/Home/*".to_string(),
        ]);
        crate::provider_claims::replace_builtin(
            &ctx.provider_registry,
            "test",
            Arc::new(FailingProvider),
        )
        .await
        .expect("test provider claim");
        let resource = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let token = bridge_token(&ctx, resource, Action::Read);
        let line = serde_json::json!({
            "id": 85,
            "request": {
                "type": "resource_invoke",
                "uri": resource,
                "operation": "read",
                "token": token,
                "body": {},
            }
        })
        .to_string();
        let response = handle_request(&line, &Some(ctx.clone())).await.unwrap();
        assert_eq!(response["response"]["result"]["status"], "error");
        let outcomes: Vec<String> = ctx
            .pending_store
            .audit_log()
            .recent_events(100)
            .iter()
            .filter_map(|event| match event {
                elastos_runtime::primitives::audit::AuditEvent::Custom {
                    event_type,
                    details,
                } if event_type == "component.invoke.completed" => {
                    details["outcome"].as_str().map(str::to_string)
                }
                _ => None,
            })
            .collect();
        assert_eq!(outcomes, vec!["error".to_string()]);
    }

    /// The shipped Agent Host asks for two journal grants and one plan submit
    /// grant. These grants cannot delete `.AppData`, the root, or the journal.
    #[tokio::test]
    #[cfg(unix)]
    async fn the_agent_host_manifest_and_grants_cannot_delete_appdata_or_the_root() {
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_str(include_str!("../../../../capsules/agent-host/capsule.json"))
                .unwrap();
        manifest
            .validate()
            .expect("the agent host manifest validates");
        assert_eq!(
            manifest.resource_authority_bounds(),
            vec![
                elastos_common::AuthorityBound {
                    resource: "localhost://UsersAI/self/.AppData/Agents/agent-host/*".to_string(),
                    actions: Some(vec![
                        elastos_common::AskAction::Write,
                        elastos_common::AskAction::Read,
                    ]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://inspect/submit_agent_plan".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Write]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://UsersAI/self/Documents/*".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Write]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://UsersAI/self/Documents/task.txt".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Read]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://model/offers".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Read]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://model/offers/sha256/0db455119f82138f99471b78afe6cc4c924b75787f803bbc2bc2c3920eb44d56/runs".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Execute]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://model/runs/sha256/*".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Read]),
                },
                elastos_common::AuthorityBound {
                    resource: "localhost://model/offers/sha256/be60d7427fae2c71a9d5ccaddf389cb74d9819df01e10a1dd3f36ca1e151b3a5/runs".to_string(),
                    actions: Some(vec![elastos_common::AskAction::Execute]),
                },
            ]
        );
        let temp = tempfile::tempdir().unwrap();
        let owner = "person:local:journal-owner";
        crate::auth::store_test_human_principal(temp.path(), owner);
        let agent = crate::agents::tests::plant_for_dispatch(temp.path(), owner, owner);
        let (ctx, _) = submit_plan_bridge(temp.path(), &agent).await;
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let root = crate::auth::principal_stored_localhost_root(Some(temp.path()), &agent).unwrap();
        let journal = format!("{root}/.AppData/Agents/agent-host/tasks/demo/journal");
        let journal_self = "localhost://UsersAI/self/.AppData/Agents/agent-host/tasks/demo/journal";
        let first = journal_write(
            &ctx,
            &journal,
            journal_self,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(first["response"]["result"]["status"], "ok", "{first}");
        let grants = [
            bridge_token(&ctx, &journal, Action::Write),
            bridge_token(&ctx, &journal, Action::Read),
        ];
        for (uri, refused) in [
            (
                "localhost://UsersAI/self/.AppData",
                "manifest_capability_denied",
            ),
            ("localhost://UsersAI/self", "manifest_capability_denied"),
            (
                "localhost://UsersAI/self/.AppData/Agents",
                "manifest_capability_denied",
            ),
            (journal_self, "manifest_capability_denied"),
        ] {
            for grant in &grants {
                let line = serde_json::json!({
                    "id": 68,
                    "request": {
                        "type": "resource_invoke",
                        "uri": uri,
                        "operation": "delete",
                        "token": grant,
                        "body": {},
                    }
                })
                .to_string();
                let response = handle_request(&line, &Some(ctx.clone())).await.unwrap();
                assert_eq!(response["response"]["code"], refused, "delete {uri}");
            }
            // The signed ask lists write and read only, so delete is refused
            // before any grant can be approved. A delete ask on the root or
            // `.AppData` is refused first: that delete would remove the
            // signing key.
            let ask = serde_json::json!({
                "id": 69,
                "request": {
                    "type": "request_capability",
                    "resource": uri,
                    "action": "delete",
                    "reason": "test",
                }
            })
            .to_string();
            let asked = handle_request(&ask, &Some(ctx.clone())).await.unwrap();
            let ask_refused = if uri == "localhost://UsersAI/self"
                || uri == "localhost://UsersAI/self/.AppData"
            {
                "operation_not_allowed"
            } else {
                "manifest_capability_denied"
            };
            assert_eq!(asked["response"]["code"], ask_refused, "{uri}");
        }
        // Delete is outside the ask's actions, so the manifest refuses the
        // invoke. The provider sees no request.
        let delete = bridge_token(&ctx, &journal, Action::Delete);
        let line = serde_json::json!({
            "id": 70,
            "request": {
                "type": "resource_invoke",
                "uri": journal_self,
                "operation": "delete",
                "token": delete,
                "body": {},
            }
        })
        .to_string();
        let response = handle_request(&line, &Some(ctx.clone())).await.unwrap();
        assert_eq!(response["response"]["code"], "manifest_capability_denied");
        assert!(provider.requests().await.is_empty());
        assert!(journal_path(&temp, &journal).is_file());
        assert!(temp.path().join("UsersAI").is_dir());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_revision_conflict_is_audited_as_a_conflict() {
        let (_temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let outcomes = |ctx: &BridgeContext| -> Vec<String> {
            ctx.pending_store
                .audit_log()
                .recent_events(100)
                .iter()
                .filter_map(|event| match event {
                    elastos_runtime::primitives::audit::AuditEvent::Custom {
                        event_type,
                        details,
                    } if event_type == "component.invoke.completed" => {
                        details["outcome"].as_str().map(str::to_string)
                    }
                    _ => None,
                })
                .collect()
        };
        let first = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(first["response"]["result"]["status"], "ok");
        assert_eq!(outcomes(&ctx), vec!["ok".to_string()]);
        let stale = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v2",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(stale["response"]["result"]["code"], "revision_conflict");
        assert_eq!(
            outcomes(&ctx),
            // Newest first.
            vec!["conflict".to_string(), "ok".to_string()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preconditions_are_optional_outside_agents_and_honoured_when_sent() {
        let (_temp, mut ctx, _object_uri) = journal_context("person:local:journal-owner");
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        let state = format!("{root}/.AppData/LocalHost/Chat/state.json");
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let uri = "localhost://Users/self/.AppData/LocalHost/Chat/state.json";
        let blind = journal_write(&ctx, &state, uri, b"one", serde_json::json!({})).await;
        assert_eq!(blind["response"]["result"]["status"], "ok");
        let rev_one = blind["response"]["result"]["data"]["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let again = journal_write(&ctx, &state, uri, b"two", serde_json::json!({})).await;
        assert_eq!(again["response"]["result"]["status"], "ok");
        let exists = journal_write(
            &ctx,
            &state,
            uri,
            b"x",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(exists["response"]["result"]["code"], "revision_conflict");
        let stale = journal_write(
            &ctx,
            &state,
            uri,
            b"x",
            serde_json::json!({ "if_revision": rev_one }),
        )
        .await;
        assert_eq!(stale["response"]["result"]["code"], "revision_conflict");
        let rev_two = crate::auth::principal_root_object_revision(
            "person:local:journal-owner",
            &state,
            b"two",
        );
        let current = journal_write(
            &ctx,
            &state,
            uri,
            b"three",
            serde_json::json!({ "if_revision": rev_two }),
        )
        .await;
        assert_eq!(current["response"]["result"]["status"], "ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_malformed_precondition_is_refused_before_storage() {
        let (temp, mut ctx, _object_uri) = journal_context("person:local:journal-owner");
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        let state = format!("{root}/.AppData/LocalHost/Chat/state.json");
        ctx.manifest_capabilities = any_action(vec![format!("{root}/*")]);
        let uri = "localhost://Users/self/.AppData/LocalHost/Chat/state.json";
        for precondition in [
            serde_json::json!({ "create_only": true, "if_revision": "\"abc\"" }),
            serde_json::json!({ "create_only": "yes" }),
            serde_json::json!({ "if_revision": 7 }),
            serde_json::json!({ "if_revision": "" }),
            serde_json::json!({ "append": true, "if_revision": "\"abc\"" }),
            serde_json::json!({ "append": true, "create_only": true }),
        ] {
            let response = journal_write(&ctx, &state, uri, b"x", precondition.clone()).await;
            assert_eq!(
                response["response"]["code"], "invalid_content",
                "{precondition}"
            );
            assert!(!journal_path(&temp, &state).exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_read_returns_the_revision_the_next_write_needs() {
        let (_temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let first = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        let written = first["response"]["result"]["data"]["revision"].clone();
        assert!(
            written.as_str().is_some_and(|rev| rev.len() == 66),
            "{written}"
        );
        let token = bridge_token(&ctx, &object_uri, Action::Read);
        let read = handle_request(
            &journal_read_line(62, JOURNAL_SELF_URI, token),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(read["response"]["result"]["data"]["revision"], written);
        let next = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v2",
            serde_json::json!({ "if_revision": written }),
        )
        .await;
        assert_eq!(next["response"]["result"]["status"], "ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ranged_window_revision_acceptance() {
        let (_temp, ctx, uri) = journal_context("person:local:journal-owner");
        let written = journal_write(
            &ctx,
            &uri,
            JOURNAL_SELF_URI,
            b"0123456789abcdef",
            serde_json::json!({"create_only":true}),
        )
        .await;
        let revision = written["response"]["result"]["data"]["revision"].clone();
        for (offset, expected) in [(4, &b"456"[..]), (14, b"ef"), (16, b"")] {
            let token = bridge_token(&ctx, &uri, Action::Read);
            let mut line: serde_json::Value =
                serde_json::from_str(&journal_read_line(90, JOURNAL_SELF_URI, token)).unwrap();
            line["request"]["body"] = serde_json::json!({"offset":offset,"length":3,"ranged":true,"check_revision":true,"if_revision":revision});
            let read = handle_request(&line.to_string(), &Some(ctx.clone()))
                .await
                .unwrap();
            let data = &read["response"]["result"]["data"];
            assert_eq!(data["revision"], revision, "{read}");
            assert_eq!(data["content"], super::read_content_value(expected, true));
            line["request"]["body"]["if_revision"] = serde_json::json!("old");
            let stale = handle_request(&line.to_string(), &Some(ctx.clone()))
                .await
                .unwrap();
            assert_eq!(stale["response"]["result"]["code"], "stale_revision");
            assert!(stale["response"]["result"].get("data").is_none());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ranged_whole_object_limit_before_open() {
        let (temp, ctx, uri) = journal_context("person:local:journal-owner");
        let path = journal_path(&temp, &uri);
        crate::auth::write_principal_root_object(
            temp.path(),
            "person:local:journal-owner",
            &crate::auth::principal_localhost_root("person:local:journal-owner"),
            &uri,
            &path,
            &vec![b'x'; 16 * 1024 * 1024 + 17],
        )
        .unwrap();
        for checked in [false, true] {
            let token = bridge_token(&ctx, &uri, Action::Read);
            let mut line: serde_json::Value =
                serde_json::from_str(&journal_read_line(91, JOURNAL_SELF_URI, token)).unwrap();
            line["request"]["body"] =
                serde_json::json!({"ranged":true,"check_revision":checked,"offset":4,"length":3});
            crate::object_store::take_protected_read_bytes();
            let read = handle_request(&line.to_string(), &Some(ctx.clone()))
                .await
                .unwrap();
            assert_eq!(read["response"]["result"]["code"], "invalid", "{read}");
            assert_eq!(read["response"]["result"]["message"],
                "ranged read of a whole-object store is limited to 16 MiB until a chunked format exists");
            assert_eq!(crate::object_store::take_protected_read_bytes(), 0);
            assert!(crate::auth::principal_object_io::reads(temp.path()).is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ranged_invalid_bounds_before_open() {
        let (temp, ctx, uri) = journal_context("person:local:journal-owner");
        for (body, message) in [
            (
                serde_json::json!({"ranged":true,"length":0}),
                "length is outside 1..=16 MiB",
            ),
            (
                serde_json::json!({"ranged":true,"length":16777217}),
                "length is outside 1..=16 MiB",
            ),
            (
                serde_json::json!({"ranged":true}),
                "length is outside 1..=16 MiB",
            ),
            (
                serde_json::json!({"ranged":true,"offset":u64::MAX,"length":1}),
                "offset + length overflow",
            ),
            (
                serde_json::json!({"ranged":true,"offset":"bad","length":1}),
                "offset is not a u64",
            ),
        ] {
            let token = bridge_token(&ctx, &uri, Action::Read);
            let mut line: serde_json::Value =
                serde_json::from_str(&journal_read_line(92, JOURNAL_SELF_URI, token)).unwrap();
            line["request"]["body"] = body;
            crate::object_store::take_protected_read_bytes();
            let read = handle_request(&line.to_string(), &Some(ctx.clone()))
                .await
                .unwrap();
            assert_eq!(read["response"]["result"]["code"], "invalid", "{read}");
            assert_eq!(read["response"]["result"]["message"], message);
            assert_eq!(crate::object_store::take_protected_read_bytes(), 0);
            assert!(crate::auth::principal_object_io::reads(temp.path()).is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn protected_growth_after_preflight_is_bounded() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                super::READ_PREFLIGHT_GAP.with(|slot| *slot.borrow_mut() = None);
            }
        }
        let _clear = Clear;
        for ranged in [false, true] {
            for grow_on in [1, 2] {
                let (temp, ctx, uri) = journal_context("person:local:journal-owner");
                journal_write(
                    &ctx,
                    &uri,
                    JOURNAL_SELF_URI,
                    b"small",
                    serde_json::json!({"create_only":true}),
                )
                .await;
                let path = journal_path(&temp, &uri);
                let root = crate::auth::principal_localhost_root("person:local:journal-owner");
                let max_plain = if ranged {
                    super::WHOLE_OBJECT_RANGED_MAX_BYTES
                } else {
                    64
                };
                let max_envelope = (max_plain + 16).div_ceil(3) * 4
                    + ("person:local:journal-owner".len() + root.len() + uri.len() + 4096) as u64;
                let data_dir = temp.path().to_path_buf();
                let gap_uri = uri.clone();
                let mut calls = 0;
                super::READ_PREFLIGHT_GAP.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move || {
                        calls += 1;
                        if calls == grow_on {
                            crate::auth::write_principal_root_object(
                                &data_dir,
                                "person:local:journal-owner",
                                &root,
                                &gap_uri,
                                &path,
                                &vec![b'x'; max_plain as usize + 8192],
                            )
                            .unwrap();
                            crate::object_store::take_protected_read_bytes();
                        }
                    }))
                });
                let token = bridge_token(&ctx, &uri, Action::Read);
                let mut line: serde_json::Value =
                    serde_json::from_str(&journal_read_line(95, JOURNAL_SELF_URI, token)).unwrap();
                line["request"]["body"] =
                    serde_json::json!({"ranged":ranged,"check_revision":true,"length":64});
                crate::object_store::take_protected_read_bytes();
                let read = handle_request(&line.to_string(), &Some(ctx)).await.unwrap();
                let bytes = crate::object_store::take_protected_read_bytes();
                assert!(
                    bytes <= max_envelope + 1,
                    "read {bytes} bytes with cap {max_envelope}; ranged={ranged}, read={grow_on}"
                );
                assert_eq!(read["response"]["result"]["code"], "invalid", "{read}");
                assert_eq!(
                    read["response"]["result"]["message"],
                    if ranged {
                        super::WHOLE_OBJECT_RANGED_LIMIT_MSG
                    } else {
                        "object is over the read cap"
                    }
                );
                super::READ_PREFLIGHT_GAP.with(|slot| *slot.borrow_mut() = None);
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_parameter_types_are_refused_before_open() {
        let (temp, ctx, uri) = journal_context("person:local:journal-owner");
        for (key, values, message) in [
            (
                "ranged",
                vec![
                    serde_json::json!("yes"),
                    serde_json::json!(1),
                    serde_json::json!([]),
                ],
                "ranged must be a boolean",
            ),
            (
                "if_revision",
                vec![
                    serde_json::json!(""),
                    serde_json::json!(123),
                    serde_json::json!(true),
                    serde_json::json!({}),
                ],
                "if_revision must be a non-empty string",
            ),
        ] {
            for value in values {
                let token = bridge_token(&ctx, &uri, Action::Read);
                let mut line: serde_json::Value =
                    serde_json::from_str(&journal_read_line(96, JOURNAL_SELF_URI, token)).unwrap();
                line["request"]["body"] = serde_json::json!({key:value});
                let read = handle_request(&line.to_string(), &Some(ctx.clone()))
                    .await
                    .unwrap();
                assert_eq!(read["response"]["result"]["code"], "invalid", "{read}");
                assert_eq!(read["response"]["result"]["message"], message);
                assert!(crate::auth::principal_root_object_opens(temp.path()).is_empty());
                assert!(crate::auth::principal_object_io::reads(temp.path()).is_empty());
            }
        }
    }

    #[test]
    fn launch_reads_refuse_range_and_revision_parameters() {
        let base = bridge_context();
        let one = launched(&base, "core-one", &[("notes/abc.txt", b"abc")]);
        for body in [
            serde_json::json!({"ranged":true}),
            serde_json::json!({"ranged":"yes"}),
            serde_json::json!({"ranged":1}),
            serde_json::json!({"ranged":[]}),
            serde_json::json!({"if_revision":""}),
            serde_json::json!({"if_revision":"old"}),
            serde_json::json!({"if_revision":123}),
        ] {
            let mut request = body;
            request["path"] = serde_json::json!("elastos://launch/content/notes/abc.txt");
            let response = super::launch_response(one.launch.as_deref(), "read", &request);
            assert_eq!(response["code"], "invalid", "{response}");
            assert_eq!(response["message"], "launch reads use max_bytes");
        }
    }

    /// A read that asks for the check reads the object twice. A change
    /// between those reads ends as `revision_conflict`.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_change_during_a_checked_read_does_not_end_ok() {
        struct ClearGap;
        impl Drop for ClearGap {
            fn drop(&mut self) {
                super::set_read_revision_gap(None);
            }
        }
        let _clear = ClearGap;
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let written = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            b"journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(written["response"]["result"]["status"], "ok");
        let path = journal_path(&temp, &object_uri);
        let journal_reads = |path: &std::path::Path| {
            crate::auth::principal_object_io::reads(temp.path())
                .iter()
                .filter(|read| read.as_path() == path)
                .count()
        };
        let before = journal_reads(&path);
        let token = bridge_token(&ctx, &object_uri, Action::Read);
        let plain = handle_request(
            &journal_read_line(70, JOURNAL_SELF_URI, token.clone()),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(plain["response"]["result"]["status"], "ok");
        assert_eq!(
            journal_reads(&path) - before,
            1,
            "a read without the check reads the object once"
        );
        let before = journal_reads(&path);
        let checked = handle_request(
            &journal_checked_read_line(71, JOURNAL_SELF_URI, token.clone()),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(checked["response"]["result"]["status"], "ok");
        assert_eq!(
            journal_reads(&path) - before,
            2,
            "the check reads the object and reads it again"
        );
        for ranged in [false, true] {
            let data_dir = temp.path().to_path_buf();
            let gap_uri = object_uri.clone();
            let gap_path = path.clone();
            super::set_read_revision_gap(Some((
                temp.path().to_path_buf(),
                Box::new(move || {
                    crate::auth::write_principal_root_object(
                        &data_dir,
                        "person:local:journal-owner",
                        &crate::auth::principal_localhost_root("person:local:journal-owner"),
                        &gap_uri,
                        &gap_path,
                        if ranged { b"journal v3" } else { b"journal v2" },
                    )
                    .expect("the object changes between the two reads");
                }),
            )));
            let mut line: serde_json::Value = serde_json::from_str(&journal_checked_read_line(
                72,
                JOURNAL_SELF_URI,
                token.clone(),
            ))
            .unwrap();
            if ranged {
                line["request"]["body"]["ranged"] = serde_json::json!(true);
                line["request"]["body"]["offset"] = serde_json::json!(4);
                line["request"]["body"]["length"] = serde_json::json!(3);
            }
            let changed = handle_request(&line.to_string(), &Some(ctx.clone()))
                .await
                .unwrap();
            assert_eq!(changed["response"]["result"]["status"], "error");
            assert_eq!(changed["response"]["result"]["code"], "revision_conflict");
            assert_eq!(
                changed["response"]["result"]["message"],
                "the object changed during the read"
            );
        }

        // Changing the file to an oversized object must stop the second read
        // at preflight, rather than hitting the body cap after opening it.
        let data_dir = temp.path().to_path_buf();
        let gap_uri = object_uri.clone();
        let gap_path = path.clone();
        super::set_read_revision_gap(Some((
            data_dir.clone(),
            Box::new(move || {
                crate::auth::write_principal_root_object(
                    &data_dir,
                    "person:local:journal-owner",
                    &crate::auth::principal_localhost_root("person:local:journal-owner"),
                    &gap_uri,
                    &gap_path,
                    &vec![b'x'; super::WHOLE_OBJECT_RANGED_MAX_BYTES as usize + 1],
                )
                .unwrap();
            }),
        )));
        let before = journal_reads(&path);
        let mut line: serde_json::Value =
            serde_json::from_str(&journal_checked_read_line(73, JOURNAL_SELF_URI, token)).unwrap();
        line["request"]["body"] =
            serde_json::json!({"ranged":true,"check_revision":true,"offset":4,"length":3});
        let read = handle_request(&line.to_string(), &Some(ctx)).await.unwrap();
        assert_eq!(read["response"]["result"]["code"], "invalid", "{read}");
        assert_eq!(
            read["response"]["result"]["message"],
            super::WHOLE_OBJECT_RANGED_LIMIT_MSG
        );
        assert_eq!(journal_reads(&path) - before, 1);
    }

    /// Bytes cross the bridge as a JSON number array: up to four characters per
    /// byte ("255,"). The guest journal cap (capsules/agent-host/JOURNAL.md) must fit inside
    /// MAX_RESOURCE_FRAME_BYTES even when every byte is 0xFF.
    #[cfg(unix)]
    const JOURNAL_CAP_BYTES: usize = 192 * 1024;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_worst_case_journal_at_the_cap_fits_through_the_bridge() {
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let full = vec![0xFF_u8; JOURNAL_CAP_BYTES];
        let response = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            &full,
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(response["response"]["result"]["status"], "ok");
        let root = crate::auth::principal_localhost_root("person:local:journal-owner");
        assert_eq!(
            crate::auth::read_principal_root_object(
                temp.path(),
                "person:local:journal-owner",
                &root,
                &object_uri,
                &journal_path(&temp, &object_uri),
            )
            .unwrap(),
            full
        );
        // The earlier 256 KiB cap does not fit: the frame is refused before storage.
        let (temp, ctx, object_uri) = journal_context("person:local:journal-owner");
        let response = journal_write(
            &ctx,
            &object_uri,
            JOURNAL_SELF_URI,
            &vec![0xFF_u8; 256 * 1024],
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(response["response"]["code"], "request_too_large");
        assert!(!journal_path(&temp, &object_uri).exists());
    }

    #[tokio::test]
    async fn resource_invoke_localhost_uses_envelope_token_and_redacts_body_token() {
        let ctx = bridge_context();
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let preview = resource_invoke_dispatch(
            &serde_json::json!({
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "body": {
                    "path": uri,
                    "token": "body-token-must-not-reach-provider"
                }
            }),
            None,
            None,
        )
        .unwrap();
        let token = bridge_token(&ctx, &preview.resource, Action::Read);
        let line = serde_json::json!({
            "id": 31,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": token,
                "body": {
                    "path": uri,
                    "token": "body-token-must-not-reach-provider"
                }
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("resource invoke should dispatch through provider");

        assert_eq!(response["id"], 31);
        assert_eq!(response["response"]["type"], "resource_result");
        assert_eq!(response["response"]["result"]["status"], "ok");
        let requests = provider.requests().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["op"], "read");
        assert_eq!(requests[0]["path"], uri);
        assert!(
            requests[0].get("token").is_none(),
            "localhost provider body token must be redacted before provider dispatch"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn resource_invoke_refuses_bare_user_area_roots_before_provider() {
        let data = stored_human_dir("person:local:active");
        let mut ctx = bridge_context();
        ctx.principal_id = Some("person:local:active".to_string());
        ctx.data_dir = Some(data.path().to_path_buf());
        ctx.manifest_capabilities = any_action(vec![
            "localhost://Users".to_string(),
            "localhost://UsersAI".to_string(),
            "localhost://Users/self".to_string(),
        ]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");

        for area in ["Users", "UsersAI"] {
            let root = format!("localhost://{area}");
            let spellings = [
                root.clone(),
                format!("{root}/"),
                format!("{root}/."),
                format!("{root}/./"),
                format!("{root}//."),
                format!("{root}/./."),
                format!("{root}/x/.."),
                format!("{root}/self/.."),
                format!("{root}/ /"),
                format!("{root}/\t/"),
                format!("{root}// /"),
                format!("{root}/./ /"),
            ];
            for (operation, action) in [("list", Action::Read), ("delete", Action::Delete)] {
                let token = bridge_token(&ctx, &root, action);
                for (uri, body, spelling) in spellings
                    .iter()
                    .flat_map(|spelling| {
                        [
                            (
                                spelling.clone(),
                                serde_json::json!({"recursive": true}),
                                spelling.clone(),
                            ),
                            (
                                "localhost://Local/SharedByLocalUsersAndBots/Home/harmless"
                                    .to_string(),
                                serde_json::json!({"path": spelling, "recursive": true}),
                                spelling.clone(),
                            ),
                        ]
                    })
                    .chain(["/.", "/ /", "/\t/", "// /", "/./ /"].map(|suffix| {
                        let spelling = format!("{area}{suffix}");
                        (
                            "localhost://Local/SharedByLocalUsersAndBots/Home/harmless".to_string(),
                            serde_json::json!({"path": spelling, "recursive": true}),
                            spelling,
                        )
                    }))
                {
                    let line = serde_json::json!({
                        "id": 41,
                        "request": {
                            "type": "resource_invoke",
                            "uri": uri,
                            "operation": operation,
                            "token": token.clone(),
                            "body": body,
                        }
                    })
                    .to_string();
                    let response = handle_request(&line, &Some(ctx.clone()))
                        .await
                        .expect("bare area root refusal should produce a bridge response");

                    assert_eq!(
                        response["response"]["code"], "invalid_resource_invoke",
                        "{spelling}"
                    );
                    assert_eq!(
                        response["response"]["message"],
                        if spelling.split('/').any(|segment| segment == "..") {
                            "localhost paths cannot contain .."
                        } else {
                            "Capsules cannot access a localhost user area root"
                        },
                        "{spelling}"
                    );
                    assert!(
                        provider.requests().await.is_empty(),
                        "{spelling} must not reach the localhost provider"
                    );
                }
            }
        }

        let own_root = "localhost://Users/self";
        let principal_root = crate::auth::principal_localhost_root("person:local:active");
        let line = serde_json::json!({
            "id": 42,
            "request": {
                "type": "resource_invoke",
                "uri": own_root,
                "operation": "list",
                "token": bridge_token(&ctx, &principal_root, Action::Read),
                "body": {},
            }
        })
        .to_string();
        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("own root listing should produce a bridge response");
        assert_eq!(response["response"]["type"], "resource_result");
        let requests = provider.requests().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["path"], principal_root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn launched_agent_parent_path_is_refused_at_the_manifest_ceiling() {
        let home = tempfile::tempdir().unwrap();
        let owner = "person:local:owner";
        crate::auth::store_test_human_principal(home.path(), owner);
        let agent = crate::agents::tests::plant_for_dispatch(home.path(), owner, owner);
        let (mut ctx, provider) = submit_plan_bridge(home.path(), &agent).await;
        let resource = "localhost://Public/../../outside.txt";
        let line = serde_json::json!({
            "id": 43,
            "request": {"type": "request_capability", "resource": resource, "action": "read"}
        })
        .to_string();

        // Even an exact manifest entry cannot turn a parent path into a grant.
        for (bound, code, message) in [
            (
                "localhost://Public/allowed/*",
                "manifest_capability_denied",
                format!("capsule manifest does not declare authority for {resource}"),
            ),
            (
                resource,
                "principal_context_required",
                "localhost paths cannot contain ..".to_string(),
            ),
        ] {
            ctx.manifest_capabilities = vec![bound.into()];
            let attached = handle_remote_request_with_audit_dir(
                &line,
                "http://127.0.0.1:12345",
                "client-token",
                &ctx.capsule_id,
                &ctx.manifest_capabilities,
                Some(&agent),
                Some(home.path()),
            )
            .await
            .unwrap();
            let local = handle_request(&line, &Some(ctx.clone())).await.unwrap();
            for reply in [attached, local] {
                assert_eq!(reply["response"]["type"], "error");
                assert_eq!(reply["response"]["code"], code, "{reply}");
                assert_eq!(reply["response"]["message"], message);
            }
            assert!(ctx.pending_store.list_pending().await.is_empty());
            assert!(provider.requests().await.is_empty());
        }
    }

    #[tokio::test]
    async fn capability_request_refuses_bare_user_area_roots_before_pending() {
        let mut ctx = bridge_context();
        ctx.principal_id = Some("person:local:active".to_string());
        ctx.manifest_capabilities = any_action(vec![
            "localhost://Users".to_string(),
            "localhost://UsersAI".to_string(),
        ]);
        let pending_store = ctx.pending_store.clone();

        for resource in [
            "localhost://Users",
            "localhost://Users/",
            "localhost://Users/.",
            "localhost://Users/./",
            "localhost://Users//.",
            "localhost://Users/./.",
            "localhost://Users/x/..",
            "localhost://Users/self/..",
            "localhost://UsersAI",
            "localhost://UsersAI/",
            "localhost://UsersAI/.",
            "localhost://UsersAI/./",
            "localhost://UsersAI//.",
            "localhost://UsersAI/./.",
            "localhost://UsersAI/x/..",
            "localhost://UsersAI/self/..",
        ] {
            let line = serde_json::json!({
                "id": 43,
                "request": {
                    "type": "request_capability",
                    "resource": resource,
                    "action": "read",
                }
            })
            .to_string();
            let response = handle_request(&line, &Some(ctx.clone()))
                .await
                .expect("bare area root refusal should produce a bridge response");
            assert_eq!(
                response["response"]["code"], "principal_context_required",
                "{resource}"
            );
            assert_eq!(
                response["response"]["message"],
                if resource.split('/').any(|segment| segment == "..") {
                    "localhost paths cannot contain .."
                } else {
                    "Capsules cannot access a localhost user area root"
                },
                "{resource}"
            );
            assert!(pending_store.list_pending().await.is_empty());
        }
    }

    /// Nobody could answer for the folders of several people, so the app hears
    /// that at once and no request waits.
    #[tokio::test]
    async fn capability_request_refuses_the_folders_of_several_people_before_pending() {
        for person in [None, Some("person:local:active".to_string())] {
            let mut ctx = bridge_context();
            ctx.principal_id = person;
            ctx.manifest_capabilities = any_action(vec![
                "localhost://Users/*".to_string(),
                "elastos://Users/*".to_string(),
            ]);
            // The Bus itself knows no `localhost://Users` but the person's own.
            for (resource, code) in [
                ("localhost://Users/*", "principal_context_required"),
                ("localhost://Users//./*", "principal_context_required"),
                ("elastos://Users/*", "denied"),
            ] {
                let request = serde_json::json!({
                    "type": "request_capability", "resource": resource, "action": "read",
                });
                let line = serde_json::json!({"id": 44, "request": request}).to_string();
                let asker = Some(ctx.clone());
                let asked = handle_request(&line, &asker);
                let within = std::time::Duration::from_secs(10);
                let answer = tokio::time::timeout(within, asked).await.unwrap().unwrap();
                assert_eq!(answer["response"]["code"], code, "{answer}");
                if code == "denied" {
                    assert_eq!(
                        answer["response"]["message"],
                        "an app can ask for the folder of one person only, not for several at once"
                    );
                }
                assert!(ctx.pending_store.list_pending().await.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn resource_invoke_refuses_user_area_roots_with_a_grant() {
        let mut ctx = bridge_context();
        let grant = "localhost://UsersAI/*";
        // The fork turns a bare area spelling into `localhost://UsersAI`
        // before the manifest ceiling is read (A5), so the ceiling also names
        // the bare area: the request then passes the ceiling and is refused by
        // the area guard, the refusal this row is about.
        ctx.manifest_capabilities =
            any_action(vec![grant.to_string(), "localhost://UsersAI".to_string()]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let root = "localhost://UsersAI/ /";

        for (operation, action) in [("list", Action::Read), ("delete", Action::Delete)] {
            let token = bridge_token(&ctx, grant, action);
            assert!(manifest_allows_resource(
                &ctx.manifest_capabilities,
                root,
                &action.to_string(),
                ctx.principal_id.as_deref(),
                ctx.data_dir.as_deref(),
            ));
            ctx.capability_manager
                .validate(
                    &crate::app_grant_id::grant_behind(&token).unwrap(),
                    &ctx.capsule_id,
                    action,
                    &ResourceId::new(root),
                    None,
                )
                .await
                .expect("fixture token is valid");
            for (uri, body) in [
                (root, serde_json::json!({"recursive": true})),
                // A target outside the user areas, so only the body path names
                // the area root (a `UsersAI/...` target needs a launch principal).
                (
                    "localhost://Local/SharedByLocalUsersAndBots/Home/harmless",
                    serde_json::json!({"path": root, "recursive": true}),
                ),
            ] {
                let line = serde_json::json!({
                    "id": 47,
                    "request": {
                        "type": "resource_invoke", "uri": uri, "operation": operation,
                        "token": token, "body": body,
                    },
                })
                .to_string();
                let response = handle_request(&line, &Some(ctx.clone()))
                    .await
                    .expect("area refusal should produce a bridge response");
                assert_eq!(response["response"]["type"], "error");
                assert_eq!(response["response"]["code"], "invalid_resource_invoke");
                assert_eq!(
                    response["response"]["message"],
                    "Capsules cannot access a localhost user area root",
                    "{operation} {uri} with body {body}"
                );
                assert!(provider.requests().await.is_empty());
            }
        }
    }

    #[test]
    fn user_area_guard_refuses_whitespace_roots_after_each_parse() {
        for area in ["Users", "UsersAI"] {
            for suffix in [
                "/ /",
                "/\t/",
                "/\u{a0}/",
                "// /",
                "/. /",
                "/.\t/",
                "/.\u{a0}/",
                "//.\u{a0}/",
                "/.\u{3000}/",
                "/.\u{2028}/",
                "//. /",
                "/. //",
            ] {
                let raw = format!("localhost://{area}{suffix}");
                let once = rooted_localhost_uri(&raw).unwrap();
                let twice = rooted_localhost_uri(&once).unwrap();
                for (parses, resource) in [raw, once, twice].iter().enumerate() {
                    assert_eq!(
                        reject_localhost_user_area_root(resource).err().as_deref(),
                        Some("Capsules cannot access a localhost user area root"),
                        "{parses} parses: {resource:?}"
                    );
                }
            }
        }
        for area in ["Users", "UsersAI"] {
            for suffix in [
                "/agent-1/notes.md",
                "/ /x",
                "/. /x",
                "/my notes/a.md",
                "/ lead",
                "/trail /",
                "/ lead /",
                "/nested/. /x",
                "/person:local:abc",
                "/self",
                "/self/Documents",
                "/\u{200b}/",
            ] {
                let raw = format!("localhost://{area}{suffix}");
                let once = rooted_localhost_uri(&raw).unwrap();
                let twice = rooted_localhost_uri(&once).unwrap();
                for (parses, resource) in [raw, once, twice].iter().enumerate() {
                    assert_eq!(
                        reject_localhost_user_area_root(resource),
                        Ok(()),
                        "{parses} parses: {resource:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn resource_invoke_validates_canonical_operation_action_not_token_action() {
        let ctx = bridge_context();
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let write_token = bridge_token(&ctx, uri, Action::Write);
        let line = serde_json::json!({
            "id": 33,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": write_token,
                "body": {"path": uri}
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx.clone()))
            .await
            .expect("wrong action should produce a bridge response");

        assert_eq!(response["id"], 33);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "capability_denied");
        assert!(
            provider.requests().await.is_empty(),
            "wrong-action tokens must not reach the provider registry"
        );
        assert!(
            ctx.capability_manager
                .audit_log()
                .recent_events(10)
                .iter()
                .any(|event| matches!(
                    event,
                    elastos_runtime::primitives::audit::AuditEvent::CapabilityUse {
                        success: false,
                        ..
                    }
                )),
            "canonical action denial must be audited by the capability manager"
        );
    }

    #[tokio::test]
    async fn resource_invoke_enforces_manifest_capability_upper_bound() {
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = any_action(vec![
            "localhost://Local/SharedByLocalUsersAndBots/Home/allowed/*".to_string(),
        ]);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/denied/a.md";
        let read_token = bridge_token(&ctx, uri, Action::Read);
        let line = serde_json::json!({
            "id": 34,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "token": read_token,
                "body": {"path": uri}
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("manifest denial should produce a bridge response");

        assert_eq!(response["id"], 34);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "manifest_capability_denied");
        // The in-process path, for a manifest without asks: the sentence it
        // has always been, word for word.
        assert_eq!(
            response["response"]["message"],
            format!("capsule manifest does not declare authority for {uri}")
        );
        assert!(
            provider.requests().await.is_empty(),
            "manifest-denied component imports must not reach the provider registry"
        );
    }

    #[tokio::test]
    async fn resource_wallet_status_is_bounded_and_non_principal_specific() {
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = any_action(vec![WALLET_STATUS_RESOURCE.to_string()]);
        let provider = Arc::new(CapturingWalletProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let token = bridge_token(&ctx, WALLET_STATUS_RESOURCE, Action::Read);
        let line = serde_json::json!({
            "id": 37,
            "request": {
                "type": "resource_invoke",
                "uri": WALLET_STATUS_RESOURCE,
                "operation": "status",
                "token": token,
                "body": {
                    "principal_id": "caller-selected-principal",
                    "token": "caller-selected-local-token",
                    "request": {"op": "wallet_contract"}
                }
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("read-only Wallet status should produce a bridge response");

        assert_eq!(response["id"], 37);
        assert_eq!(response["response"]["type"], "resource_result");
        let requests = provider.requests().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0], serde_json::json!({"op": "status"}));
    }

    #[tokio::test]
    async fn component_bridge_wallet_contract_fails_before_provider_invocation() {
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = any_action(vec!["elastos://wallet/*".to_string()]);
        let provider = Arc::new(CapturingWalletProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let response = handle_component_resource_request(
            r#"{"id":35,"request":{"type":"resource_invoke","uri":"elastos://wallet/meta/status","operation":"wallet_contract","token":"caller-token","body":{"principal_id":"caller-selected-principal","request":{"operation":{"kind":"list_accounts"}}}}}"#,
            ctx,
        )
        .await
        .expect("component bridge should reject raw Wallet Bus dispatch");

        assert_eq!(response["id"], 35);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "invalid_resource_invoke");
        assert!(
            provider.requests().await.is_empty(),
            "raw component Wallet dispatch must not reach ProviderRegistry"
        );
    }

    #[tokio::test]
    async fn resource_bridge_refuses_non_object_body() {
        let ctx = bridge_context();
        let response = handle_request(
            r#"{"id":45,"request":{"type":"resource_invoke","uri":"elastos://chain/esc-mainnet/block_number","operation":"block_number","body":"a"}}"#,
            &Some(ctx),
        )
        .await
        .expect("resource bridge should refuse a non-object body");

        assert_eq!(response["id"], 45);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "invalid_resource_invoke");
    }

    #[tokio::test]
    async fn resource_wallet_operations_fail_before_provider_invocation() {
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = any_action(vec!["elastos://wallet/*".to_string()]);
        let provider = Arc::new(CapturingWalletProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");

        for (id, uri, operation) in [
            (38, "elastos://wallet/account/list", "accounts"),
            (39, "elastos://wallet/proof/challenge", "challenge"),
            (
                40,
                "elastos://wallet/eip155:20/sign/transaction_intent",
                "request_signature",
            ),
        ] {
            let line = serde_json::json!({
                "id": id,
                "request": {
                    "type": "resource_invoke",
                    "uri": uri,
                    "operation": operation,
                    "token": "caller-token",
                    "body": {
                        "principal_id": "caller-selected-principal",
                        "token": "caller-selected-local-token"
                    }
                }
            })
            .to_string();
            let response = handle_request(&line, &Some(ctx.clone()))
                .await
                .expect("Resource bridge should reject generic Wallet authority");

            assert_eq!(response["id"], id);
            assert_eq!(response["response"]["type"], "error");
            assert_eq!(response["response"]["code"], "invalid_resource_invoke");
        }

        assert!(
            provider.requests().await.is_empty(),
            "rejected Carrier Wallet operations must not reach ProviderRegistry"
        );
    }

    // A15-R slice 3: an admitted agent submits a plan through the existing Bus
    // v1 invoke. The Runtime writes one pending record bound to its own
    // identity and runs nothing.
    #[cfg(unix)]
    fn submit_record_files(data_dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(data_dir.join("inspect-actions")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|entry| {
                entry
                    .expect("record directory entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn read_submit_record(data_dir: &Path, request_id: &str) -> serde_json::Value {
        let path = data_dir
            .join("inspect-actions")
            .join(format!("{request_id}.json"));
        serde_json::from_slice(&std::fs::read(path).expect("stored record")).unwrap()
    }

    /// The shipped Agent Host manifest as it is on disk; the bridge checks
    /// its exact resource ceiling.
    #[cfg(unix)]
    fn submit_plan_host_manifest() -> elastos_common::CapsuleManifest {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/agent-host/capsule.json");
        serde_json::from_slice(&std::fs::read(path).expect("Agent Host manifest")).unwrap()
    }

    /// The submitted plan: one exact typed step plus whatever the row adds.
    #[cfg(unix)]
    fn submitted_plan(extra: serde_json::Value) -> serde_json::Value {
        let mut request = serde_json::json!({
            "path": "localhost://UsersAI/self/Documents/plan.md",
            "content": [112, 108, 97, 110],
        });
        if let Some(extra) = extra.as_object() {
            for (key, value) in extra {
                request[key] = value.clone();
            }
        }
        serde_json::json!({
            "steps": [{
                "scheme": "localhost",
                "operation": "write",
                "request": request,
            }],
        })
    }

    #[cfg(unix)]
    fn submit_agent_plan_line(id: u64, token: Option<&str>, plan: &serde_json::Value) -> String {
        serde_json::json!({
            "id": id,
            "request": {
                "type": "resource_invoke",
                "uri": "elastos://inspect/submit_agent_plan",
                "operation": "submit_agent_plan",
                "body": plan,
                "token": token,
            },
        })
        .to_string()
    }

    /// The Agent Host bridge over `data_dir`, acting as `principal`.
    #[cfg(unix)]
    async fn submit_plan_bridge(
        data_dir: &Path,
        principal: &str,
    ) -> (BridgeContext, Arc<CapturingProvider>) {
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal.to_string());
        ctx.principal_did = crate::agents::agent_did_for_principal(data_dir, principal).unwrap();
        ctx.capsule_id = "component-7c1b2a4d".to_string();
        // The Runtime supplies the activation id; it is not read from the Bus
        // identity field.
        ctx.session_id = ctx.capsule_id.clone();
        ctx.data_dir = Some(data_dir.to_path_buf());
        ctx.manifest_capabilities = submit_plan_host_manifest().resource_authority_bounds();
        // This bridge has no running Runtime row. Bind one so the later
        // dispatch is an open instance, the same helper other plan tests use.
        let capsule = ctx.capsule_id.clone();
        crate::runtime::Runtime::bind_detached_plan_for_test(&mut ctx, &capsule, principal);
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        (ctx, provider)
    }

    /// A Home with agents on and one stored agent, and that agent's bridge:
    /// (home, bridge, provider, requesting agent, owner). `None` in a build
    /// without agents.
    #[cfg(unix)]
    async fn submit_agent_plan_context() -> Option<(
        crate::agents::tests::Home,
        BridgeContext,
        Arc<CapturingProvider>,
        String,
        String,
    )> {
        let (home, agents) =
            crate::agents::tests::home_with_agents_if_built(1, "bafkreia15rs3host")?;
        let requester = agents[0].clone();
        let owner = home.owner.principal_id.clone();
        let (ctx, provider) = submit_plan_bridge(home.path(), &requester).await;
        Some((home, ctx, provider, requester, owner))
    }

    /// The guest bridge, without the test provider in the type.
    #[cfg(unix)]
    pub(crate) async fn open_submit_agent_plan(
    ) -> Option<(crate::agents::tests::Home, BridgeContext, String, String)> {
        let (home, ctx, _provider, requester, owner) = submit_agent_plan_context().await?;
        Some((home, ctx, requester, owner))
    }

    /// A granted submission of `plan` by the bridge's principal.
    #[cfg(unix)]
    pub(crate) async fn submit_with_write(
        ctx: &BridgeContext,
        id: u64,
        plan: &serde_json::Value,
    ) -> serde_json::Value {
        let token = bridge_token(ctx, "elastos://inspect/submit_agent_plan", Action::Write);
        handle_request(
            &submit_agent_plan_line(id, Some(&token), plan),
            &Some(ctx.clone()),
        )
        .await
        .unwrap()
    }

    /// The stored Agent guest writes and reads its own task journal before it
    /// submits the planner's exact one-step plan through the same bridge.
    #[cfg(unix)]
    pub(crate) async fn a15r_guest_journal_and_submit(
        data_dir: &Path,
        agent: &str,
        alias: &str,
        plan: &serde_json::Value,
    ) -> (serde_json::Value, String, BridgeContext) {
        let (ctx, provider) = submit_plan_bridge(data_dir, agent).await;
        let scoped = scope_current_user_alias(alias, Some(agent), Some(data_dir)).unwrap();
        assert!(scoped.starts_with("localhost://UsersAI/"));
        assert!(scope_current_user_alias(
            "localhost://Users/self/.AppData/Agents/agent-host/tasks/demo/journal",
            Some(agent),
            Some(data_dir),
        )
        .is_err());
        let written = journal_write(
            &ctx,
            &scoped,
            alias,
            b"agent journal v1",
            serde_json::json!({ "create_only": true }),
        )
        .await;
        assert_eq!(written["response"]["result"]["status"], "ok", "{written}");
        let read = handle_request(
            &journal_read_line(61, alias, bridge_token(&ctx, &scoped, Action::Read)),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(read["response"]["result"]["status"], "ok", "{read}");
        assert_eq!(
            read["response"]["result"]["data"]["content"],
            serde_json::json!(b"agent journal v1"),
        );
        let response = submit_with_write(&ctx, 81, plan).await;
        assert_eq!(
            response["response"]["type"], "resource_result",
            "{response}"
        );
        assert!(provider.requests().await.is_empty());
        (response, scoped, ctx)
    }

    /// The submission is refused for `reason`; no record is written and no
    /// provider is reached.
    #[cfg(unix)]
    async fn assert_submit_refused(
        response: &serde_json::Value,
        ctx: &BridgeContext,
        provider: &CapturingProvider,
        reason: &str,
    ) {
        assert_eq!(
            response["response"]["code"], "submit_agent_plan_refused",
            "{response}"
        );
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(message.contains(reason), "refused for {reason}: {response}");
        assert!(
            submit_record_files(ctx.data_dir.as_deref().unwrap()).is_empty(),
            "a refused submission writes no record"
        );
        assert!(
            provider.requests().await.is_empty(),
            "a refused submission reaches no provider"
        );
    }

    /// A build without agents admits no agent, so an agent record in the
    /// sign-in file is refused and nothing is stored.
    #[cfg(unix)]
    async fn assert_refused_without_agents_built() {
        let temp = tempfile::tempdir().unwrap();
        let agent = crate::auth::valid_agent::plant(temp.path());
        let (ctx, provider) = submit_plan_bridge(temp.path(), &agent.principal_id).await;
        let response = submit_with_write(&ctx, 70, &submitted_plan(serde_json::json!({}))).await;
        assert_submit_refused(&response, &ctx, &provider, crate::agents::FEATURE_OFF).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u14_plan_is_signed_by_the_stored_agent() {
        use crate::signature_envelope::{verify_envelope, SignaturePolicy};
        let Some((home, ctx, provider, agent, owner)) = submit_agent_plan_context().await else {
            return assert_refused_without_agents_built().await;
        };
        let did = crate::agents::agent_did_for_principal(home.path(), &agent)
            .unwrap()
            .unwrap();
        let plan = submitted_plan(serde_json::json!({"label": "Notes: Tuesday 🌿"}));
        let response = submit_with_write(&ctx, 71, &plan).await;
        let data = &response["response"]["result"]["data"];
        assert_eq!(data["status"], "pending", "{response}");
        assert_eq!(data["agent_envelope"]["signer_did"], did);
        let record = read_submit_record(home.path(), data["request_id"].as_str().unwrap());
        assert_eq!(record["agent_envelope"], data["agent_envelope"]);
        let policy = SignaturePolicy {
            required: &["ed25519"],
            optional: &[],
        };
        let (bytes, signer) = verify_envelope(
            &serde_json::to_vec(&record["agent_envelope"]).unwrap(),
            "elastos.agent.plan.v1",
            &policy,
        )
        .unwrap();
        assert_eq!(signer, did);
        let signed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            signed,
            serde_json::json!({
                "owner_id": owner, "requester_id": agent, "capsule_id": ctx.capsule_id,
                "session_id": ctx.session_id, "plan": plan, "submitted_at": record["created_at"]
            })
        );
        assert!(provider.requests().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u14_grant_checks_the_activation_before_spending() {
        let Some((_home, ctx, provider, _, _)) = submit_agent_plan_context().await else {
            return assert_refused_without_agents_built().await;
        };
        let uri = "elastos://inspect/submit_agent_plan";
        let token = ctx.capability_manager.grant_for_principal_did(
            &ctx.capsule_id,
            ctx.principal_did.clone(),
            ResourceId::new(uri),
            Action::Write,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        );
        let line = submit_agent_plan_line(
            74,
            Some(&encode_bridge_capability_token(&token)),
            &submitted_plan(serde_json::json!({})),
        );
        let mut wrong = ctx.clone();
        wrong.principal_did = Some("different".into());
        let denied = handle_request(&line, &Some(wrong)).await.unwrap();
        assert_eq!(denied["response"]["code"], "capability_denied");
        assert!(submit_record_files(ctx.data_dir.as_deref().unwrap()).is_empty());
        let allowed = handle_request(&line, &Some(ctx.clone())).await.unwrap();
        assert_eq!(allowed["response"]["result"]["data"]["status"], "pending");
        let replay = handle_request(&line, &Some(ctx)).await.unwrap();
        assert_eq!(replay["response"]["code"], "capability_denied");
        assert!(provider.requests().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wire_u14_missing_or_changed_identity_never_writes_a_plan() {
        let Some((_home, mut ctx, provider, _, _)) = submit_agent_plan_context().await else {
            return assert_refused_without_agents_built().await;
        };
        let plan = submitted_plan(serde_json::json!({}));
        for did in [None, Some("different".to_string())] {
            ctx.principal_did = did;
            let response = submit_with_write(&ctx, 73, &plan).await;
            assert_submit_refused(&response, &ctx, &provider, "started with").await;
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a15r_bus_submit_records_one_bound_pending_plan_and_no_effect() {
        let Some((home, ctx, provider, requester, owner)) = submit_agent_plan_context().await
        else {
            return assert_refused_without_agents_built().await;
        };
        let plan = submitted_plan(serde_json::json!({}));
        let response = submit_with_write(&ctx, 71, &plan).await;

        assert_eq!(
            response["response"]["type"], "resource_result",
            "{response}"
        );
        let result = &response["response"]["result"];
        assert_eq!(result["status"], "ok", "{response}");
        let data = &result["data"];
        assert_eq!(data["status"], "pending", "{response}");
        let request_id = data["request_id"].as_str().expect("one request id");
        assert!(request_id.starts_with("inspect-act-"));

        assert_eq!(
            submit_record_files(home.path()),
            vec![format!("{request_id}.json")],
            "one pending record and nothing else"
        );
        let stored = read_submit_record(home.path(), request_id);
        assert_eq!(stored["kind"], "agent_plan");
        assert_eq!(
            stored["principal_id"], owner,
            "the stored principal is the owner"
        );
        assert_eq!(stored["requester_id"], requester);
        assert!(stored.get("owner_id").is_none(), "one principal field");
        assert_eq!(stored["session_id"], ctx.session_id);
        assert_eq!(stored["id"], ctx.capsule_id);
        assert_eq!(stored["status"], "pending");
        assert!(stored["result"].is_null() && stored["error"].is_null());
        assert_eq!(stored["request"], plan["steps"][0], "the exact typed step");

        // One binding rule: owner, requester, session and the step, under the
        // same ESP sha256, whole rather than cut.
        let binding = &stored["request_binding"];
        assert_eq!(binding["principal"], owner);
        assert_eq!(binding["capsule"], ctx.capsule_id);
        assert_eq!(binding["preview"]["owner"], owner);
        assert_eq!(binding["preview"]["requester"], requester);
        assert_eq!(binding["preview"]["session"], ctx.session_id);
        assert_eq!(binding["preview"]["step"], plan["steps"][0]);
        assert!(!binding["truncated"].as_bool().expect("truncated flag"));
        let sha256 = binding["sha256"].as_str().expect("a full binding hash");
        assert_eq!(sha256.len(), 64);
        assert_eq!(data["request_binding"], *binding);

        assert!(
            provider.requests().await.is_empty(),
            "a submission reaches no provider"
        );
        assert!(
            ctx.pending_store.list_pending().await.is_empty(),
            "a submission asks for no grant"
        );
        let query = serde_json::json!({"request_id": request_id});
        let park_home = ctx
            .data_dir
            .clone()
            .unwrap_or_else(|| home.path().to_path_buf());
        crate::api::gateway::seams::set_plan_park_ms(&park_home, 5);
        let pending = submit_with_write(&ctx, 78, &query).await;
        crate::api::gateway::seams::set_plan_park_ms(&park_home, 0);
        assert_eq!(pending["response"]["result"]["status"], "pending");
        assert_eq!(
            pending["response"]["result"]["message"],
            "agent plan has no settled result"
        );
        let mut settled = stored.clone();
        settled["status"] = serde_json::json!("completed");
        settled["result"] = serde_json::json!({"status": "ok", "data": {"done": true}});
        std::fs::write(
            home.path()
                .join("inspect-actions")
                .join(format!("{request_id}.json")),
            serde_json::to_vec_pretty(&settled).unwrap(),
        )
        .unwrap();
        let receipt = submit_with_write(&ctx, 79, &query).await;
        assert_eq!(
            receipt["response"]["result"]["data"]["request_binding"],
            *binding
        );
        assert_eq!(
            receipt["response"]["result"]["data"]["dispatch_result"]["data"]["done"],
            true
        );
        let mut other_activation = ctx.clone();
        other_activation.session_id = "different-session".to_string();
        let refused = submit_with_write(&other_activation, 80, &query).await;
        assert_eq!(refused["response"]["code"], "agent_plan_result_refused");
    }

    #[tokio::test]
    #[ignore = "reads Agent Host preview bytes; run capsules/agent-host/run-e2e.sh"]
    #[cfg(unix)]
    async fn a15r_june_plan_stores_and_shows_the_document_step_bytes() {
        let Some((home, ctx, provider, _requester, owner)) = submit_agent_plan_context().await
        else {
            return assert_refused_without_agents_built().await;
        };
        let proposed = std::fs::read(std::path::PathBuf::from(
            std::env::var_os("A15R_PREVIEW_STEP_PATH")
                .expect("Agent Host preview step path from run-e2e.sh"),
        ))
        .expect("Agent Host preview step bytes");
        let step: serde_json::Value =
            serde_json::from_slice(&proposed).expect("Agent Host serialized step");
        // This shape is the product contract. The bytes above come from the
        // planner itself, so a planner-only shape change fails this row.
        assert_eq!(
            step,
            serde_json::json!({
                "scheme": "localhost",
                "operation": "write",
                "request": {
                    "path": "localhost://UsersAI/self/Documents/note.txt",
                    "content": b"three lines",
                },
            })
        );
        assert_eq!(serde_json::to_vec(&step).unwrap(), proposed);
        let plan = serde_json::json!({"steps": [step]});
        let response = submit_with_write(&ctx, 81, &plan).await;
        let data = &response["response"]["result"]["data"];
        assert_eq!(data["status"], "pending", "{response}");
        let request_id = data["request_id"].as_str().unwrap();
        let stored = read_submit_record(home.path(), request_id);
        assert_eq!(serde_json::to_vec(&stored["request"]).unwrap(), proposed);
        let cards = crate::api::gateway::inbox_request_entries_for_test(
            home.path(),
            &owner,
            Some(&home.owner.proof_binding_id),
            crate::auth::PrincipalKind::Human,
        )
        .await;
        let (_, kind, body) = cards
            .iter()
            .find(|(_, kind, _)| kind == "agent_plan")
            .unwrap();
        assert_eq!(kind, "agent_plan");
        let shown = body
            .lines()
            .next()
            .unwrap()
            .strip_prefix("Step 1: ")
            .unwrap();
        assert_eq!(shown.as_bytes(), proposed);
        assert!(
            provider.requests().await.is_empty(),
            "preview has no effect"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a15r_bus_submit_requires_the_right_agent_identity_and_stored_owner() {
        let Some((home, ctx, _provider, requester, owner)) = submit_agent_plan_context().await
        else {
            return assert_refused_without_agents_built().await;
        };
        let plan = submitted_plan(serde_json::json!({}));

        let refused = handle_request(&submit_agent_plan_line(72, None, &plan), &Some(ctx.clone()))
            .await
            .unwrap();
        assert_eq!(refused["response"]["code"], "missing_token");

        let read = bridge_token(&ctx, "elastos://inspect/submit_agent_plan", Action::Read);
        let refused = handle_request(
            &submit_agent_plan_line(73, Some(&read), &plan),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(refused["response"]["code"], "capability_denied");

        let mut without_ask = ctx.clone();
        without_ask.manifest_capabilities =
            any_action(vec!["localhost://UsersAI/self/*".to_string()]);
        let token = bridge_token(&ctx, "elastos://inspect/submit_agent_plan", Action::Write);
        let refused = handle_request(
            &submit_agent_plan_line(74, Some(&token), &plan),
            &Some(without_ask),
        )
        .await
        .unwrap();
        assert_eq!(refused["response"]["code"], "manifest_capability_denied");

        let mut named = plan.clone();
        named["owner"] = serde_json::json!("person:else");
        let token = bridge_token(&ctx, "elastos://inspect/submit_agent_plan", Action::Write);
        let refused = handle_request(
            &submit_agent_plan_line(76, Some(&token), &named),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        assert_eq!(refused["response"]["code"], "submit_agent_plan_refused");
        assert!(
            refused["response"]["message"]
                .as_str()
                .unwrap()
                .contains("exact"),
            "{refused}"
        );

        assert!(
            submit_record_files(home.path()).is_empty(),
            "no refusal writes a record"
        );

        // An owner named inside the step request is provider data and never
        // identity: the record keeps the owner on the requesting agent's
        // stored record, and the binding covers it.
        let mut step_owner = plan.clone();
        step_owner["steps"][0]["request"]["owner"] = serde_json::json!("person:else");
        let token = bridge_token(&ctx, "elastos://inspect/submit_agent_plan", Action::Write);
        let response = handle_request(
            &submit_agent_plan_line(77, Some(&token), &step_owner),
            &Some(ctx.clone()),
        )
        .await
        .unwrap();
        let data = &response["response"]["result"]["data"];
        assert_eq!(data["status"], "pending", "{response}");
        let stored = read_submit_record(home.path(), data["request_id"].as_str().unwrap());
        assert_eq!(
            stored["principal_id"], owner,
            "the owner comes from the stored agent record"
        );
        assert_eq!(stored["requester_id"], requester);
        assert_eq!(stored["request_binding"]["preview"]["owner"], owner);
        assert_eq!(stored["request"]["request"]["owner"], "person:else");
    }

    // The Inbox listing that Inbox, Home's summary and Home events read: the
    // owner's holds the plan's card, and the agent's own holds none.
    #[tokio::test]
    #[cfg(unix)]
    async fn a15r_bus_plan_card_reaches_owner_not_agent() {
        let Some((home, ctx, _provider, requester, owner)) = submit_agent_plan_context().await
        else {
            return assert_refused_without_agents_built().await;
        };
        let response = submit_with_write(&ctx, 78, &submitted_plan(serde_json::json!({}))).await;
        let data = &response["response"]["result"]["data"];
        let request_id = data["request_id"]
            .as_str()
            .unwrap_or_else(|| panic!("a pending plan: {response}"));
        let sha256 = data["request_binding"]["sha256"].as_str().unwrap();

        let owner_listing = crate::api::gateway::inbox_request_entries_for_test(
            home.path(),
            &owner,
            Some(&home.owner.proof_binding_id),
            crate::auth::PrincipalKind::Human,
        )
        .await;
        let owner_cards: Vec<_> = owner_listing
            .iter()
            .filter(|(_, kind, _)| kind == "agent_plan")
            .collect();
        assert_eq!(
            owner_cards.len(),
            1,
            "the owner's Inbox listing holds the agent-plan card: {owner_listing:?}"
        );
        let (id, _, body) = owner_cards[0];
        assert_eq!(id, &format!("agent-plan-request:{request_id}"));
        assert!(
            body.contains(&format!("Binding sha256: {sha256}")),
            "{body}"
        );

        let agent_listing = crate::api::gateway::inbox_request_entries_for_test(
            home.path(),
            &requester,
            None,
            crate::auth::PrincipalKind::Agent,
        )
        .await;
        assert!(
            agent_listing
                .iter()
                .all(|(id, kind, _)| kind != "agent_plan" && !id.contains(request_id)),
            "the agent's own Inbox listing holds no plan card: {agent_listing:?}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a15r_bus_submit_refused_while_agents_are_off() {
        let Some((home, ctx, provider, _requester, _owner)) = submit_agent_plan_context().await
        else {
            return assert_refused_without_agents_built().await;
        };
        crate::agents::set_enabled(home.path(), &home.caller(), false, 2).unwrap();
        let response = submit_with_write(&ctx, 79, &submitted_plan(serde_json::json!({}))).await;
        assert_submit_refused(&response, &ctx, &provider, crate::agents::NOT_ENABLED).await;
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn a15r_bus_submit_refused_for_a_retired_agent() {
        let Some((home, ctx, provider, requester, _owner)) = submit_agent_plan_context().await
        else {
            return assert_refused_without_agents_built().await;
        };
        crate::agents::retire(home.path(), &home.caller(), &requester, 2).unwrap();
        let response = submit_with_write(&ctx, 80, &submitted_plan(serde_json::json!({}))).await;
        assert_submit_refused(&response, &ctx, &provider, "owns no agent with that id").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn a15r_bus_submit_refused_for_a_quarantined_identity() {
        let temp = tempfile::tempdir().unwrap();
        let agent = crate::auth::valid_agent::plant(temp.path());
        // A binding id the agent's admission does not derive quarantines the
        // record when the sign-in file loads.
        let path = crate::auth::auth_state_path(temp.path()).unwrap();
        let mut state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for principal in state["principals"].as_array_mut().unwrap() {
            if principal["principal_id"] == agent.principal_id.as_str() {
                principal["proof_binding_id"] = serde_json::json!("agent-admission:v2:not-derived");
            }
        }
        std::fs::write(&path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();

        let (ctx, provider) = submit_plan_bridge(temp.path(), &agent.principal_id).await;
        let response = submit_with_write(&ctx, 81, &submitted_plan(serde_json::json!({}))).await;
        assert_submit_refused(&response, &ctx, &provider, "quarantined agent record").await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a15r_bus_submit_refused_for_a_human_caller() {
        let temp = tempfile::tempdir().unwrap();
        let human = "person:local:not-an-agent";
        crate::auth::store_test_human_principal(temp.path(), human);
        let (ctx, provider) = submit_plan_bridge(temp.path(), human).await;
        let response = submit_with_write(&ctx, 82, &submitted_plan(serde_json::json!({}))).await;
        assert_submit_refused(&response, &ctx, &provider, "requires an agent principal").await;
    }

    /// The Library of Home's own release has its service at once. An app of
    /// this name from somebody else, and any other app, asks the person.
    #[tokio::test(start_paused = true)]
    async fn only_homes_own_library_has_its_service_without_a_question() {
        const LIBRARY: &str = "elastos://home/library";
        const CONTACTS: &str = "elastos://home/contacts";
        let ask = async |app: Option<&str>, resource: &str, action: &str| {
            let mut ctx = bridge_context();
            ctx.manifest_capabilities = any_action(vec![LIBRARY.into(), CONTACTS.into()]);
            ctx.stop = Some(Arc::new(ActivationStopFlag {
                release_app: app.map(str::to_owned),
                ..Default::default()
            }));
            let asked = ctx.pending_store.clone();
            let ctx = Some(ctx);
            let line = serde_json::json!({"id": 1, "request": {
                "type": "request_capability", "resource": resource, "action": action}});
            let line = line.to_string();
            let answer = handle_request(&line, &ctx);
            let answer = tokio::time::timeout(Duration::from_millis(200), answer).await;
            let granted = answer
                .is_ok_and(|answer| answer.unwrap()["response"]["type"] == "capability_token");
            (granted, asked.list_pending().await.len())
        };
        for action in ["read", "write"] {
            assert_eq!(ask(Some("library"), LIBRARY, action).await, (true, 0));
            for (app, resource) in [
                (None, LIBRARY),
                (Some("documents"), LIBRARY),
                (Some("library"), CONTACTS),
            ] {
                let answer = ask(app, resource, action).await;
                assert_eq!(answer, (false, 1), "{app:?} {resource}");
            }
        }
        assert!(!ask(Some("library"), LIBRARY, "delete").await.0);
        assert!(!ask(Some("library"), "elastos://home/*", "read").await.0);
    }

    #[tokio::test]
    async fn request_capability_rejects_wallet_authority_before_pending_capacity() {
        let mut ctx = bridge_context();
        ctx.manifest_capabilities = any_action(vec!["elastos://wallet/*".to_string()]);
        let pending_store = ctx.pending_store.clone();
        let response = handle_request(
            r#"{"id":35,"request":{"type":"request_capability","resource":"elastos://wallet/account/list","action":"read"}}"#,
            &Some(ctx),
        )
        .await
        .expect("manifest denial should produce a bridge response");

        assert_eq!(response["id"], 35);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "generic_wallet_denied");
        assert!(
            pending_store.list_pending().await.is_empty(),
            "generic Wallet requests must not consume pending capacity or prompt the user"
        );
    }

    #[tokio::test]
    async fn resource_invoke_localhost_rejects_missing_envelope_token_even_with_body_token() {
        let ctx = bridge_context();
        let provider = Arc::new(CapturingProvider::default());
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let uri = "localhost://Local/SharedByLocalUsersAndBots/Home/a.md";
        let line = serde_json::json!({
            "id": 32,
            "request": {
                "type": "resource_invoke",
                "uri": uri,
                "operation": "read",
                "body": {
                    "path": uri,
                    "token": "body-token-must-not-authorize"
                }
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("resource invoke should reject missing envelope token");

        assert_eq!(response["id"], 32);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "missing_token");
        assert!(
            provider.requests().await.is_empty(),
            "body token must not reach provider when the envelope token is missing"
        );
    }

    #[tokio::test]
    async fn handle_request_rejects_users_root_resource_invoke_without_data_dir() {
        let principal_id = "person:local:active";
        let mut ctx = bridge_context();
        ctx.principal_id = Some(principal_id.to_string());
        let object_uri = format!(
            "{}/Documents/a.md",
            crate::auth::principal_localhost_root(principal_id)
        );
        ctx.manifest_capabilities = any_action(vec![object_uri.clone()]);
        let read_token = bridge_token(&ctx, &object_uri, Action::Read);
        let line = serde_json::json!({
            "id": 23,
            "request": {
                "type": "resource_invoke",
                "uri": "localhost://Users/self/Documents/a.md",
                "operation": "read",
                "token": read_token,
                "body": {}
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("missing data dir should produce a fail-closed response");

        assert_eq!(response["id"], 23);
        assert_eq!(response["response"]["type"], "error");
        assert_eq!(response["response"]["code"], "invalid_resource_invoke");
        assert!(response["response"]["message"]
            .as_str()
            .unwrap()
            .contains("local runtime data directory"));
    }

    /// Record the caller's request, then run Runtime admission and the
    /// object helper's raw handler in this process.
    #[cfg(unix)]
    struct ObjectRawProvider {
        data_dir: std::path::PathBuf,
        requests: Mutex<Vec<serde_json::Value>>,
    }

    #[cfg(unix)]
    impl ObjectRawProvider {
        async fn requests(&self) -> Vec<serde_json::Value> {
            self.requests.lock().await.clone()
        }
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for ObjectRawProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider(
                "object fixture does not implement ResourceRequest".to_string(),
            ))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec!["object"]
        }

        fn name(&self) -> &'static str {
            "object-provider-raw"
        }

        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            self.requests.lock().await.push(request.clone());
            Ok(crate::library::test_object_request(&self.data_dir, request))
        }
    }

    /// Object dispatch requires the launch principal. Runtime applies that
    /// binding before provider access and preserves other principals' data.
    /// Unix only: the principal-root object store refuses on other systems.
    #[cfg(unix)]
    #[tokio::test]
    async fn object_requests_require_the_launch_principal() {
        use base64::Engine as _;
        let temp = tempfile::tempdir().unwrap();
        let owner = "person:local:object-owner";
        let other = "person:local:object-other";
        crate::auth::store_test_principal_root_protection(temp.path(), owner);
        crate::auth::store_test_principal_root_protection(temp.path(), other);
        let other_root = crate::auth::principal_localhost_root(other);
        let secret = b"fixture bytes";
        let secret_uri = format!("{other_root}/Documents/a.txt");
        let secret_path = rooted_localhost_fs_path(temp.path(), &secret_uri).unwrap();
        std::fs::create_dir_all(secret_path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            temp.path(),
            other,
            &other_root,
            &secret_uri,
            &secret_path,
            secret,
        )
        .unwrap();

        let mut ctx = bridge_context();
        ctx.principal_id = Some(owner.to_string());
        ctx.data_dir = Some(temp.path().to_path_buf());
        ctx.manifest_capabilities = any_action(vec!["elastos://object/*".to_string()]);
        let provider = Arc::new(ObjectRawProvider {
            data_dir: temp.path().to_path_buf(),
            requests: Mutex::new(Vec::new()),
        });
        crate::provider_claims::replace_builtin(&ctx.provider_registry, "test", provider.clone())
            .await
            .expect("test provider claim");
        let token = bridge_token(&ctx, "elastos://object/read", Action::Read);
        let line = serde_json::json!({
            "id": 90,
            "request": {
                "type": "resource_invoke",
                "uri": "elastos://object/read",
                "operation": "read",
                "token": token,
                "body": {
                    "principal_id": other,
                    "uri": secret_uri
                }
            }
        })
        .to_string();

        let response = handle_request(&line, &Some(ctx))
            .await
            .expect("object resource invoke should produce a bridge response");

        assert_eq!(response["response"]["type"], "error", "{response}");
        assert_eq!(
            response["response"]["code"], "object_principal_mismatch",
            "{response}"
        );
        assert!(provider.requests().await.is_empty(), "{response}");
        let secret_b64 = base64::engine::general_purpose::STANDARD.encode(secret);
        assert!(!response.to_string().contains(&secret_b64), "{response}");
    }

    /// Every object operation goes through the same dispatch, so the binding
    /// holds for read, write and list alike: another principal is refused, the
    /// launch principal is kept, and a body that names no principal is filled
    /// in with the launch principal.
    #[test]
    fn object_requests_are_bound_to_the_launch_principal() {
        let launch = "person:local:object-launch";
        let other = "person:local:object-other";
        let invoke = |op: &str, body: serde_json::Value, principal: Option<&str>| {
            resource_invoke_dispatch(
                &serde_json::json!({
                    "type": "resource_invoke",
                    "uri": format!("elastos://object/{op}"),
                    "operation": op,
                    "body": body,
                }),
                principal,
                None,
            )
        };

        for op in ["read", "write", "list"] {
            let err = invoke(op, serde_json::json!({"principal_id": other}), Some(launch))
                .err()
                .unwrap_or_else(|| panic!("{op} naming another principal must be refused"));
            assert_eq!(err.code, "object_principal_mismatch", "{op}: {err}");
        }

        for op in ["read", "write", "list"] {
            let dispatch = invoke(
                op,
                serde_json::json!({"principal_id": launch}),
                Some(launch),
            )
            .unwrap_or_else(|err| panic!("{op} naming the launch principal must dispatch: {err}"));
            assert_eq!(
                dispatch.request["principal_id"], launch,
                "{op} must keep the launch principal"
            );
        }

        for op in ["read", "write", "list"] {
            let dispatch = invoke(op, serde_json::json!({}), Some(launch))
                .unwrap_or_else(|err| panic!("{op} without a principal must be filled: {err}"));
            assert_eq!(
                dispatch.request["principal_id"], launch,
                "{op} must be filled with the launch principal"
            );
        }

        let err = invoke("read", serde_json::json!({"principal_id": launch}), None)
            .err()
            .expect("an object request without a launch principal must be refused");
        assert_eq!(err.code, "principal_context_required");
    }
    /// Stands in for the model-provider capsule, which this crate cannot link
    /// (its own workspace; its library exports only `run_main`). A run is
    /// created from the contract's create binding under the contract's run
    /// id, and reached only by the principal and capsule that created it:
    /// `assert_run_owner` in capsules/model-provider/src/state.rs.
    #[cfg(unix)]
    #[derive(Default)]
    struct OwnedRunsModelProvider {
        requests: Mutex<Vec<serde_json::Value>>,
        owners: Mutex<std::collections::HashMap<String, (String, String)>>,
    }

    #[cfg(unix)]
    #[async_trait::async_trait]
    impl Provider for OwnedRunsModelProvider {
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw model fixture".to_string()))
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["model"]
        }
        fn name(&self) -> &'static str {
            "owned-runs-model"
        }
        async fn send_raw(
            &self,
            request: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            use elastos_model_contract::{RuntimeAccessBinding, RuntimeCreateBinding};
            self.requests.lock().await.push(request.clone());
            let refused = |code: &str| serde_json::json!({"status": "error", "code": code});
            let binding = request["runtime_binding"].clone();
            let field = |key: &str| request[key].as_str().unwrap_or("");
            if request["op"] == "runs_create" {
                let created = serde_json::from_value::<RuntimeCreateBinding>(binding)
                    .ok()
                    .filter(|b| {
                        let input = &request["input"];
                        b.validate(field("offer_id"), field("operation"), input)
                            .is_ok()
                    });
                let Some(created) = created else {
                    return Ok(refused("invalid_request"));
                };
                let run_id = elastos_model_contract::model_run_id(&created);
                let owner = (created.principal_id, created.capsule_id);
                self.owners.lock().await.insert(run_id.clone(), owner);
                return Ok(serde_json::json!({"status": "ok", "data": {"run_id": run_id}}));
            }
            let run_id = field("run_id");
            let access = serde_json::from_value::<RuntimeAccessBinding>(binding)
                .ok()
                .filter(|b| b.validate(run_id).is_ok());
            let Some(access) = access else {
                return Ok(refused("invalid_request"));
            };
            Ok(match self.owners.lock().await.get(run_id) {
                None => refused("run_not_found"),
                Some(owner) if *owner != (access.principal_id, access.capsule_id) => {
                    refused("unauthorized_run_access")
                }
                Some(_) => serde_json::json!({"status": "ok", "data": {"run_id": run_id}}),
            })
        }
    }

    const ALICE: &str = "person:local:alice";
    #[cfg(unix)]
    const BOB: &str = "person:local:bob";

    #[cfg(unix)]
    async fn model_bus(
        principal: Option<&str>,
        capsule: &str,
    ) -> (
        BridgeContext,
        Arc<OwnedRunsModelProvider>,
        tempfile::TempDir,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let mut ctx = bridge_context();
        ctx.capsule_id = capsule.to_string();
        ctx.principal_id = principal.map(str::to_string);
        for id in [ALICE, BOB] {
            crate::auth::store_test_human_principal(temp.path(), id);
        }
        ctx.data_dir = Some(temp.path().to_path_buf());
        ctx.manifest_capabilities = vec!["elastos://model/*".into()];
        let provider = Arc::new(OwnedRunsModelProvider::default());
        let registry = &ctx.provider_registry;
        registry
            .register_sub_provider("model", provider.clone())
            .await
            .unwrap();
        (ctx, provider, temp)
    }

    #[cfg(unix)]
    async fn model_invoke(
        ctx: &BridgeContext,
        op: &str,
        action: Action,
        body: serde_json::Value,
    ) -> serde_json::Value {
        let token = bridge_token(ctx, "elastos://model/*", action);
        let line = serde_json::json!({"id": 71, "request": {"type": "resource_invoke",
            "uri": format!("elastos://model/{op}"), "operation": op, "token": token, "body": body}});
        handle_request(&line.to_string(), &Some(ctx.clone()))
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn model_reservation_leaves_the_executor_free() {
        use std::sync::Barrier;
        let account = Arc::new(ModelBudget::new());
        let agent = AgentKey::for_test("agent:test");
        account.open(&agent, 100).unwrap();
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        *account.before_charge.lock().unwrap() =
            Some((agent.principal().into(), entered.clone(), release.clone()));
        let budget = ModelDispatchBudget {
            agent,
            account,
            offers: Arc::new(StdRwLock::new(HashMap::from([(
                "offer:test".into(),
                ModelOfferBound {
                    tokens: 1,
                    revision: "sha256:00".into(),
                },
            )]))),
        };
        let ctx = bridge_context();
        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new("elastos://model/*"),
            Action::Execute,
            TokenConstraints::default(),
            None,
        );
        let request = serde_json::json!({"offer_id": "offer:test", "operation": "text.generate", "input": {"prompt": "hello"}, "runtime_binding": {"request_id": "test:1"}});
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (progress_tx, progress_rx) = std::sync::mpsc::channel();
        let watcher = std::thread::spawn(move || {
            entered.wait();
            entered_tx.send(()).unwrap();
            let progressed = progress_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            release.wait();
            progressed
        });
        let (result, ()) = tokio::join!(
            async { reserve_model_create(&budget, &ctx, &request, &token).await },
            async {
                entered_rx.await.unwrap();
                let _ = progress_tx.send(());
            }
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(
            watcher.join().unwrap(),
            "sibling runs while reserve waits on file work"
        );
    }

    #[cfg(unix)]
    fn model_create(offer_id: &str) -> serde_json::Value {
        serde_json::json!({"offer_id": offer_id, "operation": "text.generate",
            "input": {"prompt": "hi"}, "request_id": "model-v1:1700000000000:n1",
            "runtime_binding": {"principal_id": BOB, "capsule_id": "capsule-b"}})
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn model_dispatch_stamps_the_bridge_caller_over_a_body_binding() {
        let (ctx, provider, _temp) = model_bus(Some(ALICE), "capsule-x").await;
        let response = model_invoke(&ctx, "runs_create", Action::Execute, model_create("m")).await;
        let kind = &response["response"]["type"];
        assert_eq!(kind, "resource_result", "{response}");
        let sent = provider.requests.lock().await.clone();
        let binding = &sent[0]["runtime_binding"];
        assert_eq!(binding["principal_id"], "person:local:alice", "{binding}");
        assert_eq!(binding["capsule_id"], "capsule-x", "{binding}");
        assert_eq!(binding["session_id"], "capsule-x", "{binding}");
        let grant = binding["grant_id"].as_str().unwrap();
        assert!(grant.starts_with("capability:"), "{grant}");
    }

    /// Alice's capsule creates a run on the Bus and can get, stream and
    /// cancel it. Bob in the same capsule, and Alice in another capsule, are
    /// refused each of those even with a valid body binding naming hers.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bus_run_answers_only_the_principal_and_capsule_that_created_it() {
        let (alice, _provider, _temp) = model_bus(Some(ALICE), "capsule-x").await;
        let created = model_invoke(&alice, "runs_create", Action::Execute, model_create("m")).await;
        let run_id = created["response"]["result"]["data"]["run_id"].clone();
        let run_id = run_id.as_str().expect("created run id").to_string();
        let forged = elastos_model_contract::RuntimeAccessBinding {
            schema: elastos_model_contract::RUNTIME_ACCESS_BINDING_SCHEMA.to_string(),
            principal_id: ALICE.into(),
            session_id: "capsule-x".into(),
            capsule_id: "capsule-x".into(),
            grant_id: "capability:forged".into(),
            request_id: "model-v1:1:n2".into(),
            run_id: run_id.clone(),
        };
        let body = serde_json::json!({"run_id": run_id, "request_id": "model-v1:1:n2",
            "runtime_binding": forged});
        let (mut bob, mut elsewhere) = (alice.clone(), alice.clone());
        bob.principal_id = Some(BOB.to_string());
        elsewhere.capsule_id = "capsule-y".to_string();
        for (op, action) in [
            ("runs_get", Action::Read),
            ("runs_events", Action::Read),
            ("runs_cancel", Action::Execute),
        ] {
            for intruder in [&bob, &elsewhere] {
                let response = model_invoke(intruder, op, action, body.clone()).await;
                let code = &response["response"]["result"]["code"];
                assert_eq!(code, "unauthorized_run_access", "{op}: {response}");
            }
            let response = model_invoke(&alice, op, action, body.clone()).await;
            assert_eq!(
                response["response"]["result"]["status"], "ok",
                "{op}: {response}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_model_run_without_a_principal_is_refused() {
        let (ctx, provider, _temp) = model_bus(None, "capsule-x").await;
        let response = model_invoke(&ctx, "runs_create", Action::Execute, model_create("m")).await;
        let code = &response["response"]["code"];
        assert_eq!(code, "principal_context_required", "{response}");
        assert!(provider.requests.lock().await.is_empty());
    }

    /// The gateway's admin-only hosted gate applies on the Bus too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_guest_bus_capsule_cannot_create_a_hosted_run() {
        let (ctx, provider, _temp) = model_bus(Some(BOB), "capsule-b").await;
        let local = model_invoke(&ctx, "runs_create", Action::Execute, model_create("m")).await;
        assert_eq!(local["response"]["type"], "resource_result", "{local}");
        let hosted = model_create("model:openrouter");
        let response = model_invoke(&ctx, "runs_create", Action::Execute, hosted).await;
        let code = &response["response"]["code"];
        assert_eq!(code, "hosted_run_admin_only", "{response}");
        assert_eq!(provider.requests.lock().await.len(), 1);
    }

    /// The ceiling is held, the capabilities are already copied, then the launch
    /// drops the ceiling before the account read. With agents built in, the run
    /// is refused by the account sentence and the hosted gate does not answer.
    /// With agents off, the account check does not answer, so the hosted gate
    /// refuses the run. The provider is not asked in either build.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_released_launch_refuses_an_agent_run_before_the_gate() {
        let (mut ctx, provider, temp) = model_bus(Some(ALICE), "capsule-released").await;
        let agent = crate::agents::tests::plant_for_dispatch(temp.path(), ALICE, ALICE);
        ctx.principal_id = Some(agent.clone());
        assert!(
            !ctx.manifest_capabilities.is_empty(),
            "capabilities were copied before the account read"
        );
        let planted =
            crate::runtime::tests::plant_held_model_launch("capsule-released", &agent, 64);
        crate::runtime::tests::arm_launch_release_plant("capsule-released");
        let (ceiling, budget) = crate::runtime::tests::read_planted_model_launch(&planted);
        assert!(ceiling.is_none(), "the plant left the ceiling in the read");
        assert!(budget.is_none(), "the plant left the account in the read");
        ctx.model_token_ceiling = ceiling;
        ctx.model_budget = budget;
        let response = model_invoke(
            &ctx,
            "runs_create",
            Action::Execute,
            model_create("model:openrouter"),
        )
        .await;
        let message = response["response"]["message"].as_str().unwrap_or("");
        let code = response["response"]["code"].as_str().unwrap_or("");
        if crate::agents::build_allows() {
            assert!(message.contains(AGENT_ACCOUNT_UNAVAILABLE), "{response}");
            assert_ne!(code, "hosted_agent_run_refused");
        } else {
            assert_eq!(code, "hosted_agent_run_refused", "{response}");
            assert!(!message.contains(AGENT_ACCOUNT_UNAVAILABLE), "{response}");
        }
        assert!(
            provider.requests.lock().await.is_empty(),
            "the provider was asked"
        );
    }

    /// Agents are off, so the owner file no longer shows the agent. The run is
    /// refused and the provider is not asked.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_absent_from_the_owner_file_is_refused_before_dispatch() {
        let (mut ctx, provider, temp) = model_bus(Some(ALICE), "capsule-absent").await;
        let agent = crate::agents::tests::plant_for_dispatch(temp.path(), ALICE, ALICE);
        crate::agents::tests::stop_dispatch_agent(temp.path(), ALICE, &agent, true);
        ctx.principal_id = Some(agent);
        let response = model_invoke(
            &ctx,
            "runs_create",
            Action::Execute,
            model_create("model:local"),
        )
        .await;
        let message = response["response"]["message"].as_str().unwrap_or("");
        if crate::agents::build_allows() {
            assert!(message.contains(AGENT_ACCOUNT_UNAVAILABLE), "{response}");
        } else {
            assert!(!message.contains("agent account unavailable"), "{response}");
            assert_eq!(
                response["response"]["code"], "principal_context_required",
                "{response}"
            );
        }
        assert!(
            provider.requests.lock().await.is_empty(),
            "the provider was asked"
        );
    }

    /// A verified device principal runs a local model in either build.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_verified_device_principal_runs_a_local_model() {
        let (mut ctx, provider, temp) = model_bus(Some(ALICE), "capsule-device").await;
        let (_identity, did) = elastos_identity::load_or_create_did(temp.path()).unwrap();
        let principal = format!("device:{did}");
        ctx.principal_id = Some(principal.clone());
        let response = model_invoke(&ctx, "runs_create", Action::Execute, model_create("m")).await;
        assert_eq!(
            response["response"]["type"], "resource_result",
            "{response}"
        );
        let message = response["response"]["message"].as_str().unwrap_or("");
        assert!(!message.contains(AGENT_ACCOUNT_UNAVAILABLE), "{response}");
        let sent = provider.requests.lock().await.clone();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["runtime_binding"]["principal_id"], principal);
    }

    /// Hosted agent rows. The body is a test file the feature reader skips.
    /// The next module is the row a build without agents lists, with the reason.
    mod built_webspaces;
    mod hosted_agent_rows;
    mod hosted_agent_rows_feature_off;
    mod model_wait;

    /// The eight rows stay declared from this module. They run on a Mac and on
    /// Linux wherever the agents build is tested: CI job `test-elastos-agents`
    /// does it on Linux, and job `source-home-macos`, step "hosted agent rows",
    /// after merge on a Mac, where it requires 8 passed. The default Mac
    /// receipt is featureless, so it lists the ignored row and does not run the
    /// eight. The rows file names the cargo line.
    #[test]
    fn hosted_agent_rows_stay_in_the_agents_build() {
        const HOSTED_AGENT_ROWS: usize = 8;
        const NAMES: [&str; HOSTED_AGENT_ROWS] = [
            "fn agent_hosted_run_reaches_the_egress_broker_once",
            "fn agent_hosted_run_without_admin_owner_is_refused",
            "fn agent_hosted_run_over_its_ceiling_is_refused_before_dispatch",
            "fn agent_hosted_two_run_ceiling_admits_two_creates_and_refuses_a_third",
            "fn spent_total_survives_a_new_runtime_and_blocks_the_next_create",
            "fn unreadable_agent_record_refuses_the_create_by_name",
            "fn two_runtimes_refuse_from_the_stored_total_before_dispatch",
            "fn http_caller_with_an_agent_principal_is_refused",
        ];
        let bridge = include_str!("resource_bridge.rs");
        let rows = include_str!("resource_bridge/tests/hosted_agent_rows.rs");
        assert!(
            declares_hosted_rows_module(bridge),
            "mod hosted_agent_rows is not declared from this file"
        );
        assert_eq!(NAMES.len(), HOSTED_AGENT_ROWS);
        assert_eq!(rows.matches("#[tokio::test]").count(), HOSTED_AGENT_ROWS);
        let feature = ["prototype", "-agents"].concat();
        let gate = format!("#![cfg(feature = \"{feature}\")]");
        assert_eq!(
            rows.matches(&gate).count(),
            1,
            "the rows file is missing its one feature gate"
        );
        for name in NAMES {
            let at = rows
                .find(name)
                .unwrap_or_else(|| panic!("{name} vanished from the agents build"));
            let window = &rows[at.saturating_sub(240)..at];
            assert!(
                window.contains("target_os = \"macos\""),
                "{name} left the macOS rows: {window}"
            );
        }
    }

    /// The hosted rows pass the 120 s budget. Reverting the call site to
    /// the old 20 s deadline fails this test. Needles are built here so
    /// this file does not match itself.
    #[test]
    fn hosted_agent_rows_keep_the_120s_row_budget() {
        let rows = include_str!("resource_bridge/tests/hosted_agent_rows.rs");
        let seam = include_str!("api/model_provider_egress_tests/hosted_forward.rs");
        hosted_row_budget_pin(rows, seam).unwrap_or_else(|reason| panic!("{reason}"));

        let call = ["with_hosted_", "broker_timeout("].concat();
        let budget = ["HOSTED_ROW_", "TIMEOUT"].concat();
        let old = ["from_secs(", "20)"].concat();
        let secs = ["from_secs(", "120)"].concat();
        let finish = ["broker.", "finish_spawn()"].concat();
        let timeout = ["tokio::time::", "timeout(budget"].concat();
        let cleanup = ["bridge.", "shutdown()"].concat();
        assert!(
            rows.contains(&call),
            "search word {call} did not fire on the rows file"
        );
        assert!(
            rows.contains(&budget),
            "search word {budget} did not fire on the rows file"
        );
        assert!(
            !rows.contains(&old),
            "the rows file still names the old 20 s deadline"
        );
        assert!(
            seam.contains(&secs),
            "search word {secs} did not fire on the seam file"
        );
        assert!(
            seam.contains(&finish),
            "search word {finish} did not fire on the seam file"
        );
        assert!(
            seam.contains(&timeout),
            "search word {timeout} did not fire on the seam file"
        );
        assert!(
            seam.contains(&cleanup),
            "search word {cleanup} did not fire on the seam file"
        );

        let without_call = rows.replace(&call, "with_other_timeout(");
        assert!(
            hosted_row_budget_pin(&without_call, seam).is_err(),
            "removing the broker timeout call did not fail the pin"
        );
        let reverted = rows.replace(&budget, &format!("std::time::Duration::{old}"));
        assert!(
            hosted_row_budget_pin(&reverted, seam).is_err(),
            "reverting the row budget to 20 s did not fail the pin"
        );
        let injected = format!("{rows}\n            std::time::Duration::{old},\n");
        assert!(
            hosted_row_budget_pin(&injected, seam).is_err(),
            "injecting from_secs(20) did not fail the pin"
        );
        let short = seam.replace(&secs, &old);
        assert!(
            hosted_row_budget_pin(rows, &short).is_err(),
            "reverting the seam constant to 20 s did not fail the pin"
        );
        let held = seam.replace(&finish, "()");
        assert!(
            hosted_row_budget_pin(rows, &held).is_err(),
            "removing finish_spawn did not fail the pin"
        );
        let swapped = seam.replacen(
            &format!("{finish};\n    if let Some(bridge)"),
            "if let Some(bridge)",
            1,
        );
        assert!(
            hosted_row_budget_pin(rows, &swapped).is_err(),
            "holding the spawn slot across cleanup did not fail the pin"
        );
    }

    /// True when this file declares the hosted rows module. The needle is
    /// built here so this test's own text is not that declaration.
    fn declares_hosted_rows_module(source: &str) -> bool {
        let name = format!("{}{}", "hosted_agent_", "rows");
        let line = format!("mod {name};");
        source.lines().any(|item| item.trim() == line)
    }

    /// True when the hosted rows pass `HOSTED_ROW_TIMEOUT`, the seam keeps
    /// the 120 s constant, the fixture releases the spawn slot, and the
    /// seam drops that slot before cleanup.
    fn hosted_row_budget_pin(rows: &str, seam: &str) -> Result<(), String> {
        let call = ["with_hosted_", "broker_timeout("].concat();
        let budget = ["HOSTED_ROW_", "TIMEOUT"].concat();
        let old = ["from_secs(", "20)"].concat();
        let secs = ["from_secs(", "120)"].concat();
        let finish = ["broker.", "finish_spawn()"].concat();
        let timeout = ["tokio::time::", "timeout(budget"].concat();
        let cleanup = ["bridge.", "shutdown()"].concat();
        let at = rows
            .find(&call)
            .ok_or_else(|| format!("the rows file does not call {call}"))?;
        let after = rows[at + call.len()..].trim_start();
        if !after.starts_with(&budget) {
            return Err(format!(
                "the hosted row budget is not {budget}: {}",
                after.lines().next().unwrap_or("")
            ));
        }
        if rows.contains(&old) {
            return Err("the rows file still names the old 20 s deadline".to_string());
        }
        let declared = ["HOSTED_ROW_", "TIMEOUT: Duration = Duration::"].concat();
        if !seam.contains(&format!("{declared}{secs}")) {
            return Err(format!("the seam constant is not {secs}"));
        }
        let fixture = seam
            .find("async fn forward_hosted_text_for_test")
            .ok_or_else(|| "the seam file has no hosted fixture".to_string())?;
        let fixture_body = &seam[fixture..];
        let fixture_end = fixture_body
            .find("\n#[tokio::test]")
            .unwrap_or(fixture_body.len());
        if !fixture_body[..fixture_end].contains(&finish) {
            return Err("the hosted fixture does not release the spawn slot".to_string());
        }
        let timed = seam
            .find(&timeout)
            .ok_or_else(|| format!("the seam does not call {timeout}"))?;
        let after_timeout = &seam[timed..];
        let released = after_timeout
            .find(&finish)
            .ok_or_else(|| "the seam does not release the spawn slot after the row".to_string())?;
        let cleaned = after_timeout
            .find(&cleanup)
            .ok_or_else(|| "the seam does not shut the provider down after the row".to_string())?;
        if released > cleaned {
            return Err("the seam holds the spawn slot across provider cleanup".to_string());
        }
        Ok(())
    }

    /// A stored-record refusal uses its own code. The lock-order sentence
    /// stays off that response.
    #[test]
    fn a_record_refusal_has_its_own_code_and_the_lock_order_stays_internal() {
        let record = budget_refusal_response(crate::model_budget::Refusal::Record(
            crate::agents::CANNOT_READ,
        ));
        assert_eq!(record["code"], "agent_record_unavailable");
        assert_eq!(record["message"], crate::agents::CANNOT_READ);
        let record_message = record["message"].as_str().unwrap();
        assert!(!record_message.contains("model_budget_exceeded"));
        let lock = budget_refusal_response(crate::model_budget::Refusal::Record(
            crate::agents::LOCK_ORDER,
        ));
        assert_eq!(lock["code"], "agent_record_unavailable");
        let message = lock["message"].as_str().unwrap();
        assert_eq!(message, "The agent record cannot be charged for this run.");
        assert!(!message.contains("agent file lock"));
        assert!(!message.contains("budget mutex"));
        assert!(!message.contains("model_budget_exceeded"));
        let named_sentence = budget_refusal_response(crate::model_budget::Refusal::Record(
            crate::api::gateway::HOSTED_AGENT_RUN_SENTENCE,
        ));
        assert_eq!(named_sentence["code"], "agent_record_unavailable");
        let hosted = budget_refusal_response(crate::model_budget::Refusal::HostedRun);
        assert_eq!(
            hosted["code"],
            crate::api::gateway::HOSTED_AGENT_RUN_REFUSED
        );
        assert_eq!(
            hosted["message"],
            crate::api::gateway::HOSTED_AGENT_RUN_SENTENCE
        );
        let full = budget_refusal_response(crate::model_budget::Refusal::HoldsFull);
        assert_eq!(full["code"], "denied");
        assert_eq!(full["message"], "model_budget_exceeded: holds are full");
    }

    /// The gateway walker keeps production code written after a `tests`
    /// module, counts an inline call whose first argument starts right after
    /// the paren, and still drops the module body (including a brace inside a
    /// char literal).
    #[test]
    fn production_text_ignoring_cfg_test_keeps_code_after_a_tests_module() {
        let source = "\
fn production_before() {
    issue_home_launch_token_at(\"before\");
}

#[cfg(test)]
mod tests {
    fn test_body() {
        let brace = '{';
        issue_home_launch_token_at(\"inside the module\");
    }
}

pub async fn production_after() {
    issue_home_launch_token_at(
        \"after\",
    );
    issue_home_launch_token_at(\"after inline\");
}
";
        let text = production_text_ignoring_cfg_test(source);
        assert!(
            !text.contains("inside the module"),
            "the test module body is dropped: {text}"
        );
        assert!(
            text.contains("production_after"),
            "production code after the test module stays: {text}"
        );
        assert_eq!(
            uses_outside_definitions(&text, "issue_home_launch_token_at(", true),
            3,
            "two production calls, one of them inline: {text}"
        );
    }

    /// A macOS test item is dropped. The production items around it stay.
    #[test]
    fn production_text_ignoring_cfg_test_drops_a_macos_test_item() {
        let source = "\
fn kept() {
    stay();
}

#[cfg(all(test, target_os = \"macos\"))]
fn dropped() {
    go();
}

fn after() {
    stay();
}
";
        let text = production_text_ignoring_cfg_test(source);
        assert!(!text.contains("fn dropped"), "{text}");
        assert!(!text.contains("go()"), "{text}");
        assert!(text.contains("fn kept()"), "{text}");
        assert!(text.contains("fn after()"), "{text}");
    }

    /// Shared detector 1 for the gateway fence cells: source pins over the
    /// production text of `elastos/crates`. Each `tests` module is dropped by
    /// brace match, `#[cfg(test)]` items and statement-level `#[cfg(test)]` are
    /// dropped, and production code written after a test module stays in the
    /// text. A call needle ending in `(` counts when it stands on a left
    /// identifier boundary, including an inline call whose first argument
    /// follows on the same line. These are REVIEW TRIGGERS, not proofs. A new
    /// issuer or a new `HomeLaunchTokenContext::resolved` site turns this red
    /// before it lands. A new accepting arm does not; the part (c) admission
    /// row is that detector, and this pin is not an acceptance detector.
    #[test]
    fn gateway_launch_token_issuers_and_context_sites_hold_tree_wide() {
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_home_launch_token_for_auth_grant("),
            expected_counts(&[
                ("elastos-server/src/api/auth_gateway.rs", 4),
                // The owner's own session makes the default wallet at sign-up.
                ("elastos-server/src/api/gateway_home_token.rs", 1),
                // v2.0.2 WalletConnect sign-in completion: the Home and System
                // tokens go through the same stored-root person issuer.
                ("elastos-server/src/api/gateway_wallet_signin.rs", 2),
            ]),
            "person Home launch issuer callers"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_home_launch_token_for_verified_grant("),
            expected_counts(&[
                ("elastos-server/src/api/auth_gateway.rs", 2),
                ("elastos-server/src/api/gateway_home_token.rs", 1),
            ]),
            "verified-grant issuer callers"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_home_launch_token_with_context("),
            expected_counts(&[("elastos-server/src/api/gateway_home_token.rs", 1)]),
            "context issuer callers"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_home_projection_launch_token_with_context("),
            expected_counts(&[
                ("elastos-server/src/api/auth_gateway.rs", 2),
                ("elastos-server/src/api/gateway.rs", 1),
                // For a question of the person who opened Assistant.
                ("elastos-server/src/api/gateway_assistant_service.rs", 1),
                // Home's own services answer as the page that has the function.
                ("elastos-server/src/api/gateway_app_services.rs", 1),
                // The fourth Home site is the installed-app grant inside
                // launch_runtime_backed_home_target. home_launch,
                // append_home_launch_token, and launch_runtime_capsule
                // are the other three. A fifth call still fails this count.
                ("elastos-server/src/api/gateway_home_runtime.rs", 4),
                // Home's service `wallet` answers as the page of Wallet and, for
                // a step in the person's browser, as that connection.
                ("elastos-server/src/api/gateway_wallet_service.rs", 2),
                // Home answers its own Browser, Library, Marketplace and System
                // as the page of that name, for the person who opened the app.
                ("elastos-server/src/api/gateway_browser_app.rs", 1),
                ("elastos-server/src/api/gateway_library_service.rs", 1),
                ("elastos-server/src/api/gateway_catalog_service.rs", 1),
                // An app that Home's page draws has a run and a right, and no address.
                ("elastos-server/src/api/gateway_capsule_catalog.rs", 1),
                ("elastos-server/src/api/gateway_system_app.rs", 1),
                ("elastos-server/src/api/viewer_gateway.rs", 1),
            ]),
            "projection issuer callers"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_local_runtime_home_launch_token("),
            expected_counts(&[
                ("elastos-server/src/api/gateway.rs", 1),
                ("elastos-server/src/home_cmd.rs", 1),
            ]),
            "device authority issuer callers"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_home_launch_token_at("),
            expected_counts(&[
                ("elastos-server/src/api/gateway_home_cli_mint.rs", 1),
                ("elastos-server/src/api/gateway_home_token.rs", 5),
                // Home's service `inbox` reads as the page of Inbox, for one
                // minute and for the person of the launch that asks.
                ("elastos-server/src/api/gateway_inbox_service.rs", 1),
            ]),
            "the one signing issuer's callers, including the agent start grant"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("issue_home_agent_launch_token_with_context("),
            expected_counts(&[("elastos-server/src/api/gateway_agents.rs", 1)]),
            "agent start grant issuer callers"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("HomeLaunchTokenContext::resolved("),
            expected_counts(&[
                ("elastos-server/src/api/auth_gateway.rs", 2),
                ("elastos-server/src/api/gateway.rs", 1),
                // The claim rebuilds the approved binding, then the existing signer uses it.
                ("elastos-server/src/api/gateway_home_cli_mint.rs", 1),
                ("elastos-server/src/api/gateway_home_system.rs", 2),
                // Includes agent_stop_signer_context for retry and demote stops.
                ("elastos-server/src/api/gateway_home_token.rs", 5),
                ("elastos-server/src/api/gateway_model_service.rs", 1),
                // The Bus request resolves its principal root from Runtime state.
                ("elastos-server/src/api/gateway_provider_proxy.rs", 1),
                ("elastos-server/src/api/gateway_transaction_effects.rs", 1),
                // 2.1 moved the watcher that finishes a payment here.
                (
                    "elastos-server/src/api/gateway_transaction_effects/reconcile.rs",
                    1
                ),
            ]),
            "launch context construction sites"
        );
    }

    /// Review-trigger pins for the gateway admission entrance. The front door's
    /// one `require_gateway_launch_for` caller, the `require_home_token_context`
    /// callers and the admission match arms are pinned, so a new entrance or a
    /// new accepting arm is visible in review.
    #[test]
    fn gateway_admission_callers_and_match_arms_hold_tree_wide() {
        assert_eq!(
            production_counts_ignoring_cfg_test("require_gateway_launch_for("),
            expected_counts(&[("elastos-server/src/api/gateway_frontdoor.rs", 1)]),
            "front-door admission caller"
        );
        assert_eq!(
            production_counts_ignoring_cfg_test("require_home_token_context("),
            expected_counts(&[
                // The passkey launch, Sign Out and the refresh. A new sign-in
                // only asks which session of this browser it ends.
                ("elastos-server/src/api/auth_gateway.rs", 4),
                // The link of a window, and one that the page of a tab asked for.
                ("elastos-server/src/api/gateway_home_external_link.rs", 2),
                ("elastos-server/src/api/gateway_home_shared_content.rs", 2),
                // Home's page answers a tab, and reads the file that it shows.
                ("elastos-server/src/api/gateway_home_tab.rs", 2),
                // Active-shell token and background image remain in this file.
                // Frame read, Documents press, and the shared frame input
                // helper call require_frame_launch, and that gate calls
                // require_home_token_context in gateway_home_token.rs.
                // Resident frame routes still admit one attach shell. Home
                // prepares apps only for the person its page is open for.
                ("elastos-server/src/api/gateway_home_system.rs", 3),
                ("elastos-server/src/api/gateway_home_token.rs", 4),
                ("elastos-server/src/api/gateway_home_cli_mint.rs", 1),
                ("elastos-server/src/api/gateway_passkey_step_up.rs", 3),
                // Home's own page reads a question of the wallet, and answers it.
                (
                    "elastos-server/src/api/gateway_wallet_service/questions.rs",
                    2
                ),
                // Home's own page says that the person closed a window of an app.
                // And it asks for the news of all windows, looked at before and after.
                ("elastos-server/src/api/gateway_screen.rs", 3),
                // Home's sheet: look at a file, send it, take it back, list.
                ("elastos-server/src/api/gateway_share_person.rs", 4),
            ]),
            "Home token context callers"
        );
        // Gateway admission had two refusal calls. Home page/CLI launch,
        // internal shell content open, and launch-bound reads now fence the
        // same resolved agent principal before they use its context. The
        // v2.0.2 sync adds two: the app Wallet authority
        // (`require_app_runtime_wallet_authority`) and the launch-token binding
        // that the wallet sign-in and WalletConnect routes reach past the
        // front door (`require_home_launch_token_binding`). The frame
        // principal check fences the carried Home token the same way.
        assert_eq!(
            production_counts_ignoring_cfg_test("refuse_agent_principal("),
            // Runtime also checks the carried frame credential, and Home that of
            // a page which shows an app's screen.
            expected_counts(&[("elastos-server/src/api/gateway_home_token.rs", 10)]),
            "agent-principal refusal callers"
        );
        // The common launch gate has ten exclusions. A page in a tab of its own
        // has no launch: it says how it goes with the number of its opening, and
        // that one handler answers for this opening alone. Home key changes
        // require owner admission before the match. Wallet routes check their
        // own launch-token binding and refuse agent principals. A web guest of
        // the room needs the door that an admin opened and, beyond asking, the
        // session of a guest whom somebody let in. A Home that opens a paid app
        // asks this Home as a witness only while its owner serves as one, and
        // that call checks the signed question itself.
        assert_eq!(
            production_counts_ignoring_cfg_test("require_gateway_launch("),
            expected_counts(&[
                ("elastos-server/src/api/gateway_home_token.rs", 1),
                ("elastos-server/src/api/gateway_room.rs", 1),
                ("elastos-server/src/api/gateway_site.rs", 1),
            ]),
            "direct require_gateway_launch callers (home token, room, site)"
        );
        let source = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api/gateway_frontdoor.rs"),
        )
        .unwrap();
        let one_line = source.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            one_line.contains(
                "if !public && !of_a_tab && !home_keys && !sign_in && !wallet_attempt \
                 && !walletconnect_transport && !runtime_session && !cli_mint_request && !guest \
                 && !asks_the_witness(&state.data_dir, headers, path, method) {"
            ),
            "the front-door match keeps its ten exclusions"
        );
        assert!(
            one_line.contains(
                "if home_keys && super::super::home_lock_gateway::owner_session( \
                 &state.data_dir, headers, !matches!(path, \"/api/auth/home/lock\" | \
                 \"/api/auth/home/unlock\"), \
                 ) .is_err() { return refused(); } if !public"
            ),
            "Home key changes require an owner before the shared launch gate"
        );
        let start = source
            .find("match gateway_home_token::require_gateway_launch_for(")
            .expect("the front-door admission match");
        let body = &source[start..];
        let open = body.find('{').expect("the match block opens");
        let end = cfg_test_item_end(&body[open..]);
        let match_block = &body[open..open + end];
        let bytes = match_block.as_bytes();
        let (mut braces, mut parens, mut brackets, mut outer_arms, mut total_arms) =
            (0, 0, 0, 0, 0);
        let mut index = 0;
        while index < bytes.len() {
            match bytes[index] {
                b'/' if bytes.get(index + 1) == Some(&b'/') => {
                    index = match_block[index..]
                        .find('\n')
                        .map_or(bytes.len(), |at| index + at + 1);
                }
                b'/' if bytes.get(index + 1) == Some(&b'*') => {
                    index = match_block[index..]
                        .find("*/")
                        .map_or(bytes.len(), |at| index + at + 2);
                }
                b'"' => index = string_end(match_block, index),
                b'\'' => index = char_or_lifetime_end(bytes, index),
                b'r' => index = raw_string_end(match_block, index).unwrap_or(index + 1),
                b'b' if matches!(bytes.get(index + 1), Some(b'"') | Some(b'\'')) => {
                    index = if bytes[index + 1] == b'"' {
                        string_end(match_block, index + 1)
                    } else {
                        char_or_lifetime_end(bytes, index + 1)
                    };
                }
                b'{' => {
                    braces += 1;
                    index += 1;
                }
                b'}' => {
                    braces -= 1;
                    index += 1;
                }
                b'(' => {
                    parens += 1;
                    index += 1;
                }
                b')' => {
                    parens -= 1;
                    index += 1;
                }
                b'[' => {
                    brackets += 1;
                    index += 1;
                }
                b']' => {
                    brackets -= 1;
                    index += 1;
                }
                b'=' if bytes.get(index + 1) == Some(&b'>') => {
                    total_arms += 1;
                    if braces == 1 && parens == 0 && brackets == 0 {
                        outer_arms += 1;
                    }
                    index += 2;
                }
                _ => index += 1,
            }
        }
        // Nested error-response arms cannot compensate for removing an outer
        // admission decision; the total also pins those nested mappings.
        assert_eq!(outer_arms, 5, "gateway outer admission match arms");
        assert_eq!(total_arms, 8, "gateway total admission match arms");
    }

    /// Every effect of an approved step is behind the one check-and-mark.
    /// A new branch in the authorizer cannot build the witness or call an
    /// effect; both live in the function that takes the witness.
    #[test]
    fn an_effect_branch_cannot_skip_the_plan_admit() {
        let source = production_text(include_str!("resource_bridge.rs"))
            + "\n"
            + &production_text(include_str!("resource_bridge/requests.rs"));
        assert_eq!(
            source.matches("AdmittedEffect { _private: () }").count(),
            1,
            "the admit witness is built in one place"
        );
        let authorize = function_body(&source, "authorize_and_dispatch_resource_invoke");
        let checks = function_body(&source, "checks_before_plan_admit");
        let effect = function_body(&source, "dispatch_admitted_effect");
        assert_eq!(authorize.matches("checks_before_plan_admit(").count(), 1);
        assert_eq!(authorize.matches("admit_plan_effect(").count(), 1);
        assert_eq!(authorize.matches("dispatch_admitted_effect(").count(), 1);
        assert_eq!(
            checks.matches(".await").count(),
            0,
            "the checks before the plan admit do not count the one-use grant"
        );
        assert!(
            !checks.contains(".validate"),
            "validate consumes a one-use grant and stays after admit"
        );
        assert_eq!(authorize.matches("spend_invoked_capability(").count(), 1);
        let admit_at = authorize.find("admit_plan_effect(").expect("admit");
        let spend_at = authorize.find("spend_invoked_capability(").expect("spend");
        assert!(
            admit_at < spend_at,
            "admit runs before the one-use grant is counted"
        );
        let spend = function_body(&source, "spend_invoked_capability");
        let refusal_at = spend.find("ended_before_use(").expect("refusal");
        let ended = function_body(&source, "ended_before_use");
        assert!(ended.contains("plan_grant_spend_is_refused("));
        assert!(!ended.contains(".validate"), "a refusal counts no use");
        assert_eq!(spend.matches(".validate").count(), 1);
        let validate_at = spend.find(".validate_for_principal(").expect("validate");
        assert!(
            refusal_at < validate_at,
            "the refusal check runs before validate counts a use"
        );
        assert!(!checks.contains("admit_plan_effect("));
        assert!(!checks.contains("dispatch_admitted_effect("));
        assert!(effect.contains("_effect: &AdmittedEffect"));
        for name in [
            "submit_agent_plan_response",
            "protected_principal_root_resource_response",
            "launch_response",
            "send_raw",
            "reserve_model_create",
            "bus_model_provider_request",
            "bus_assistant_workspace",
        ] {
            let admitted_only = |before: &str, after: &str| {
                after.contains(name) && !before.contains(name) && !authorize.contains(name)
            };
            assert!(effect.contains(name), "{name} left the admitted effect");
            assert!(!checks.contains(name), "{name} runs before the plan admit");
            assert!(admitted_only(&checks, &effect), "{name} outside admission");
            // Both mutations must be detected for every listed effect.
            assert!(!admitted_only(&format!("{checks} {name}("), &effect));
            assert!(!admitted_only(&checks, &effect.replace(name, "")));
        }
        // A capability ask is not an approved-step effect. It stays in the
        // bridge's own request handler, and neither effect function calls it.
        for name in ["create_request_retiring", "request_capability"] {
            assert!(!authorize.contains(name), "{name}");
            assert!(!effect.contains(name), "{name}");
        }
    }

    /// A one-use grant that cannot be registered is not the instance ending.
    #[test]
    fn a_grant_that_cannot_be_registered_is_not_called_instance_ended() {
        let body = function_body(include_str!("resource_bridge.rs"), "register_one_use_grant");
        assert!(
            body.contains("\"grant not registered\""),
            "a failed registration needs a neutral reason"
        );
        assert!(
            !body.contains("instance ended"),
            "a failed registration is not the instance ending"
        );
    }

    fn function_body(source: &str, name: &str) -> String {
        let marker = format!("fn {name}(");
        let start = source
            .find(&marker)
            .unwrap_or_else(|| panic!("missing {name}"));
        let bytes = source.as_bytes();
        let mut index = start;
        let mut depth = 0i32;
        let mut seen_brace = false;
        while index < bytes.len() {
            match bytes[index] {
                b'{' => {
                    depth += 1;
                    seen_brace = true;
                }
                b'}' => {
                    depth -= 1;
                    if seen_brace && depth == 0 {
                        return source[start..=index].to_string();
                    }
                }
                _ => {}
            }
            index += 1;
        }
        panic!("unclosed {name}");
    }

    #[test]
    fn an_unheld_plan_authority_is_not_held() {
        assert!(!super::agent_plan_authority_is_held("missing-plan"));
    }

    #[cfg(unix)]
    #[test]
    fn the_submit_bridge_is_named() {
        let _ = open_submit_agent_plan;
    }
}
