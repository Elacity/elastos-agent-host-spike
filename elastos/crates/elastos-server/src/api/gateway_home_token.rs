use axum::http::{HeaderMap, HeaderValue};
use base64::Engine as _;
use elastos_wallet_contract::VerifiedWalletInvocationContext;
use rand::RngCore;

use super::*;

const HOME_LAUNCH_TOKEN_SCHEMA: &str = "elastos.home.launch-token/v4";
const HOME_LAUNCH_CONTEXT_SCHEMA: &str = "elastos.runtime.browser-launch/v1";
pub(super) const GATEWAY_AGENT_REFUSAL: &str =
    "gateway admission refuses a Home launch token whose principal is an agent";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::api) struct HomeLaunchTokenContext {
    pub session_id: String,
    pub proof_binding_id: Option<String>,
    pub grant_id: String,
    pub principal_did: Option<String>,
    pub root: crate::auth::ResolvedPrincipalRoot,
}

impl HomeLaunchTokenContext {
    pub(in crate::api) fn principal_id(&self) -> &str {
        self.root.principal_id()
    }

    pub(in crate::api) fn principal_did(&self) -> Option<&str> {
        self.principal_did.as_deref()
    }

    pub(in crate::api) fn with_principal_did(mut self, principal_did: Option<String>) -> Self {
        self.principal_did = principal_did;
        self
    }

    pub(in crate::api) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(in crate::api) fn proof_binding_id(&self) -> Option<&str> {
        self.proof_binding_id.as_deref()
    }

    pub(in crate::api) fn grant_id(&self) -> &str {
        &self.grant_id
    }

    /// The root this context resolved before it existed. R1's issuer and
    /// verifier read it here; R2 switched the G1 home_system, room and
    /// presence surfaces to it, and the remaining G1 and G2 callers still use
    /// the principal-id rule until R3-R4 switch them. R8 retires that rule.
    pub(in crate::api) fn root(&self) -> &crate::auth::ResolvedPrincipalRoot {
        &self.root
    }
}

impl HomeLaunchTokenContext {
    /// Production builds a context through `resolved`, which stores a root its
    /// caller already resolved; this constructor neither resolves nor refuses.
    /// Every production caller passes a root built by a `ResolvedPrincipalRoot`
    /// constructor, and no caller re-derives a root from the principal id.
    /// `remote_context` passes a remote root, which owns no localhost path.
    pub(in crate::api) fn resolved(
        root: crate::auth::ResolvedPrincipalRoot,
        session_id: String,
        proof_binding_id: Option<String>,
        grant_id: String,
    ) -> Self {
        Self {
            session_id,
            proof_binding_id,
            grant_id,
            principal_did: None,
            root,
        }
    }
}

#[cfg(test)]
impl HomeLaunchTokenContext {
    /// Test-only: production builds only through `resolved`. The fixture root is
    /// visibly a test root, never a stored record's root.
    pub(in crate::api) fn for_test(
        principal_id: impl Into<String>,
        session_id: impl Into<String>,
        proof_binding_id: Option<String>,
        grant_id: impl Into<String>,
        kind: crate::auth::PrincipalKind,
    ) -> Self {
        let principal_id = principal_id.into();
        Self {
            root: crate::auth::ResolvedPrincipalRoot::for_test_principal(&principal_id, kind),
            session_id: session_id.into(),
            proof_binding_id,
            grant_id: grant_id.into(),
            principal_did: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct HomeLaunchContext {
    pub(in crate::api) schema: String,
    pub(in crate::api) selected_resource: String,
    pub(in crate::api) executable_actor: String,
    pub(in crate::api) authority_actor: String,
}

impl HomeLaunchContext {
    fn direct(actor: &str) -> Self {
        Self {
            schema: HOME_LAUNCH_CONTEXT_SCHEMA.to_string(),
            selected_resource: actor.to_string(),
            executable_actor: actor.to_string(),
            authority_actor: actor.to_string(),
        }
    }

    pub(in crate::api) fn projection(selected_resource: &str, executable_actor: &str) -> Self {
        Self {
            schema: HOME_LAUNCH_CONTEXT_SCHEMA.to_string(),
            selected_resource: selected_resource.to_string(),
            executable_actor: executable_actor.to_string(),
            authority_actor: HOME_CAPSULE_ID.to_string(),
        }
    }

    pub(in crate::api) fn validate(&self) -> anyhow::Result<()> {
        if self.schema != HOME_LAUNCH_CONTEXT_SCHEMA
            || self.selected_resource.trim().is_empty()
            || self.executable_actor.trim().is_empty()
            || self.authority_actor.trim().is_empty()
            || self.selected_resource.len() > crate::documents::DOCUMENT_URI_MAX_BYTES
            || self.executable_actor.len() > 256
            || self.authority_actor.len() > 256
            || (self.authority_actor != self.executable_actor
                && self.authority_actor != HOME_CAPSULE_ID)
        {
            anyhow::bail!("home launch token has an invalid Runtime launch context");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeLaunchTokenPayload {
    schema: String,
    launch_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    renewal_nonce: Option<String>,
    launch_context: HomeLaunchContext,
    iat: u64,
    exp: u64,
    principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    principal_did: Option<String>,
    session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    proof_binding_id: Option<String>,
    grant_id: String,
    non_delegatable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeLaunchTokenEnvelope {
    payload: HomeLaunchTokenPayload,
    signature: String,
    signer_did: String,
}

/// A launch grant this Runtime verified: the one witness a bridge principal
/// may be minted from on the signed-grant path.
///
/// The seal is the private field plus the absence of any constructor other
/// than the single literal at the end of `verify_home_launch_token_value` in
/// this module. Reading the id gives no authority; the guarantee ends where a
/// `BridgePrincipal` is converted back to a string (the two named conversion
/// sites in supervisor.rs and runtime.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedLaunchGrant {
    principal_id: String,
    principal_did: Option<String>,
}

impl VerifiedLaunchGrant {
    pub(crate) fn principal_id(&self) -> &str {
        &self.principal_id
    }

    pub(crate) fn principal_did(&self) -> Option<&str> {
        self.principal_did.as_deref()
    }
}

#[cfg(unix)]
#[cfg(test)]
impl VerifiedLaunchGrant {
    /// Test-only: the one test literal of `RequiredHomeLaunchToken` builds
    /// this instead of minting a second production literal.
    pub(crate) fn for_test(principal_id: &str) -> Self {
        Self {
            principal_id: principal_id.to_string(),
            principal_did: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(in crate::api) struct RequiredHomeLaunchToken {
    pub(in crate::api) issued_at: u64,
    pub(in crate::api) expires_at: u64,
    pub(in crate::api) launch_id: String,
    pub(in crate::api) launch_context: HomeLaunchContext,
    pub(in crate::api) context: HomeLaunchTokenContext,
    pub(in crate::api) grant: VerifiedLaunchGrant,
}

/// Runtime-owned Wallet authority produced only after launch-token validation.
#[derive(Debug, Clone)]
pub(crate) struct RuntimeWalletAuthority {
    context: VerifiedWalletInvocationContext,
    root: crate::auth::ResolvedPrincipalRoot,
    principal_did: Option<String>,
}

impl RuntimeWalletAuthority {
    pub(crate) fn verified_context(&self) -> &VerifiedWalletInvocationContext {
        &self.context
    }

    pub(crate) fn root(&self) -> &crate::auth::ResolvedPrincipalRoot {
        &self.root
    }

    pub(in crate::api) fn home_launch_context(&self) -> HomeLaunchTokenContext {
        HomeLaunchTokenContext::resolved(
            self.root().clone(),
            self.context.session_id().to_string(),
            self.context.proof_binding_id().map(ToString::to_string),
            self.context.grant_id().to_string(),
        )
        .with_principal_did(self.principal_did.clone())
    }

    #[cfg(test)]
    pub(super) fn from_verified_context(
        context: VerifiedWalletInvocationContext,
        kind: crate::auth::PrincipalKind,
    ) -> Self {
        let root =
            crate::auth::ResolvedPrincipalRoot::for_test_principal(context.principal_id(), kind);
        Self {
            context,
            root,
            principal_did: None,
        }
    }

    /// The authority a persisted transaction effect was created under, rebuilt
    /// from the effect's own binding. A Wallet approval is bound to the exact
    /// launch that raised it (principal, session, proof binding, grant, actor,
    /// launch); once the Runtime restarts, the caller completing the effect
    /// holds a fresh launch, and the Wallet rightly refuses to attach the
    /// validated Chain outcome under that new binding. Completing the effect's
    /// own projection under its original binding is the only legitimate use.
    pub(in crate::api) fn from_persisted_transaction_authority(
        data_dir: &std::path::Path,
        context: VerifiedWalletInvocationContext,
    ) -> anyhow::Result<Self> {
        let root = wallet_principal_root(data_dir, context.principal_id())?;
        Ok(Self {
            context,
            root,
            principal_did: None,
        })
    }
}

#[derive(Clone, Copy)]
enum HomeLaunchOriginPolicy {
    Browser,
    InternalShell,
}

pub(crate) fn home_session_cookie_header_for_token(
    headers: &HeaderMap,
    token: &str,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    home_launch_cookie_header(
        &home_session_cookie_name(headers)?,
        token,
        HOME_LAUNCH_TOKEN_TTL_SECS,
        "/",
        secure,
    )
}

/// Gives the browser the session of `home_token` under two names.
///
/// The shared name is for the published release. That release reads
/// `{payload, signature, signer_did}` and refuses any other field. The
/// response body stays the v1 launch token. Undo restarts that release with
/// this cookie still in the browser; a v1 cookie never verifies, Home stays
/// on the passkey gate, and the update rehearsal reloads until its wait ends.
///
/// The own name belongs to this session alone. An answer changes the shared
/// cookie and those that its request carried, so one that comes late, as after
/// a sign-out whose apps stop slowly, never takes a newer session away. The
/// names are in the order of the sign-ins, so the last one is always known.
pub(in crate::api) fn give_home_session_cookies(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    home_token: &str,
    secure: bool,
    answer: &mut HeaderMap,
) {
    let cookies = (|| {
        let shared = home_session_cookie_name(headers)?;
        let token = legacy_session_cookie_token(data_dir, home_token)?;
        let own = own_home_session_cookie_name(headers, &shared, &token);
        let mut cookies = vec![
            home_session_cookie_header_for_token(headers, &token, secure)?,
            home_launch_cookie_header(&own, &token, HOME_LAUNCH_TOKEN_TTL_SECS, "/", secure)?,
        ];
        for (name, _) in home_session_cookies(headers, &shared) {
            if name != shared && name != own {
                cookies.push(clear_cookie_header(&name, secure)?);
            }
        }
        anyhow::Ok(cookies)
    })();
    for cookie in cookies.unwrap_or_default() {
        answer.append(SET_COOKIE, cookie);
    }
}

/// Takes back the shared cookie and those that this request carried.
pub(in crate::api) fn take_back_home_session_cookies(
    headers: &HeaderMap,
    secure: bool,
    answer: &mut HeaderMap,
) {
    let Ok(shared) = home_session_cookie_name(headers) else {
        return;
    };
    let mut cookies = vec![home_session_clear_cookie_header(headers, secure)];
    for (name, _) in home_session_cookies(headers, &shared) {
        if name != shared {
            cookies.push(clear_cookie_header(&name, secure));
        }
    }
    for cookie in cookies.into_iter().flatten() {
        answer.append(SET_COOKIE, cookie);
    }
}

/// This start of Home, and how many own names it has given. No clock is asked.
static HOME_START: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::auth::random_secret_hex()[..16].to_owned());
static OWN_NAMES_GIVEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The own name of this token's session: the one the browser has for it, or the
/// next one in the order since Home started.
fn own_home_session_cookie_name(headers: &HeaderMap, shared: &str, token: &str) -> String {
    let started = format!("{shared}-{}-", *HOME_START);
    let session = session_in_cookie(token);
    let mut cookies = home_session_cookies(headers, shared).into_iter();
    let had =
        cookies.find(|(name, had)| name.starts_with(&started) && session_in_cookie(had) == session);
    had.map_or_else(
        || {
            let next = OWN_NAMES_GIVEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("{started}{next:016x}")
        },
        |(name, _)| name,
    )
}

/// The session that a cookie names. The route checks the token itself.
fn session_in_cookie(token: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token);
    let token: serde_json::Value = serde_json::from_slice(&bytes.ok()?).ok()?;
    Some(token["payload"]["session_id"].as_str()?.to_owned())
}

/// The Home session cookies of this request: the shared one, then the own ones
/// of each start in their order.
fn home_session_cookies(headers: &HeaderMap, shared: &str) -> Vec<(String, String)> {
    let mut cookies: Vec<_> = headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, token)| (name.trim().to_owned(), token.trim().to_owned()))
        .filter(|(name, token)| {
            let own = name.strip_prefix(shared);
            own.is_some_and(|own| own.is_empty() || own.starts_with('-')) && !token.is_empty()
        })
        .collect();
    cookies.sort();
    cookies
}

/// The cookie of this browser's last sign-in. When that session has ended, the
/// browser is signed out: no older one comes up instead. The shared cookie does
/// not tell, because it can be from an answer that came late. Of cookies from
/// before this start of Home the shared one counts, and none when they name
/// several sessions: nobody knows which was last, and the person signs in again.
fn held_home_session_cookie_name(headers: &HeaderMap) -> anyhow::Result<String> {
    let shared = home_session_cookie_name(headers)?;
    let cookies = home_session_cookies(headers, &shared);
    let started = format!("{shared}-{}-", *HOME_START);
    if let Some((last, _)) = cookies.iter().rfind(|(name, _)| name.starts_with(&started)) {
        return Ok(last.clone());
    }
    let one =
        |pair: &[(String, String)]| session_in_cookie(&pair[0].1) == session_in_cookie(&pair[1].1);
    anyhow::ensure!(
        cookies.windows(2).all(one),
        HomeLaunchTokenError::SessionInactive
    );
    Ok(shared)
}

pub(in crate::api) fn legacy_session_cookie_token(
    data_dir: &std::path::Path,
    token: &str,
) -> anyhow::Result<String> {
    let token = token.trim();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| anyhow::anyhow!("invalid home launch token encoding"))?;
    let outer: serde_json::Value = serde_json::from_slice(&bytes)?;
    if outer.get("v").is_none() {
        serde_json::from_value::<HomeLaunchTokenEnvelope>(outer)
            .map_err(|_| anyhow::anyhow!("invalid home launch token payload"))?;
        return Ok(token.to_string());
    }
    let did = load_existing_gateway_runtime_did(data_dir)
        .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
    let (_, verified) =
        crate::auth::VerifiedLaunchTokenSigner::verify_with_payload(&bytes, &[did])?;
    let mut payload: HomeLaunchTokenPayload = serde_json::from_value(
        verified
            .get("payload")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("invalid home launch token payload"))?,
    )
    .map_err(|_| anyhow::anyhow!("invalid home launch token payload"))?;
    payload.principal_did = None;
    let (signing_key, _) = elastos_identity::load_or_create_did(data_dir)?;
    let canonical = serde_json::to_string(&serde_json::to_value(&payload)?)?;
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        &signing_key,
        HOME_LAUNCH_TOKEN_DOMAIN,
        canonical.as_bytes(),
    );
    let envelope = HomeLaunchTokenEnvelope {
        payload,
        signature,
        signer_did,
    };
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&envelope)?))
}

pub(crate) fn home_session_clear_cookie_header(
    headers: &HeaderMap,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    clear_cookie_header(&home_session_cookie_name(headers)?, secure)
}

fn clear_cookie_header(name: &str, secure: bool) -> anyhow::Result<HeaderValue> {
    let mut value = format!("{name}=; Max-Age=0; Path=/; HttpOnly; SameSite=Strict");
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

pub(crate) fn home_session_cookie_name(headers: &HeaderMap) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    // Browsers share cookies across ports. Bind the cookie name to the
    // destination authority so independent Homes retain their own sessions.
    let raw = single_browser_header(headers, "host")?
        .ok_or_else(|| anyhow::anyhow!("Home browser request is missing its host"))?
        .parse::<axum::http::uri::Authority>()?;
    let mut authority = super::gateway_origin::validated_host_authority(headers)?;
    // The shared HTTP origin normalizer strips :80. Cookie names must retain
    // that explicit port, including when the destination uses HTTPS.
    if raw.port_u16() == Some(80) {
        authority.push_str(":80");
    }
    Ok(format!(
        "{HOME_SESSION_COOKIE}-{}",
        hex::encode(Sha256::digest(authority.as_bytes()))
    ))
}

fn home_launch_cookie_header(
    name: &str,
    token: &str,
    max_age_secs: u64,
    path: &str,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    let mut value =
        format!("{name}={token}; Max-Age={max_age_secs}; Path={path}; HttpOnly; SameSite=Strict");
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}

type SessionGrant = elastos_runtime::auth::AuthSessionGrantV1;

const DEVICE_GRANT_FILE: &str = "ElastOS/System/device-launch-grant.json";
#[cfg(unix)]
const DEVICE_GRANT_MAX_BYTES: u64 = 4096;
static DEVICE_LAUNCH_GRANT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn device_grant_reason(reason: &str) -> anyhow::Error {
    anyhow::anyhow!("device launch grant {DEVICE_GRANT_FILE} is {reason}")
}

fn device_launch_grant_path(dir: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
    elastos_common::localhost::rooted_localhost_fs_path(dir, DEVICE_GRANT_FILE)
        .ok_or_else(|| anyhow::anyhow!("device grant path escaped its Home"))
}

fn read_device_launch_grant(dir: &std::path::Path) -> anyhow::Result<Option<SessionGrant>> {
    let Some(bytes) = read_device_grant_bytes(&device_launch_grant_path(dir)?)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| device_grant_reason("corrupt"))
}

#[cfg(unix)]
fn read_device_grant_bytes(path: &std::path::Path) -> anyhow::Result<Option<Vec<u8>>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(device_grant_reason("unreadable")),
    };
    if meta.file_type().is_symlink() {
        return Err(device_grant_reason("a symlink"));
    }
    let uid = unsafe { libc::geteuid() };
    if !meta.is_file() || meta.uid() != uid {
        return Err(device_grant_reason("refused"));
    }
    if meta.len() > DEVICE_GRANT_MAX_BYTES {
        return Err(device_grant_reason("oversized"));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| device_grant_reason("unreadable"))?;
    let held = file.metadata()?;
    if !held.is_file() || held.uid() != uid || held.len() > DEVICE_GRANT_MAX_BYTES {
        return Err(device_grant_reason("refused"));
    }
    let mut bytes = Vec::new();
    file.take(DEVICE_GRANT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_device_grant_bytes(_path: &std::path::Path) -> anyhow::Result<Option<Vec<u8>>> {
    Err(device_grant_reason("unsupported on this platform"))
}

fn write_device_launch_grant(dir: &std::path::Path, grant: &SessionGrant) -> anyhow::Result<()> {
    let path = device_launch_grant_path(dir)?;
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("device grant has no folder"))?;
    crate::auth_state_files::ensure_regular_auth_parent(dir, parent)?;
    crate::auth_state_files::write_secret_json_atomic(&path, grant)
}

fn device_grant_is_for(grant: &SessionGrant, principal_id: &str) -> bool {
    grant.schema == SessionGrant::SCHEMA
        && grant.principal_id == principal_id
        && grant.proof_binding_id.is_empty()
        && grant.apps == [HOME_CAPSULE_ID.to_string(), HOME_CLI_SHELL_ID.to_string()]
        && valid_local_authority_id(&grant.session_id, "local:")
        && valid_local_authority_id(&grant.grant_id, "grant:local:")
}

#[cfg(unix)]
fn lock_device_launch_grant(dir: &std::path::Path) -> anyhow::Result<crate::host_lock::FileLock> {
    let path = device_launch_grant_path(dir)?;
    let lock_path = path.with_file_name("device-launch-grant.json.lock");
    let parent = lock_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("device grant lock has no folder"))?;
    crate::auth_state_files::ensure_regular_auth_parent(dir, parent)?;
    let file = crate::auth_state_files::open_regular_lock_file(&lock_path, "device launch grant")?;
    crate::host_lock::FileLock::exclusive(file)
        .map_err(|err| anyhow::anyhow!("failed to lock device launch grant: {err}"))
}

fn with_device_grant_lock<T>(
    dir: &std::path::Path,
    operation: impl FnOnce(&std::path::Path) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _held = DEVICE_LAUNCH_GRANT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let auth_dir = home_launch_auth_data_dir(dir);
    // The mutex separates threads in this process. The file lock separates processes.
    #[cfg(unix)]
    let _grant_file_lock = lock_device_launch_grant(&auth_dir)?;
    operation(&auth_dir)
}

/// Setup has committed. Verification checks the permanent setup marker
/// independently of whether the retired file could be removed. The setup
/// marker also closes verification if unlink fails.
pub(in crate::api) fn retire_device_launch_grant(data_dir: &std::path::Path) {
    let result = with_device_grant_lock(data_dir, |dir| {
        match std::fs::remove_file(device_launch_grant_path(dir)?) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    });
    if result.is_err() {
        tracing::warn!("Could not remove the retired device launch grant");
    }
}

fn load_or_create_device_launch_grant(
    dir: &std::path::Path,
    principal_id: &str,
    now: u64,
) -> anyhow::Result<SessionGrant> {
    let _held = DEVICE_LAUNCH_GRANT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let auth_dir = home_launch_auth_data_dir(dir);
    // The mutex separates threads in this process. The file lock separates processes.
    #[cfg(unix)]
    let _grant_file_lock = lock_device_launch_grant(&auth_dir)?;
    if crate::api::auth_gateway::owner_setup_completed(&auth_dir)? {
        anyhow::bail!("This Home has an owner. Run `elastos home --cli-launch-token` and approve the request with your passkey.");
    }
    if let Some(stored) = read_device_launch_grant(&auth_dir)? {
        if !device_grant_is_for(&stored, principal_id) {
            return Err(device_grant_reason("foreign"));
        }
        if stored.expires_at > now {
            return Ok(stored);
        }
    }
    #[cfg(test)]
    tests::pause_before_device_grant_create();
    let grant = SessionGrant {
        schema: SessionGrant::SCHEMA.to_string(),
        grant_id: format!("grant:local:{}", uuid_like_token()),
        session_id: format!("local:{}", uuid_like_token()),
        principal_id: principal_id.to_string(),
        principal_did: None,
        proof_binding_id: String::new(),
        issued_at: now,
        expires_at: now.saturating_add(HOME_LAUNCH_TOKEN_TTL_SECS),
        apps: vec![HOME_CAPSULE_ID.to_string(), HOME_CLI_SHELL_ID.to_string()],
    };
    write_device_launch_grant(&auth_dir, &grant)?;
    Ok(grant)
}

fn local_device_root(
    data_dir: &std::path::Path,
) -> anyhow::Result<crate::auth::ResolvedPrincipalRoot> {
    let (_signing_key, did) = elastos_identity::load_or_create_did(data_dir)?;
    let principal_id = elastos_runtime::auth::PrincipalId::device_did(&did)
        .as_str()
        .to_string();
    crate::auth::ResolvedPrincipalRoot::resolve(data_dir, data_dir, &principal_id)
}

pub(in crate::api) fn local_home_launch_token_context(
    data_dir: &std::path::Path,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let root = local_device_root(data_dir)?;
    let grant = load_or_create_device_launch_grant(data_dir, root.principal_id(), now_ts())?;
    Ok(HomeLaunchTokenContext::resolved(
        root,
        grant.session_id,
        None,
        grant.grant_id,
    ))
}

/// Launch context for a signed agent stop that has no live request token: a
/// failed-stop retry at start, or another admin signing a demoted owner's stop.
/// One site holds both callers so the launch-context census stays tree-wide.
pub(in crate::api) fn agent_stop_signer_context(
    root: crate::auth::ResolvedPrincipalRoot,
    principal_id: &str,
    proof_binding_id: Option<String>,
    kind: &str,
) -> HomeLaunchTokenContext {
    HomeLaunchTokenContext::resolved(
        root,
        format!("session:{kind}:{principal_id}"),
        proof_binding_id,
        format!("grant:{kind}:{principal_id}"),
    )
}

pub(crate) fn uuid_like_token() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub(crate) fn issue_local_runtime_home_launch_token(
    data_dir: &std::path::Path,
    app: &str,
) -> anyhow::Result<String> {
    if app != HOME_CAPSULE_ID && app != HOME_CLI_SHELL_ID {
        anyhow::bail!("device launch authority is limited to home and home-cli");
    }
    let context = local_home_launch_token_context(data_dir)?;
    issue_home_launch_token_with_context(data_dir, app, &context)
}

/// A device session whose live grant names `apps`. Tests use this when a
/// non-shell app must verify. Production minting does not.
#[cfg(test)]
pub(crate) fn bind_device_session_grant(
    data_dir: &std::path::Path,
    apps: &[&str],
) -> anyhow::Result<HomeLaunchTokenContext> {
    let root = local_device_root(data_dir)?;
    let now = crate::auth::now_ts();
    let proof_binding_id = format!("proof:device-test:{}", uuid_like_token());
    let session_id = format!("local:{}", uuid_like_token());
    let grant_id = format!("grant:local:{}", uuid_like_token());
    crate::auth::store_session_grant(
        &home_launch_auth_data_dir(data_dir),
        elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: grant_id.clone(),
            session_id: session_id.clone(),
            principal_id: root.principal_id().to_string(),
            principal_did: None,
            proof_binding_id: proof_binding_id.clone(),
            issued_at: now,
            expires_at: now.saturating_add(HOME_LAUNCH_TOKEN_TTL_SECS),
            apps: apps.iter().copied().map(str::to_string).collect(),
        },
    )?;
    Ok(HomeLaunchTokenContext::resolved(
        root,
        session_id,
        Some(proof_binding_id),
        grant_id,
    ))
}

#[cfg(test)]
pub(crate) fn issue_home_launch_token(
    data_dir: &std::path::Path,
    app: &str,
) -> anyhow::Result<String> {
    let context = if app == HOME_CAPSULE_ID || app == HOME_CLI_SHELL_ID {
        local_home_launch_token_context(data_dir)?
    } else {
        bind_device_session_grant(data_dir, &[app])?
    };
    issue_home_launch_token_with_context(data_dir, app, &context)
}

pub(crate) fn issue_home_launch_token_for_auth_grant(
    data_dir: &std::path::Path,
    app: &str,
    grant: &elastos_runtime::auth::AuthSessionGrantV1,
) -> anyhow::Result<String> {
    let root = launch_principal_root(
        data_dir,
        &home_launch_auth_data_dir(data_dir),
        &grant.principal_id,
    )?;
    require_grant_proof_binding_owner(&home_launch_auth_data_dir(data_dir), grant)?;
    issue_home_launch_token_for_verified_grant(data_dir, app, grant, root)
}

/// The stored grant names one principal, so its proof binding must be the
/// record stored on that same principal. Runtime sign-in writes grants today,
/// but a stored grant that names person B while carrying person A's proof
/// binding must not mint B a token from A's record.
fn require_grant_proof_binding_owner(
    auth_data_dir: &std::path::Path,
    grant: &elastos_runtime::auth::AuthSessionGrantV1,
) -> anyhow::Result<()> {
    let binding_owner =
        crate::auth::load_principal_for_proof_binding(auth_data_dir, &grant.proof_binding_id)?;
    if binding_owner.principal_id != grant.principal_id {
        anyhow::bail!("auth session grant proof binding belongs to another principal");
    }
    Ok(())
}

/// The same issuer for a grant whose root verified recovery material proves,
/// not a stored record. The recovery import issues its replacement grant
/// before the recovered record is committed, so the caller passes the root the
/// verified Recovery Kit established.
pub(in crate::api) fn issue_home_launch_token_for_verified_grant(
    data_dir: &std::path::Path,
    app: &str,
    grant: &elastos_runtime::auth::AuthSessionGrantV1,
    root: crate::auth::ResolvedPrincipalRoot,
) -> anyhow::Result<String> {
    if !grant.apps.iter().any(|allowed| allowed == app) {
        anyhow::bail!("auth session grant is not authorized for app");
    }
    // The root comes from the caller. Its person is the one record of whose
    // data the issued context describes, so a grant naming another person is
    // refused here rather than in the token.
    root.require_for(&grant.principal_id)?;
    // Recovery prepares tokens before it atomically commits the new grant.
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::direct(app),
        &HomeLaunchTokenContext::resolved(
            root,
            grant.session_id.clone(),
            Some(grant.proof_binding_id.clone()),
            grant.grant_id.clone(),
        )
        .with_principal_did(grant.principal_did.clone()),
        now_ts(),
        LaunchExpiry::Prepared(grant.expires_at),
    )
}

pub(in crate::api) fn issue_home_launch_token_with_context(
    data_dir: &std::path::Path,
    app: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::direct(app),
        context,
        now_ts(),
        LaunchExpiry::Grant,
    )
}

pub(in crate::api) fn issue_home_projection_launch_token_with_context(
    data_dir: &std::path::Path,
    selected_resource: &str,
    executable_actor: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::projection(selected_resource, executable_actor),
        context,
        now_ts(),
        LaunchExpiry::Grant,
    )
}

/// The internal grant for one Agent Host start. The resource is that agent,
/// the executable is the host `verify_agent_host` named, and the lifetime is
/// at most 60 seconds. The System route calls this only after it has consumed
/// the one-use passkey step-up for the same agent.
pub(in crate::api) fn issue_home_agent_launch_token_with_context(
    data_dir: &std::path::Path,
    agent_id: &str,
    executable_actor: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    let token = issue_short_home_projection_launch_token_with_context(
        data_dir,
        &format!("elastos://agent/{agent_id}"),
        executable_actor,
        context,
    )?;
    #[cfg(test)]
    note_agent_launch_grant_minted(data_dir);
    Ok(token)
}

/// Counts grants this process minted for one Home. A refused Start stays at
/// zero, including a refusal that happens before the guest is asked to run.
#[cfg(test)]
static AGENT_LAUNCH_GRANTS_MINTED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, u64>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
fn note_agent_launch_grant_minted(data_dir: &std::path::Path) {
    *AGENT_LAUNCH_GRANTS_MINTED
        .lock()
        .expect("agent launch mint counter")
        .entry(data_dir.to_path_buf())
        .or_insert(0) += 1;
}

#[cfg(test)]
pub(in crate::api) fn agent_launch_grants_minted_for_test(data_dir: &std::path::Path) -> u64 {
    AGENT_LAUNCH_GRANTS_MINTED
        .lock()
        .expect("agent launch mint counter")
        .get(data_dir)
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
pub(in crate::api) fn issue_home_agent_launch_token_at_for_test(
    data_dir: &std::path::Path,
    agent_id: &str,
    executable_actor: &str,
    context: &HomeLaunchTokenContext,
    issued_at: u64,
    expires_at: u64,
) -> anyhow::Result<String> {
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::projection(&format!("elastos://agent/{agent_id}"), executable_actor),
        context,
        issued_at,
        LaunchExpiry::Cap(expires_at),
    )
}

/// Test seam: the same projection issuer with the issue time supplied, so a
/// test can issue two tokens from one clock reading instead of racing the
/// wall clock between them.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn issue_home_projection_launch_token_with_context_at(
    data_dir: &std::path::Path,
    selected_resource: &str,
    executable_actor: &str,
    context: &HomeLaunchTokenContext,
    issued_at: u64,
) -> anyhow::Result<String> {
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::projection(selected_resource, executable_actor),
        context,
        issued_at,
        LaunchExpiry::Grant,
    )
}

#[cfg(test)]
static HOME_LAUNCH_SIGNATURE_CALLS: std::sync::Mutex<Vec<(std::path::PathBuf, u64)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn note_home_launch_signature_for_test(data_dir: &std::path::Path) {
    let mut guard = HOME_LAUNCH_SIGNATURE_CALLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = guard.iter_mut().find(|(path, _)| path == data_dir) {
        entry.1 = entry.1.saturating_add(1);
    } else {
        guard.push((data_dir.to_path_buf(), 1));
    }
}

#[cfg(test)]
pub(super) fn home_launch_signature_calls_for_test(data_dir: &std::path::Path) -> u64 {
    HOME_LAUNCH_SIGNATURE_CALLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .find(|(path, _)| path == data_dir)
        .map(|(_, count)| *count)
        .unwrap_or(0)
}

pub(in crate::api) enum LaunchExpiry {
    Grant,
    Cap(u64),
    Prepared(u64),
}

pub(in crate::api) fn issue_home_launch_token_at(
    data_dir: &std::path::Path,
    launch_context: &HomeLaunchContext,
    context: &HomeLaunchTokenContext,
    issued_at: u64,
    grant_expires_at: LaunchExpiry,
) -> anyhow::Result<String> {
    issue_home_launch_token_at_with_identity(
        data_dir,
        launch_context,
        context,
        issued_at,
        grant_expires_at,
        None,
    )
}

fn issue_home_launch_token_at_with_identity(
    data_dir: &std::path::Path,
    launch_context: &HomeLaunchContext,
    context: &HomeLaunchTokenContext,
    issued_at: u64,
    grant_expires_at: LaunchExpiry,
    previous_launch_id: Option<&str>,
) -> anyhow::Result<String> {
    #[cfg(test)]
    note_home_launch_signature_for_test(data_dir);
    launch_context.validate()?;
    if context.principal_id().trim().is_empty()
        || context.session_id().trim().is_empty()
        || context.grant_id().trim().is_empty()
        || context
            .principal_did()
            .is_some_and(|did| did.trim().is_empty())
    {
        anyhow::bail!("home launch token is missing authority context");
    }
    let app = launch_token_grant_app(context.proof_binding_id(), launch_context);
    let ttl = HOME_LAUNCH_TOKEN_TTL_SECS;
    let bound = grant_bound_token_expiry(data_dir, context, app, issued_at, ttl);
    let expires_at = match grant_expires_at {
        LaunchExpiry::Prepared(expiry) => match bound {
            Ok(grant_exp) => grant_exp.min(expiry),
            Err(GrantLookup::NotActive) => issued_at.saturating_add(ttl).min(expiry),
            Err(err) => return Err(err.into_error()),
        },
        LaunchExpiry::Cap(expiry) => bound.map_err(GrantLookup::into_error)?.min(expiry),
        LaunchExpiry::Grant => bound.map_err(GrantLookup::into_error)?,
    };
    crate::auth::prepare_principal_root_lifecycle(data_dir)?;
    let (signing_key, _did) = elastos_identity::load_or_create_did(data_dir)?;
    let payload = HomeLaunchTokenPayload {
        schema: HOME_LAUNCH_TOKEN_SCHEMA.to_string(),
        launch_id: previous_launch_id
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("launch:{}", uuid_like_token())),
        renewal_nonce: previous_launch_id.map(|_| uuid_like_token()),
        launch_context: launch_context.clone(),
        iat: issued_at,
        exp: expires_at,
        principal_id: context.principal_id().to_string(),
        principal_did: context.principal_did().map(ToString::to_string),
        session_id: context.session_id().to_string(),
        proof_binding_id: context.proof_binding_id().map(ToString::to_string),
        grant_id: context.grant_id().to_string(),
        non_delegatable: true,
    };
    let payload = serde_json::to_vec(&payload)?;
    let bytes =
        crate::signature_envelope::sign_envelope(&signing_key, &payload, HOME_LAUNCH_TOKEN_DOMAIN)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn grant_bound_token_expiry(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    app: &str,
    issued_at: u64,
    ttl_secs: u64,
) -> Result<u64, GrantLookup> {
    let grant_exp = grant_bound_expiry(
        data_dir,
        context.principal_id(),
        context.session_id(),
        context.proof_binding_id(),
        context.grant_id(),
        app,
    )?;
    Ok(issued_at.saturating_add(ttl_secs).min(grant_exp))
}

#[derive(Debug)]
pub(super) enum GrantLookup {
    NotActive,
    Mismatch,
    Unauthorized,
    Refused(String),
}

impl std::fmt::Display for GrantLookup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            GrantLookup::NotActive => "home launch token auth session is not active",
            GrantLookup::Mismatch => "home launch token authority context mismatch",
            GrantLookup::Unauthorized => "auth session grant is not authorized for app",
            GrantLookup::Refused(reason) => reason.as_str(),
        })
    }
}

impl std::error::Error for GrantLookup {}

impl GrantLookup {
    /// A session that is no longer active answers as a lapsed launch
    /// (`HomeLaunchTokenError::SessionInactive`), so Home asks to reopen
    /// (401) instead of answering an internal error. Other lookups keep
    /// their own refusal.
    pub(super) fn into_error(self) -> anyhow::Error {
        match self {
            GrantLookup::NotActive => {
                tracing::warn!("home launch token auth session is not active");
                anyhow::Error::from(HomeLaunchTokenError::SessionInactive)
            }
            other => anyhow::Error::from(other),
        }
    }
}

/// The grant of a session that still lives: a signed-in session, including a
/// wallet sign-in, or the device token used before owner setup.
fn live_session_grant(
    data_dir: &std::path::Path,
    session_id: &str,
    proof_binding_id: Option<&str>,
) -> Result<SessionGrant, GrantLookup> {
    let now = now_ts();
    let auth_dir = home_launch_auth_data_dir(data_dir);
    if proof_binding_id.is_none() {
        if crate::api::auth_gateway::owner_setup_completed(&auth_dir).unwrap_or(true) {
            return Err(GrantLookup::NotActive);
        }
        let grant = match read_device_launch_grant(&auth_dir) {
            Ok(Some(grant)) => grant,
            Ok(None) => return Err(GrantLookup::NotActive),
            Err(err) => return Err(GrantLookup::Refused(err.to_string())),
        };
        if grant.expires_at <= now || grant.session_id != session_id {
            return Err(GrantLookup::NotActive);
        }
        if !grant.proof_binding_id.is_empty() {
            return Err(GrantLookup::Mismatch);
        }
        return Ok(grant);
    }
    crate::auth::load_active_session_grant(&auth_dir, session_id, now)
        .map_err(|_| GrantLookup::NotActive)
}

pub(super) fn grant_bound_expiry(
    data_dir: &std::path::Path,
    principal_id: &str,
    session_id: &str,
    proof_binding_id: Option<&str>,
    grant_id: &str,
    app: &str,
) -> Result<u64, GrantLookup> {
    let grant = live_session_grant(data_dir, session_id, proof_binding_id)?;
    let proof_matches = match proof_binding_id {
        Some(proof) => grant.proof_binding_id == proof,
        None => grant.proof_binding_id.is_empty(),
    };
    if grant.principal_id != principal_id || grant.grant_id != grant_id || !proof_matches {
        return Err(GrantLookup::Mismatch);
    }
    if !grant.apps.iter().any(|allowed| allowed == app) {
        return Err(GrantLookup::Unauthorized);
    }
    Ok(grant.expires_at)
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn issue_expired_home_launch_token_with_context(
    data_dir: &std::path::Path,
    app: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::direct(app),
        context,
        now_ts().saturating_sub(HOME_LAUNCH_TOKEN_TTL_SECS + 1),
        LaunchExpiry::Grant,
    )
}

#[cfg(test)]
#[cfg(unix)]
pub(crate) fn issue_expired_home_projection_token_with_context(
    data_dir: &std::path::Path,
    app: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::projection(app, app),
        context,
        now_ts().saturating_sub(HOME_LAUNCH_TOKEN_TTL_SECS + 1),
        LaunchExpiry::Grant,
    )
}

/// Only the token tests ask without the person the token names.
#[cfg(test)]
pub(crate) fn require_home_launch_token(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    expected_app: &str,
) -> anyhow::Result<()> {
    require_home_launch_token_context(data_dir, headers, expected_app).map(|_| ())
}

pub(crate) fn require_home_launch_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    expected_app: &str,
) -> anyhow::Result<HomeLaunchTokenContext> {
    require_home_launch_grant(data_dir, headers, expected_app).map(|required| required.context)
}

pub(super) fn require_home_launch_grant(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    expected_app: &str,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[expected_app],
        None,
        HomeLaunchOriginPolicy::Browser,
    )
}

pub(crate) fn require_home_launch_token_for_any_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<HomeLaunchTokenContext> {
    require_home_launch_token_for_any_from(data_dir, headers, allowed_apps, None)
        .map(|required| required.context)
}

/// The grant app named by a verified launch token. Proof-bound tokens and
/// launch-bound tokens name `authority_actor`. A proofless unbound device
/// token names `executable_actor`, matching issue and verify.
pub(super) fn launch_token_grant_app<'a>(
    proof_binding_id: Option<&str>,
    launch_context: &'a HomeLaunchContext,
) -> &'a str {
    match (
        proof_binding_id.is_none(),
        launch_context.selected_resource.starts_with(LAUNCH_BOUND),
    ) {
        (true, false) => launch_context.executable_actor.as_str(),
        _ => launch_context.authority_actor.as_str(),
    }
}

pub(in crate::api) fn ensure_live_session_grant(
    data_dir: &std::path::Path,
    session_id: &str,
    principal_id: &str,
    grant_id: &str,
    proof_binding_id: Option<&str>,
) -> anyhow::Result<()> {
    let grant = match live_session_grant(data_dir, session_id, proof_binding_id) {
        Ok(grant) => grant,
        Err(GrantLookup::Refused(reason)) => anyhow::bail!("{reason}"),
        Err(_) => anyhow::bail!("auth session is not active"),
    };
    if grant.principal_id != principal_id || grant.grant_id != grant_id {
        anyhow::bail!("auth session is not active");
    }
    if let Some(proof_binding_id) = proof_binding_id {
        let auth_dir = home_launch_auth_data_dir(data_dir);
        let holds = crate::auth::load_principal_for_proof_binding(&auth_dir, proof_binding_id)
            .is_ok_and(|principal| {
                principal.principal_id == principal_id
                    && crate::auth::ensure_proof_binding_not_revoked(&principal).is_ok()
            });
        if grant.proof_binding_id != proof_binding_id || !holds {
            anyhow::bail!("auth session is not active");
        }
    }
    Ok(())
}

pub(in crate::api) fn ensure_live_stream_session(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    ensure_live_session_grant(
        data_dir,
        context.session_id(),
        context.principal_id(),
        context.grant_id(),
        context.proof_binding_id(),
    )
}

pub(crate) fn require_home_launch_token_for_any_app_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<(String, HomeLaunchTokenContext)> {
    require_home_launch_token_for_any_from(data_dir, headers, allowed_apps, None)
        .map(|required| (required.launch_context.executable_actor, required.context))
}

pub(crate) fn require_home_projection_launch_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    selected_resource: &str,
    executable_actor: &str,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let required =
        require_home_launch_token_for_any_from(data_dir, headers, &[executable_actor], None)?;
    if required.launch_context.selected_resource != selected_resource
        || required.launch_context.executable_actor != executable_actor
    {
        anyhow::bail!("home launch token projection authority mismatch");
    }
    Ok(required.context)
}

pub(crate) fn require_home_viewer_launch_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    executable_actor: &str,
) -> anyhow::Result<(String, HomeLaunchTokenContext)> {
    let required =
        require_home_launch_token_for_any_from(data_dir, headers, &[executable_actor], None)?;
    Ok((required.launch_context.selected_resource, required.context))
}

/// Internal, CID-bound owner grant. Its lifetime is capped at one minute.
pub(in crate::api) fn issue_home_resident_launch_token(
    data_dir: &std::path::Path,
    cid: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    require_resident_owner(data_dir, context)?;
    issue_short_home_projection_launch_token_with_context(
        data_dir,
        &format!("elastos://bundle/{cid}"),
        "home-shell",
        context,
    )
}

/// Agent starts and resident starts share the same grant-bound, one-minute signer.
fn issue_short_home_projection_launch_token_with_context(
    data_dir: &std::path::Path,
    selected_resource: &str,
    executable_actor: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    let issued_at = now_ts();
    let expiry = grant_bound_token_expiry(data_dir, context, HOME_CAPSULE_ID, issued_at, 60)
        .map_err(GrantLookup::into_error)?;
    issue_home_launch_token_at(
        data_dir,
        &HomeLaunchContext::projection(selected_resource, executable_actor),
        context,
        issued_at,
        LaunchExpiry::Cap(expiry),
    )
}

/// When this sign-in session ends, or `None` once it is over: signed out,
/// expired, or its passkey revoked.
#[cfg(unix)]
pub(in crate::api) fn home_session_expiry(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> Option<u64> {
    grant_bound_expiry(
        data_dir,
        context.principal_id(),
        context.session_id(),
        context.proof_binding_id(),
        context.grant_id(),
        HOME_CAPSULE_ID,
    )
    .ok()
}

pub(in crate::api) fn require_resident_owner(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    if context.root().kind() != Some(crate::auth::PrincipalKind::Human) {
        anyhow::bail!("a human Home owner is required");
    }
    require_admin_principal(&home_launch_auth_data_dir(data_dir), context)
}

pub(crate) fn require_internal_shell_resident_principal(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    cid: &str,
) -> anyhow::Result<crate::resource_bridge::BridgePrincipal> {
    internal_shell_launch_grant_principal(data_dir, headers, &["home-shell"], |required| {
        if required.launch_context
            != HomeLaunchContext::projection(&format!("elastos://bundle/{cid}"), "home-shell")
        {
            anyhow::bail!("home_shell_resident_grant_mismatch");
        }
        require_resident_owner(data_dir, &required.context)?;
        if required.expires_at.saturating_sub(required.issued_at) > 60 {
            anyhow::bail!("home_shell_resident_grant_mismatch");
        }
        Ok(())
    })
    .map(|(principal, ())| principal)
}

pub(crate) fn require_internal_shell_content_open_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &["home-shell"],
        None,
        HomeLaunchOriginPolicy::InternalShell,
    )?;
    if required.launch_context.selected_resource != "home"
        || required.launch_context.authority_actor != HOME_CAPSULE_ID
    {
        anyhow::bail!("home_shell_content_open_grant_mismatch");
    }
    refuse_agent_principal(&required.context)?;
    Ok(required.context)
}

/// Return the bridge principal and the owner-checked document selection, if any.
pub(crate) fn require_internal_shell_launch_grant_principal(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<(crate::resource_bridge::BridgePrincipal, Option<String>)> {
    internal_shell_launch_grant_principal(data_dir, headers, allowed_apps, |required| {
        let selected = &required.launch_context.selected_resource;
        if !selected.contains("://") {
            return Ok(None);
        }
        if required.launch_context.executable_actor != "documents" {
            anyhow::bail!("document_launch_actor_mismatch");
        }
        // The guest receives the readable object after the owner check.
        let auth_dir = home_launch_auth_data_dir(data_dir);
        let principal = required.context.principal_id();
        let launch = crate::documents::authorize_launch_uri(&auth_dir, principal, selected)?;
        Ok(Some(launch.selection(&auth_dir, principal)?.to_string()))
    })
}

/// Verify the grant once and apply the launch-specific checks before constructing
/// the bridge principal.
fn internal_shell_launch_grant_principal<T>(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
    check: impl FnOnce(&RequiredHomeLaunchToken) -> anyhow::Result<T>,
) -> anyhow::Result<(crate::resource_bridge::BridgePrincipal, T)> {
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        allowed_apps,
        None,
        HomeLaunchOriginPolicy::InternalShell,
    )?;
    let selection = check(&required)?;
    Ok((
        crate::resource_bridge::BridgePrincipal::from_grant(
            &required.grant,
            required.context.session_id(),
            required.context.grant_id(),
        ),
        selection,
    ))
}

pub(crate) fn require_internal_shell_agent_launch_grant(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    agent_id: &str,
    executable_actor: &str,
) -> anyhow::Result<(crate::resource_bridge::BridgePrincipal, String, u64)> {
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[executable_actor],
        None,
        HomeLaunchOriginPolicy::InternalShell,
    )?;
    if required.launch_context.selected_resource != format!("elastos://agent/{agent_id}")
        || required.launch_context.executable_actor != executable_actor
        || required.expires_at.saturating_sub(required.issued_at) > 60
    {
        anyhow::bail!("agent launch grant binding mismatch");
    }
    Ok((
        crate::resource_bridge::BridgePrincipal::from_grant(
            &required.grant,
            required.context.session_id(),
            required.context.grant_id(),
        ),
        required.launch_id,
        required.expires_at,
    ))
}

/// A page's launch token carried by the shell to the Runtime (no browser
/// provenance on the request), bound to exactly `selected_resource` with
/// `executable_actor` as its executable.
pub(crate) fn require_internal_shell_projection_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    selected_resource: &str,
    executable_actor: &str,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let (id, content_name, binding, _token, context) =
        require_launch_bound_token(data_dir, headers, executable_actor, true)?;
    if format!("{LAUNCH_BOUND}{id}/{content_name}/{binding}") != selected_resource {
        anyhow::bail!("kept_launch_grant_mismatch");
    }
    Ok(context)
}

/// A page's own token for a kept content launch, in the one header: bound to
/// `elastos://launch/<id>/<content>/<binding>`, with `page` as its executable, under the browser
/// policy (the page's frame) or the internal-shell one (the gateway asking
/// the Runtime). Gives the launch id, the token as carried, and its context.
/// The only check that takes a launch-bound token.
pub(crate) fn require_launch_bound_token(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    page: &str,
    internal_shell: bool,
) -> anyhow::Result<(String, String, String, String, HomeLaunchTokenContext)> {
    let token = single_home_launch_token_header(headers)?
        .ok_or_else(|| anyhow::anyhow!("missing home launch token"))?;
    let expected_did = load_existing_gateway_runtime_did(data_dir)
        .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
    let auth_data_dir = home_launch_auth_data_dir(data_dir);
    let required = verify_home_launch_token_value(
        data_dir,
        &token,
        &[page],
        expected_did,
        &auth_data_dir,
        LaunchBound::Required,
        false,
    )?;
    match internal_shell {
        true => require_internal_shell_origin(headers)?,
        false => require_capsule_browser_origin(headers)?,
    }
    let bound = &required.launch_context.selected_resource;
    let (id, rest) = bound
        .strip_prefix(LAUNCH_BOUND)
        .and_then(|value| value.split_once('/'))
        .ok_or_else(|| anyhow::anyhow!("home launch token is not bound to a content launch"))?;
    let (content_name, binding) = rest
        .split_once('/')
        .filter(|(name, binding)| {
            !name.is_empty() && !name.contains("..") && !binding.contains('/')
        })
        .ok_or_else(|| anyhow::anyhow!("home launch token is not bound to a content launch"))?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("home launch token is not bound to a content launch");
    }
    if binding.len() != 32 || !binding.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("home launch token is not bound to a content launch");
    }
    refuse_agent_principal(&required.context)?;
    Ok((
        id.to_string(),
        content_name.to_string(),
        binding.to_string(),
        token.trim().to_string(),
        required.context,
    ))
}

pub(crate) fn require_home_token(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<()> {
    require_home_token_context(data_dir, headers).map(|_| ())
}

/// Runtime reads the principal from the carried Home credential and checks
/// that credential against its own trusted Home.
pub(in crate::api) fn verify_frame_principal(
    data_dir: &std::path::Path,
    token: &str,
) -> anyhow::Result<String> {
    let launch = require_carried_home_launch_token(data_dir, token, &[HOME_CAPSULE_ID])?;
    refuse_agent_principal(&launch.context)?;
    if let Some(reason) = home_frame_binding_refusal(data_dir, &launch.context) {
        anyhow::bail!(reason);
    }
    Ok(launch.context.principal_id().to_owned())
}

/// Forward only the Home token selected by browser admission. If both
/// credentials are present, admission verifies both and prefers the cookie.
/// After that admission the cookie wins over an older header from the same
/// session.
pub(super) fn require_frame_launch(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<(HomeLaunchTokenContext, String)> {
    let context = require_home_token_context(data_dir, headers)?;
    let (header, cookie) =
        home_launch_token_candidates(headers, Some(&held_home_session_cookie_name(headers)?))?;
    let token = cookie
        .or(header)
        .ok_or_else(|| anyhow::anyhow!("missing home launch token"))?;
    Ok((context, token))
}

pub(crate) fn require_home_token_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[HOME_CAPSULE_ID],
        Some(&held_home_session_cookie_name(headers)?),
        HomeLaunchOriginPolicy::Browser,
    )
    .map(|required| required.context)
}

/// Launch and content open use the Home document at `/home/` or one of its
/// exact `index.html` aliases, or a CLI grant naming `home-cli`. The Home
/// session alone cannot act as an internal client.
pub(crate) fn require_home_page_or_cli_launch_context(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let context = if headers.contains_key("origin")
        || headers.contains_key("referer")
        || headers.contains_key("sec-fetch-site")
    {
        require_home_page_launch_request(headers)?;
        require_home_token_context(data_dir, headers)?
    } else {
        let required = require_home_launch_token_for_any_from_with_origin(
            data_dir,
            headers,
            &["home-cli"],
            None,
            HomeLaunchOriginPolicy::InternalShell,
        )
        .map_err(|_| anyhow::anyhow!("home_page_only"))?;
        if required.launch_context.selected_resource != "home-launch"
            || required.launch_context.authority_actor != HOME_CAPSULE_ID
        {
            anyhow::bail!("home_cli_launch_grant_mismatch");
        }
        required.context
    };
    refuse_agent_principal(&context)?;
    Ok(context)
}

/// The actor of a terminal grant for one app change. No other route lists it,
/// so this grant cannot open an app, lock Home or reach a wallet.
pub(super) const APP_CHANGE_ACTOR: &str = "home-app-change";

pub(super) fn from_terminal(headers: &HeaderMap) -> bool {
    ["origin", "referer", "sec-fetch-site"]
        .iter()
        .all(|name| !headers.contains_key(*name))
}

/// A live terminal grant for an app change, still held by a Home owner.
pub(super) fn require_app_change_grant(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    change: Option<&str>,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[APP_CHANGE_ACTOR],
        None,
        HomeLaunchOriginPolicy::InternalShell,
    )?;
    let launch = &required.launch_context;
    if launch.authority_actor != HOME_CAPSULE_ID
        || change.is_some_and(|change| change != launch.selected_resource)
    {
        anyhow::bail!("home_cli_launch_grant_mismatch");
    }
    require_resident_owner(data_dir, &required.context)?;
    Ok(required.context)
}

/// Identify the verified projection before Home's general wallet authority
/// can consider it. Only the exact launch routes consume this grant.
pub(crate) fn verified_home_cli_launch_grant(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> bool {
    require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &["home-cli"],
        None,
        HomeLaunchOriginPolicy::InternalShell,
    )
    .is_ok_and(|required| required.launch_context.selected_resource == "home-launch")
}

fn require_home_page_launch_request(headers: &HeaderMap) -> anyhow::Result<()> {
    let page = (|| {
        let origin = home_browser_origin(headers)?;
        let presented = single_browser_header(headers, "origin")?
            .ok_or_else(|| anyhow::anyhow!("missing origin"))?;
        let referer = single_browser_header(headers, "referer")?
            .ok_or_else(|| anyhow::anyhow!("missing referer"))?;
        let site = single_browser_header(headers, "sec-fetch-site")?
            .ok_or_else(|| anyhow::anyhow!("missing fetch site"))?;
        let page = url::Url::parse(referer)?;
        anyhow::ensure!(
            presented == origin
                && site == "same-origin"
                && page.origin().ascii_serialization() == origin
                && matches!(
                    page.path(),
                    "/home/" | "/home/index.html" | "/apps/home/index.html"
                )
                && page.username().is_empty()
                && page.password().is_none()
                && page.fragment().is_none(),
            "wrong Home page"
        );
        Ok::<_, anyhow::Error>(())
    })();
    page.map_err(|_| anyhow::anyhow!("home_page_only"))
}

/// A launch token the Browser page can renew. Other failures stay opaque.
#[derive(Debug)]
pub(in crate::api) enum HomeLaunchTokenError {
    Expired,
    SessionInactive,
}

impl std::fmt::Display for HomeLaunchTokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Expired => "home launch token expired",
            Self::SessionInactive => "home launch token auth session is not active",
        })
    }
}

impl std::error::Error for HomeLaunchTokenError {}

pub(in crate::api) fn home_launch_token_needs_reopen(err: &anyhow::Error) -> bool {
    matches!(
        err.chain()
            .find_map(|source| source.downcast_ref::<HomeLaunchTokenError>()),
        Some(HomeLaunchTokenError::Expired | HomeLaunchTokenError::SessionInactive)
    )
}

/// Home can renew only a signature-checked Browser launch token.
/// The actor allow-list runs before expiry, so another app's token cannot
/// surface `HomeLaunchTokenError` through this check.
pub(in crate::api) fn browser_launch_reopen_error(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> Option<anyhow::Error> {
    let err = require_signed_browser_launch(data_dir, headers).err()?;
    if home_launch_token_needs_reopen(&err) {
        Some(err)
    } else {
        None
    }
}

fn require_signed_browser_launch(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<()> {
    require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[BROWSER_CAPSULE_ID],
        None,
        presented_launch_origin_policy(headers),
    )
    .map(|_| ())
}

fn presented_launch_origin_policy(headers: &HeaderMap) -> HomeLaunchOriginPolicy {
    if headers.contains_key("origin")
        || headers.contains_key("referer")
        || headers.contains_key("sec-fetch-site")
    {
        HomeLaunchOriginPolicy::Browser
    } else {
        HomeLaunchOriginPolicy::InternalShell
    }
}

/// Verify a launch before body extraction. The handler retains its actor gate.
/// The front door's admission of `path`: a page's read of its kept launch is
/// admitted by that page's launch-bound token and nothing else; every other
/// path as [`require_gateway_launch`], which takes no launch-bound token.
pub(super) fn require_gateway_launch_for(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    path: &str,
) -> anyhow::Result<()> {
    if matches!(
        path,
        "/api/apps/home/launch"
            | "/api/home/launch/content"
            | "/api/apps/home/launch/open"
            | "/api/apps/home/launch/resident"
    ) {
        return require_home_page_or_cli_launch_context(data_dir, headers).map(|_| ());
    }
    if from_terminal(headers)
        && matches!(
            path,
            "/api/home/apps/install"
                | "/api/home/apps/remove"
                | "/api/home/provider-bundles/uninstall"
        )
    {
        // The route compares the grant with the change it is asked to make.
        return require_app_change_grant(data_dir, headers, None).map(|_| ());
    }
    match launch_read_page(path) {
        Some(page) => require_launch_bound_token(data_dir, headers, page, false).map(|_| ()),
        None => require_gateway_launch(data_dir, headers),
    }
}

pub(super) fn require_gateway_launch(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<()> {
    if let Ok(context) = require_home_token_context(data_dir, headers) {
        refuse_agent_principal(&context)?;
        return Ok(());
    }
    let token = single_home_launch_token_header(headers)?
        .ok_or_else(|| anyhow::anyhow!("missing launch token"))?;
    if token.len() > 16 * 1024 {
        anyhow::bail!("invalid launch token");
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&token)?;
    let did = load_existing_gateway_runtime_did(data_dir)
        .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
    let (_, verified) =
        crate::auth::VerifiedLaunchTokenSigner::verify_with_payload(&bytes, &[did])?;
    let envelope: HomeLaunchTokenEnvelope = serde_json::from_value(verified)?;
    let launch = &envelope.payload.launch_context;
    let actor = &launch.executable_actor;
    if (actor == "home-cli" && launch.selected_resource == "home-launch")
        || actor == "home-shell"
        || actor == APP_CHANGE_ACTOR
    {
        anyhow::bail!("home_launch_grant_scope_mismatch");
    }
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[actor],
        None,
        presented_launch_origin_policy(headers),
    )?;
    refuse_agent_principal(&required.context)
}

/// Refuse a token whose resolved principal is an Agent. Both success paths of
/// [`require_gateway_launch`] run this before they admit. Home page, CLI,
/// internal shell content open, and launch-bound reads use the same fence.
/// `Some(Human)` and `None` (the
/// device arm) pass. The kind is the one the root resolved, never a re-read of
/// the auth store and never a guess from the root string.
fn refuse_agent_principal(context: &HomeLaunchTokenContext) -> anyhow::Result<()> {
    if context.root().kind() == Some(crate::auth::PrincipalKind::Agent) {
        anyhow::bail!(GATEWAY_AGENT_REFUSAL);
    }
    Ok(())
}

/// The page whose kept launch `path` reads, for the two page reads only, in
/// their routes' shape: `/api/viewers/<page>/launch/output/<one name>` and
/// `/api/viewers/<page>/launch/content/<path>`.
pub(super) fn launch_read_page(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/viewers/")?;
    let (page, rest) = rest.split_once('/')?;
    let read = match (
        rest.strip_prefix("launch/output/"),
        rest.strip_prefix("launch/content/"),
    ) {
        (Some(name), _) => !name.is_empty() && !name.contains('/'),
        (_, Some(path)) => !path.is_empty(),
        _ => false,
    };
    (read && !page.is_empty()).then_some(page)
}

pub(crate) fn home_launch_token_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-elastos-home-token")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

/// Project a verified launch-token v4 context into private Wallet Bus authority.
pub(in crate::api) fn require_runtime_wallet_authority(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<RuntimeWalletAuthority> {
    let required = require_home_launch_token_for_any_from(data_dir, headers, allowed_apps, None)?;
    runtime_wallet_authority(data_dir, &required)
}

pub(in crate::api) fn require_internal_shell_runtime_wallet_authority(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<RuntimeWalletAuthority> {
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        allowed_apps,
        None,
        HomeLaunchOriginPolicy::InternalShell,
    )?;
    runtime_wallet_authority(data_dir, &required)
}

pub(in crate::api) fn require_home_runtime_wallet_authority(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let required = require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        &[HOME_CAPSULE_ID],
        Some(&held_home_session_cookie_name(headers)?),
        HomeLaunchOriginPolicy::Browser,
    )?;
    runtime_wallet_authority(data_dir, &required)
}

/// The auth store the launch token's grant was validated against. The reason is
/// generic here; the chain stays in the log and the recovery boundary answers 403.
pub(super) fn wallet_principal_root(
    data_dir: &std::path::Path,
    principal_id: &str,
) -> anyhow::Result<crate::auth::ResolvedPrincipalRoot> {
    crate::auth::ResolvedPrincipalRoot::resolve(
        data_dir,
        &home_launch_auth_data_dir(data_dir),
        principal_id,
    )
    .map_err(|err| {
        tracing::warn!(
            principal_id = %principal_id,
            error = %format!("{err:#}"),
            "Wallet authority principal root unresolved"
        );
        anyhow::anyhow!("Wallet authority principal root unresolved")
    })
}

/// A launch context's root, resolved in the store its grant was validated
/// against. A missing or unreadable record refuses with a named error; there is
/// no id-rule fallback.
pub(in crate::api) fn launch_principal_root(
    data_dir: &std::path::Path,
    auth_data_dir: &std::path::Path,
    principal_id: &str,
) -> anyhow::Result<crate::auth::ResolvedPrincipalRoot> {
    crate::auth::ResolvedPrincipalRoot::resolve(data_dir, auth_data_dir, principal_id).map_err(
        |err| {
            tracing::warn!(
                principal_id = %principal_id,
                error = %format!("{err:#}"),
                "Home launch principal root unresolved"
            );
            anyhow::anyhow!("Home launch principal root unresolved")
        },
    )
}

/// The Wallet authority carried by an app capsule's own launch token.
///
/// Same rule as every other authority here: it comes from a verified launch
/// token for one of the named capsules, never from the shape of a route. It
/// exists because a creator capsule already mints this authority to publish --
/// this only lets a read-only surface ask the same question without widening
/// what the capsule may do.
pub(in crate::api) fn require_app_runtime_wallet_authority(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<RuntimeWalletAuthority> {
    let required = require_home_launch_token_for_any_from(data_dir, headers, allowed_apps, None)?;
    refuse_agent_principal(&required.context)?;
    runtime_wallet_authority(data_dir, &required)
}

pub(in crate::api) fn runtime_wallet_authority(
    _data_dir: &std::path::Path,
    required: &RequiredHomeLaunchToken,
) -> anyhow::Result<RuntimeWalletAuthority> {
    let context = VerifiedWalletInvocationContext::new(
        required.context.principal_id().to_string(),
        required.context.session_id().to_string(),
        required.context.proof_binding_id().map(ToString::to_string),
        required.context.grant_id().to_string(),
        required.launch_context.executable_actor.clone(),
        required.launch_id.clone(),
    )
    .map_err(|err| anyhow::anyhow!("invalid verified Wallet authority: {err}"))?;
    let root = required.context.root().clone();
    Ok(RuntimeWalletAuthority {
        context,
        root,
        principal_did: required.context.principal_did.clone(),
    })
}

pub(in crate::api) fn require_home_launch_token_binding(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
) -> anyhow::Result<RequiredHomeLaunchToken> {
    let required = require_home_launch_token_for_any_from(data_dir, headers, allowed_apps, None)?;
    // Routes the front door exempts from `require_gateway_launch_for` (the
    // wallet sign-in and WalletConnect transports) still reach this binding.
    refuse_agent_principal(&required.context)?;
    Ok(required)
}

fn require_home_launch_token_for_any_from(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
    cookie_name: Option<&str>,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    require_home_launch_token_for_any_from_with_origin(
        data_dir,
        headers,
        allowed_apps,
        cookie_name,
        HomeLaunchOriginPolicy::Browser,
    )
}

fn require_home_launch_token_for_any_from_with_origin(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
    cookie_name: Option<&str>,
    origin_policy: HomeLaunchOriginPolicy,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    let (header_token, cookie_token) = home_launch_token_candidates(headers, cookie_name)?;
    if header_token.is_none() && cookie_token.is_none() {
        anyhow::bail!("missing home launch token");
    }
    let expected_did = load_existing_gateway_runtime_did(data_dir)
        .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
    let auth_data_dir = home_launch_auth_data_dir(data_dir);
    require_home_launch_token_for_any_from_expected_did(
        data_dir,
        headers,
        allowed_apps,
        cookie_name,
        expected_did,
        &auth_data_dir,
        origin_policy,
    )
}

fn require_home_launch_token_for_any_from_expected_did(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    allowed_apps: &[&str],
    cookie_name: Option<&str>,
    expected_did: String,
    auth_data_dir: &std::path::Path,
    origin_policy: HomeLaunchOriginPolicy,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    let (header_token, cookie_token) = home_launch_token_candidates(headers, cookie_name)?;
    let required = match (header_token.as_deref(), cookie_token.as_deref()) {
        (None, None) => anyhow::bail!("missing home launch token"),
        (Some(token), None) | (None, Some(token)) => {
            require_home_launch_token_value_from_expected_did(
                data_dir,
                token,
                allowed_apps,
                expected_did,
                auth_data_dir,
            )?
        }
        (Some(header), Some(cookie)) if header == cookie => {
            require_home_launch_token_value_from_expected_did(
                data_dir,
                header,
                allowed_apps,
                expected_did,
                auth_data_dir,
            )?
        }
        (Some(header), Some(cookie)) => {
            // Session refresh rotates the cookie while open tabs still hold
            // the prior mint, so a divergent pair is only a conflict when the
            // two tokens verify to different session authorities. Same
            // authority answers with the cookie, the newest server-set mint.
            let from_cookie = require_home_launch_token_value_from_expected_did(
                data_dir,
                cookie,
                allowed_apps,
                expected_did.clone(),
                auth_data_dir,
            );
            let from_header = require_home_launch_token_value_from_expected_did(
                data_dir,
                header,
                allowed_apps,
                expected_did,
                auth_data_dir,
            );
            match (from_cookie, from_header) {
                (Ok(from_cookie), Ok(from_header))
                    if from_cookie.context == from_header.context =>
                {
                    from_cookie
                }
                _ => anyhow::bail!("conflicting Home launch-token authorities"),
            }
        }
    };
    match origin_policy {
        HomeLaunchOriginPolicy::Browser
            if required.launch_context.executable_actor == HOME_CAPSULE_ID =>
        {
            require_exact_home_browser_origin(headers)?
        }
        HomeLaunchOriginPolicy::Browser => require_capsule_browser_origin(headers)?,
        HomeLaunchOriginPolicy::InternalShell => require_internal_shell_origin(headers)?,
    }
    Ok(required)
}

pub(in crate::api) fn require_carried_home_launch_token(
    data_dir: &std::path::Path,
    token: &str,
    allowed_apps: &[&str],
) -> anyhow::Result<RequiredHomeLaunchToken> {
    let expected_did = load_existing_gateway_runtime_did(data_dir)
        .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
    let auth_data_dir = home_launch_auth_data_dir(data_dir);
    require_home_launch_token_value_from_expected_did(
        data_dir,
        token,
        allowed_apps,
        expected_did,
        &auth_data_dir,
    )
}

/// Test-only entry to the one verifier below with the signer DID a subordinate
/// gateway loads from its trusted-signer configuration. The verifier arm and
/// its result stay the production ones.
#[cfg(test)]
pub(in crate::api) fn require_home_launch_token_value_from_expected_did_for_test(
    data_dir: &std::path::Path,
    token: &str,
    allowed_apps: &[&str],
    expected_did: String,
    auth_data_dir: &std::path::Path,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    require_home_launch_token_value_from_expected_did(
        data_dir,
        token,
        allowed_apps,
        expected_did,
        auth_data_dir,
    )
}

/// The bound resource of a page's token for a kept content launch:
/// `elastos://launch/<launch id>/<content>/<binding>`.
pub(crate) const LAUNCH_BOUND: &str = "elastos://launch/";

/// How long a page's token for a kept launch lives: the life of the kept
/// launch (`page_launch.rs`, `KEPT_FOR`).
pub(crate) const LAUNCH_PAGE_TOKEN_TTL_SECS: u64 = 15 * 60;

/// A page's token for a kept launch: bound to its id, content name and per-open binding, with
/// the page as its executable, for the person `context` names; it expires at
/// the earlier of 15 minutes and the person's session grant.
pub(in crate::api) fn issue_launch_page_token(
    data_dir: &std::path::Path,
    id: &str,
    page: &str,
    content_name: &str,
    binding: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<String> {
    let issued_at = now_ts();
    let ttl = LAUNCH_PAGE_TOKEN_TTL_SECS;
    let expires_at = grant_bound_token_expiry(data_dir, context, HOME_CAPSULE_ID, issued_at, ttl)
        .map_err(GrantLookup::into_error)?;
    let bound = format!("{LAUNCH_BOUND}{id}/{content_name}/{binding}");
    let launch_context = HomeLaunchContext::projection(&bound, page);
    issue_home_launch_token_at(
        data_dir,
        &launch_context,
        context,
        issued_at,
        LaunchExpiry::Cap(expires_at),
    )
}

/// Whether a check takes a token bound to a kept content launch. Every Home
/// check refuses one, except the two reads of a page's kept launch, which take
/// only one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunchBound {
    Refused,
    Required,
}

fn require_home_launch_token_value_from_expected_did(
    data_dir: &std::path::Path,
    token: &str,
    allowed_apps: &[&str],
    expected_did: String,
    auth_data_dir: &std::path::Path,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    let refused = LaunchBound::Refused;
    verify_home_launch_token_value(
        data_dir,
        token,
        allowed_apps,
        expected_did,
        auth_data_dir,
        refused,
        false,
    )
}

fn verify_home_launch_token_value(
    data_dir: &std::path::Path,
    token: &str,
    allowed_apps: &[&str],
    expected_did: String,
    auth_data_dir: &std::path::Path,
    launch_bound: LaunchBound,
    allow_expired: bool,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    let token = token.trim();
    if token.is_empty() || token.len() > 16 * 1024 {
        anyhow::bail!("invalid home launch token encoding");
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| anyhow::anyhow!("invalid home launch token encoding"))?;
    let expected_dids = vec![expected_did];
    let (signer, verified) =
        crate::auth::VerifiedLaunchTokenSigner::verify_with_payload(&bytes, &expected_dids)
            .map_err(|err| anyhow::anyhow!("invalid home launch token: {}", err))?;
    require_launch_token_schema(&verified)?;
    let envelope: HomeLaunchTokenEnvelope = serde_json::from_value(verified)
        .map_err(|_| anyhow::anyhow!("invalid home launch token payload"))?;
    envelope.payload.launch_context.validate()?;
    let bound = envelope
        .payload
        .launch_context
        .selected_resource
        .starts_with(LAUNCH_BOUND);
    match (launch_bound, bound) {
        (LaunchBound::Refused, true) => {
            anyhow::bail!("home launch token is bound to a content launch")
        }
        (LaunchBound::Required, false) => {
            anyhow::bail!("home launch token is not bound to a content launch")
        }
        _ => {}
    }
    if !valid_home_launch_id(&envelope.payload.launch_id) {
        anyhow::bail!("home launch token has an invalid launch id");
    }
    if envelope
        .payload
        .renewal_nonce
        .as_ref()
        .is_some_and(|nonce| nonce.len() != 32 || !nonce.chars().all(|ch| ch.is_ascii_hexdigit()))
    {
        anyhow::bail!("home launch token has an invalid renewal nonce");
    }
    if !allowed_apps
        .iter()
        .any(|app| envelope.payload.launch_context.executable_actor == *app)
    {
        anyhow::bail!("home launch token is not authorized for this provider");
    }
    let now = now_ts();
    if envelope.payload.exp <= now && !allow_expired {
        return Err(anyhow::Error::from(HomeLaunchTokenError::Expired));
    }
    if envelope.payload.iat > now.saturating_add(60)
        || envelope.payload.exp <= envelope.payload.iat
        || envelope.payload.exp.saturating_sub(envelope.payload.iat) > HOME_LAUNCH_TOKEN_TTL_SECS
    {
        anyhow::bail!("home launch token lifetime is invalid");
    }
    if !envelope.payload.non_delegatable {
        anyhow::bail!("home launch token must be non-delegatable");
    }
    if envelope.payload.session_id.trim().is_empty()
        || envelope.payload.principal_id.trim().is_empty()
        || envelope.payload.grant_id.trim().is_empty()
        || envelope
            .payload
            .principal_did
            .as_deref()
            .is_some_and(|did| did.trim().is_empty())
    {
        anyhow::bail!("home launch token is missing authority context");
    }
    let mut principal_did = None;
    let root = match envelope.payload.proof_binding_id.as_deref() {
        Some(proof_binding_id) if proof_binding_id.trim().is_empty() => {
            anyhow::bail!("home launch token is missing authority context")
        }
        Some(proof_binding_id) => {
            let grant = crate::auth::load_active_session_grant(
                auth_data_dir,
                &envelope.payload.session_id,
                now,
            )
            .map_err(|_| anyhow::Error::from(HomeLaunchTokenError::SessionInactive))?;
            if grant.principal_id != envelope.payload.principal_id
                || grant.proof_binding_id != proof_binding_id
                || grant.grant_id != envelope.payload.grant_id
                || !grant
                    .apps
                    .iter()
                    .any(|app| app == &envelope.payload.launch_context.authority_actor)
            {
                anyhow::bail!("home launch token authority context mismatch");
            }
            // The stored session says whose identity this is. A token from
            // before the session had one, and the cookie that older releases
            // read, name none. A token that names another is refused, and so is
            // a session that names this computer.
            let named = &envelope.payload.principal_did;
            let computers = grant.principal_did.as_ref() == Some(&expected_dids[0]);
            if computers || (named.is_some() && *named != grant.principal_did) {
                return Err(GrantLookup::Mismatch.into());
            }
            principal_did = grant.principal_did;
            launch_principal_root(data_dir, auth_data_dir, &envelope.payload.principal_id)?
        }
        None => {
            let expected_principal =
                elastos_runtime::auth::PrincipalId::device_did(&expected_dids[0]);
            if envelope.payload.principal_id != expected_principal.as_str()
                || envelope.payload.principal_did.is_some()
                || !valid_local_authority_id(&envelope.payload.session_id, "local:")
                || !valid_local_authority_id(&envelope.payload.grant_id, "grant:local:")
            {
                anyhow::bail!(
                    "proofless home launch token is not exact Runtime-local device authority"
                );
            }
            // A launch-bound page token is not an app token. App routes already
            // refuse one. Every other proofless device token is Home's own shell.
            let actor = envelope.payload.launch_context.executable_actor.as_str();
            if !bound && actor != HOME_CAPSULE_ID && actor != HOME_CLI_SHELL_ID {
                anyhow::bail!("proofless home launch token is limited to home and home-cli");
            }
            let app = if bound {
                envelope.payload.launch_context.authority_actor.as_str()
            } else {
                actor
            };
            let grant_exp = grant_bound_expiry(
                auth_data_dir,
                expected_principal.as_str(),
                &envelope.payload.session_id,
                None,
                &envelope.payload.grant_id,
                app,
            )
            .map_err(GrantLookup::into_error)?;
            if envelope.payload.exp > grant_exp {
                anyhow::bail!("home launch token lifetime is invalid");
            }
            if crate::auth::stored_principal_record(auth_data_dir, expected_principal.as_str())?
                .is_some()
            {
                crate::auth::ResolvedPrincipalRoot::resolve(
                    data_dir,
                    auth_data_dir,
                    expected_principal.as_str(),
                )?
            } else {
                crate::auth::ResolvedPrincipalRoot::verified_device_signer(&signer)
            }
        }
    };
    // The verified principal is copied before the root moves into the
    // context. This literal is the only production construction.
    let grant = VerifiedLaunchGrant {
        principal_id: root.principal_id().to_string(),
        principal_did: principal_did.clone(),
    };
    Ok(RequiredHomeLaunchToken {
        issued_at: envelope.payload.iat,
        expires_at: envelope.payload.exp,
        launch_id: envelope.payload.launch_id,
        launch_context: envelope.payload.launch_context,
        context: HomeLaunchTokenContext::resolved(
            root,
            envelope.payload.session_id,
            envelope.payload.proof_binding_id,
            envelope.payload.grant_id,
        )
        .with_principal_did(principal_did),
        grant,
    })
}

/// Home renews the credential for its existing Browser window. The page,
/// Internet-use scope and cleanup continue to share their original launch ID.
pub(in crate::api) fn renew_browser_launch_for_home(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    target: &str,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<Option<String>> {
    let Some(previous) = single_browser_header(headers, "x-elastos-browser-renew-token")? else {
        return Ok(None);
    };
    anyhow::ensure!(
        target == BROWSER_CAPSULE_ID,
        "Browser renewal requires the Browser target"
    );
    let expected_did = load_existing_gateway_runtime_did(data_dir)
        .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
    // Only this Home-authorized path accepts an expired credential. Its signed
    // scope still needs the same active grant as the current Home authority.
    let old = verify_home_launch_token_value(
        data_dir,
        previous,
        &[BROWSER_CAPSULE_ID],
        expected_did,
        &home_launch_auth_data_dir(data_dir),
        LaunchBound::Refused,
        true,
    )?;
    anyhow::ensure!(
        old.context == *context
            && old.launch_context
                == HomeLaunchContext::projection(BROWSER_CAPSULE_ID, BROWSER_CAPSULE_ID),
        "Browser renewal authority changed"
    );
    issue_home_launch_token_at_with_identity(
        data_dir,
        &old.launch_context,
        context,
        now_ts(),
        LaunchExpiry::Grant,
        Some(&old.launch_id),
    )
    .map(Some)
}

fn require_launch_token_schema(value: &serde_json::Value) -> anyhow::Result<()> {
    if value
        .get("payload")
        .and_then(|payload| payload.get("schema"))
        .and_then(serde_json::Value::as_str)
        != Some(HOME_LAUNCH_TOKEN_SCHEMA)
    {
        anyhow::bail!("unsupported home launch token schema");
    }
    Ok(())
}

fn valid_home_launch_id(value: &str) -> bool {
    value
        .strip_prefix("launch:")
        .is_some_and(|suffix| suffix.len() == 32 && suffix.chars().all(|ch| ch.is_ascii_hexdigit()))
}

fn valid_local_authority_id(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|suffix| suffix.len() == 32 && suffix.chars().all(|ch| ch.is_ascii_hexdigit()))
}

fn require_capsule_browser_origin(headers: &HeaderMap) -> anyhow::Result<()> {
    single_browser_header(headers, axum::http::header::HOST.as_str())?
        .ok_or_else(|| anyhow::anyhow!("capsule browser request is missing its host"))?
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| anyhow::anyhow!("capsule browser request has an invalid host"))?;
    let origin = single_browser_header(headers, axum::http::header::ORIGIN.as_str())?
        .ok_or_else(|| anyhow::anyhow!("capsule browser request is missing its opaque origin"))?;
    if origin != "null" {
        anyhow::bail!("home launch token requires an opaque capsule origin");
    }
    Ok(())
}

/// The origin a Home browser request was addressed to (scheme and Host).
pub(in crate::api) fn home_browser_origin(headers: &HeaderMap) -> anyhow::Result<String> {
    let host = single_browser_header(headers, axum::http::header::HOST.as_str())?
        .ok_or_else(|| anyhow::anyhow!("Home browser request is missing its host"))?;
    let authority = host
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| anyhow::anyhow!("Home browser request has an invalid host"))?;
    let scheme = if super::request_uses_tls(headers) {
        "https"
    } else {
        "http"
    };
    Ok(url::Url::parse(&format!("{scheme}://{authority}"))?
        .origin()
        .ascii_serialization())
}

fn require_exact_home_browser_origin(headers: &HeaderMap) -> anyhow::Result<()> {
    let expected = home_browser_origin(headers)?;
    let mut has_same_origin_provenance = false;
    if let Some(origin) = single_browser_header(headers, axum::http::header::ORIGIN.as_str())? {
        let parsed = url::Url::parse(origin)
            .map_err(|_| anyhow::anyhow!("Home browser request has an invalid origin"))?;
        if origin != expected || parsed.origin().ascii_serialization() != expected {
            anyhow::bail!("Home browser request requires the exact destination origin");
        }
        has_same_origin_provenance = true;
    }
    if let Some(referer) = single_browser_header(headers, axum::http::header::REFERER.as_str())? {
        let parsed = url::Url::parse(referer)
            .map_err(|_| anyhow::anyhow!("Home browser request has an invalid referer"))?;
        if parsed.origin().ascii_serialization() != expected
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.fragment().is_some()
        {
            anyhow::bail!("Home browser request requires the exact destination origin");
        }
        has_same_origin_provenance = true;
    }
    if let Some(site) = single_browser_header(headers, "sec-fetch-site")? {
        if site != "same-origin" {
            anyhow::bail!("Home browser request requires a same-origin fetch context");
        }
        has_same_origin_provenance = true;
    }
    if !has_same_origin_provenance {
        anyhow::bail!("Home browser request is missing same-origin provenance");
    }
    Ok(())
}

fn require_internal_shell_origin(headers: &HeaderMap) -> anyhow::Result<()> {
    if headers.contains_key(axum::http::header::ORIGIN)
        || headers.contains_key(axum::http::header::REFERER)
        || headers.contains_key("sec-fetch-site")
    {
        anyhow::bail!("internal launch transfer must not carry browser provenance");
    }
    Ok(())
}

/// The people named by the signed Home tokens a request carries. The route
/// still decides whether a token is good for it. A token signed by anyone else
/// names nobody here, and no route takes it.
pub(super) fn signed_principals(data_dir: &std::path::Path, headers: &HeaderMap) -> Vec<String> {
    let Some(did) = load_existing_gateway_runtime_did(data_dir) else {
        return Vec::new();
    };
    let cookie = held_home_session_cookie_name(headers)
        .and_then(|name| single_cookie_value(headers, &name))
        .ok()
        .flatten();
    let header = headers
        .get_all("x-elastos-home-token")
        .iter()
        .filter_map(|value| Some(value.to_str().ok()?.trim().to_owned()));
    header
        .chain(cookie)
        .filter_map(|token| {
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(token)
                .ok()?;
            let (_, token) = crate::auth::VerifiedLaunchTokenSigner::verify_with_payload(
                &bytes,
                std::slice::from_ref(&did),
            )
            .ok()?;
            Some(token["payload"]["principal_id"].as_str()?.to_owned())
        })
        .collect()
}

fn single_home_launch_token_header(headers: &HeaderMap) -> anyhow::Result<Option<String>> {
    let mut values = headers.get_all("x-elastos-home-token").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        anyhow::bail!("duplicate home launch token header");
    }
    let value = value
        .to_str()
        .map_err(|_| anyhow::anyhow!("invalid home launch token header"))?
        .trim();
    if value.is_empty() {
        return Ok(None);
    }
    Ok(Some(value.to_string()))
}

fn home_launch_token_candidates(
    headers: &HeaderMap,
    cookie_name: Option<&str>,
) -> anyhow::Result<(Option<String>, Option<String>)> {
    let header = single_home_launch_token_header(headers)?;
    let cookie = match cookie_name {
        Some(name) => single_cookie_value(headers, name)?,
        None => None,
    };
    Ok((header, cookie))
}

fn single_cookie_value(headers: &HeaderMap, name: &str) -> anyhow::Result<Option<String>> {
    let mut cookie_headers = headers.get_all(axum::http::header::COOKIE).iter();
    let Some(cookie_header) = cookie_headers.next() else {
        return Ok(None);
    };
    if cookie_headers.next().is_some() {
        anyhow::bail!("duplicate Cookie headers");
    }
    let cookie_header = cookie_header
        .to_str()
        .map_err(|_| anyhow::anyhow!("invalid Cookie header"))?;
    let mut values = cookie_header.split(';').filter_map(|entry| {
        let (key, value) = entry.trim().split_once('=')?;
        (key.trim() == name).then(|| value.trim().to_string())
    });
    let value = values.next().filter(|value| !value.is_empty());
    if values.next().is_some() {
        anyhow::bail!("duplicate {name} cookies");
    }
    Ok(value)
}

fn single_browser_header<'a>(
    headers: &'a HeaderMap,
    name: &str,
) -> anyhow::Result<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        anyhow::bail!("browser request has duplicate {name} headers");
    }
    value
        .to_str()
        .map(Some)
        .map_err(|_| anyhow::anyhow!("browser request has an invalid {name} header"))
}

pub(crate) fn home_launch_auth_data_dir(data_dir: &std::path::Path) -> PathBuf {
    #[cfg(test)]
    if let Some(path) = TEST_HOME_LAUNCH_AUTH_DATA_DIR.with(|value| value.borrow().clone()) {
        return path;
    }
    std::env::var_os(HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV)
        .and_then(|value| {
            let value = value.into_string().ok()?;
            let value = value.trim();
            if value.is_empty() {
                None
            } else {
                Some(PathBuf::from(value))
            }
        })
        .unwrap_or_else(|| data_dir.to_path_buf())
}

#[cfg(test)]
thread_local! {
    static TEST_HOME_LAUNCH_AUTH_DATA_DIR: std::cell::RefCell<Option<PathBuf>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(test)]
pub(crate) struct TestHomeLaunchAuthDataDir {
    previous: Option<PathBuf>,
}

#[cfg(test)]
impl Drop for TestHomeLaunchAuthDataDir {
    fn drop(&mut self) {
        TEST_HOME_LAUNCH_AUTH_DATA_DIR.with(|value| {
            *value.borrow_mut() = self.previous.take();
        });
    }
}

#[cfg(test)]
pub(crate) fn set_test_home_launch_auth_data_dir(
    data_dir: &std::path::Path,
) -> TestHomeLaunchAuthDataDir {
    let previous = TEST_HOME_LAUNCH_AUTH_DATA_DIR
        .with(|value| value.borrow_mut().replace(data_dir.to_path_buf()));
    TestHomeLaunchAuthDataDir { previous }
}

#[cfg(test)]
pub(in crate::api) fn decode_home_launch_token_payload_for_test(token: &str) -> serde_json::Value {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    if value.get("v").is_some() {
        let envelope: crate::signature_envelope::EnvelopeV1 =
            serde_json::from_slice(&bytes).unwrap();
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(envelope.payload_b64)
            .unwrap();
        serde_json::from_slice(&payload).unwrap()
    } else {
        value["payload"].clone()
    }
}

#[cfg(all(test, unix))]
pub(crate) use tests::sign_direct_launch_for_test;

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static PAUSE_DEVICE_GRANT_CREATE: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }

    static DEVICE_GRANT_ENTERED: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
        std::sync::Mutex::new(None);
    static DEVICE_GRANT_RELEASE: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>> =
        std::sync::Mutex::new(None);

    pub(super) fn pause_before_device_grant_create() {
        if let Ok(dir) = std::env::var("ELASTOS_DEVICE_GRANT_PAUSE") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::write(dir.join(format!("entered-{}", std::process::id())), b"1")
                .expect("device grant pause marker");
            let release = dir.join("release");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !release.exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "device grant pause was not released"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            return;
        }
        if !PAUSE_DEVICE_GRANT_CREATE.with(|flag| flag.replace(false)) {
            return;
        }
        let sender = DEVICE_GRANT_ENTERED.lock().unwrap().take();
        if let Some(sender) = sender {
            let _ = sender.send(());
        }
        let receiver = DEVICE_GRANT_RELEASE.lock().unwrap().take();
        if let Some(receiver) = receiver {
            let _ = receiver.recv();
        }
    }

    #[test]
    fn for_test_maps_each_argument_to_its_own_getter() {
        let context = HomeLaunchTokenContext::for_test(
            "principal:t",
            "session:t",
            Some("proof:t".to_string()),
            "grant:t",
            crate::auth::PrincipalKind::Human,
        );
        assert_eq!(context.principal_id(), "principal:t");
        assert_eq!(context.session_id(), "session:t");
        assert_eq!(context.proof_binding_id(), Some("proof:t"));
        assert_eq!(context.grant_id(), "grant:t");
    }

    #[test]
    fn launch_context_reads_its_principal_from_its_root() {
        let context = HomeLaunchTokenContext::for_test(
            "person:local:context-root-person",
            "session:root-person",
            Some("proof:root-person".to_string()),
            "grant:root-person",
            crate::auth::PrincipalKind::Human,
        );
        assert_eq!(context.principal_id(), "person:local:context-root-person");
        assert_eq!(context.principal_id(), context.root().principal_id());
    }

    #[test]
    fn verified_grant_token_refuses_a_root_for_another_principal() {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:root-mismatch".to_string(),
            session_id: "auth:root-mismatch".to_string(),
            principal_did: None,
            principal_id: "person:local:grant-person".to_string(),
            proof_binding_id: "proof:root-mismatch".to_string(),
            issued_at: now,
            expires_at: now + 600,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        let root = crate::auth::ResolvedPrincipalRoot::for_test_principal(
            "person:local:other-person",
            crate::auth::PrincipalKind::Human,
        );
        let refused =
            issue_home_launch_token_for_verified_grant(dir.path(), HOME_CAPSULE_ID, &grant, root)
                .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "resolved root belongs to another principal"
        );
    }

    #[cfg(unix)]
    fn capsule_headers(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "null".parse().unwrap());
        headers
    }

    #[cfg(unix)]
    #[test]
    fn agility_v1_cookie_and_carried_legacy_journey() {
        let dir = tempfile::tempdir().unwrap();
        let token = issue_local_runtime_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
        let cookie =
            format!("elastos_home_launch={token}; Path=/; HttpOnly; SameSite=Strict; Secure");
        assert!(cookie.len() < 3500, "v1 cookie is {} bytes", cookie.len());
        require_carried_home_launch_token(dir.path(), &token, &[HOME_CAPSULE_ID]).unwrap();
        let legacy = sign_launch_token_for_test(
            dir.path(),
            decode_launch_token(&token),
            HOME_LAUNCH_TOKEN_DOMAIN,
        );
        require_carried_home_launch_token(dir.path(), &legacy, &[HOME_CAPSULE_ID]).unwrap();
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&token)
            .unwrap();
        let original: crate::signature_envelope::EnvelopeV1 =
            serde_json::from_slice(&bytes).unwrap();
        for tamper_payload in [false, true] {
            let mut envelope = original.clone();
            if tamper_payload {
                envelope.payload_b64 =
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"{}");
            } else {
                envelope.signatures[0].alg = "future".into();
            }
            let token = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&envelope).unwrap());
            assert!(
                require_carried_home_launch_token(dir.path(), &token, &[HOME_CAPSULE_ID]).is_err()
            );
        }
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(legacy)
            .unwrap();
        let mut legacy: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for version in [
            serde_json::json!(1),
            serde_json::json!(2),
            serde_json::Value::Null,
        ] {
            legacy["v"] = version;
            let claimed = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&legacy).unwrap());
            assert!(
                require_carried_home_launch_token(dir.path(), &claimed, &[HOME_CAPSULE_ID])
                    .is_err()
            );
        }
    }

    /// Tag v2.0.1 parses the session cookie as `{payload, signature, signer_did}`
    /// and refuses every other field before it checks the signature.
    #[cfg(unix)]
    fn published_release_accepts_session_cookie(
        data_dir: &std::path::Path,
        token: &str,
    ) -> anyhow::Result<()> {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(token.trim())
            .map_err(|_| anyhow::anyhow!("invalid home launch token encoding"))?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid home launch token payload"))?;
        let schema = value
            .get("payload")
            .and_then(|payload| payload.get("schema"))
            .and_then(|schema| schema.as_str());
        anyhow::ensure!(
            schema == Some(HOME_LAUNCH_TOKEN_SCHEMA),
            "unsupported home launch token schema"
        );
        let envelope: HomeLaunchTokenEnvelope = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid home launch token payload"))?;
        let did = load_existing_gateway_runtime_did(data_dir)
            .ok_or_else(|| anyhow::anyhow!("gateway identity is unavailable"))?;
        crate::crypto::verify_signed_json_envelope_against_dids(
            &bytes,
            HOME_LAUNCH_TOKEN_DOMAIN,
            &[did],
        )?;
        envelope.payload.launch_context.validate()?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn session_cookie_stays_readable_by_the_published_release() {
        let dir = tempfile::tempdir().unwrap();
        let token = issue_local_runtime_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
        let cookie_token = legacy_session_cookie_token(dir.path(), &token).unwrap();
        assert_ne!(cookie_token, token);
        let v1_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&token)
            .unwrap();
        assert!(serde_json::from_slice::<HomeLaunchTokenEnvelope>(&v1_bytes).is_err());
        published_release_accepts_session_cookie(dir.path(), &cookie_token).unwrap();
        let from_body =
            require_carried_home_launch_token(dir.path(), &token, &[HOME_CAPSULE_ID]).unwrap();
        let from_cookie =
            require_carried_home_launch_token(dir.path(), &cookie_token, &[HOME_CAPSULE_ID])
                .unwrap();
        assert_eq!(from_body.context, from_cookie.context);

        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let name = home_session_cookie_name(&headers).unwrap();
        headers.insert(
            axum::http::header::COOKIE,
            format!("{name}={cookie_token}").parse().unwrap(),
        );
        require_home_token_context(dir.path(), &headers).unwrap();

        let legacy = sign_launch_token_for_test(
            dir.path(),
            decode_launch_token(&token),
            HOME_LAUNCH_TOKEN_DOMAIN,
        );
        assert_eq!(
            legacy_session_cookie_token(dir.path(), &legacy).unwrap(),
            legacy
        );
        published_release_accepts_session_cookie(dir.path(), &legacy).unwrap();
    }

    fn decode_launch_token(token: &str) -> HomeLaunchTokenEnvelope {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(token)
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let payload =
            serde_json::from_value(decode_home_launch_token_payload_for_test(token)).unwrap();
        HomeLaunchTokenEnvelope {
            payload,
            signature: value["signature"].as_str().unwrap_or_default().to_string(),
            signer_did: value["signer_did"].as_str().unwrap().to_string(),
        }
    }

    #[cfg(unix)]
    fn sign_launch_token_for_test(
        data_dir: &std::path::Path,
        mut envelope: HomeLaunchTokenEnvelope,
        domain: &str,
    ) -> String {
        let (signing_key, signer_did) = elastos_identity::load_or_create_did(data_dir).unwrap();
        let canonical =
            serde_json::to_string(&serde_json::to_value(&envelope.payload).unwrap()).unwrap();
        let (signature, _) =
            crate::crypto::domain_separated_sign(&signing_key, domain, canonical.as_bytes());
        envelope.signature = signature;
        envelope.signer_did = signer_did;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&envelope).unwrap())
    }

    #[cfg(unix)]
    fn sign_context_for_test(
        data_dir: &std::path::Path,
        launch_context: HomeLaunchContext,
        context: &HomeLaunchTokenContext,
    ) -> String {
        let token = issue_home_launch_token(data_dir, &launch_context.executable_actor).unwrap();
        let mut envelope = decode_launch_token(&token);
        envelope.payload.launch_context = launch_context;
        envelope.payload.principal_id = context.principal_id().to_string();
        envelope.payload.session_id = context.session_id.clone();
        envelope.payload.proof_binding_id = context.proof_binding_id.clone();
        envelope.payload.grant_id = context.grant_id.clone();
        sign_launch_token_for_test(data_dir, envelope, HOME_LAUNCH_TOKEN_DOMAIN)
    }

    #[cfg(unix)]
    pub(crate) fn sign_direct_launch_for_test(
        data_dir: &std::path::Path,
        app: &str,
        context: &HomeLaunchTokenContext,
    ) -> String {
        sign_context_for_test(data_dir, HomeLaunchContext::direct(app), context)
    }

    #[cfg(unix)]
    #[test]
    fn r8_bad_signature_refuses_device_witness_and_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(data_dir.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CAPSULE_ID, &context)
                .unwrap();
        let mut envelope = decode_launch_token(&token);
        envelope.signature = "00".to_string();
        let bad = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&envelope).unwrap());
        let (_, expected_did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let error = require_home_launch_token_value_from_expected_did(
            data_dir.path(),
            &bad,
            &[HOME_CAPSULE_ID],
            expected_did,
            data_dir.path(),
        )
        .expect_err("bad signature must yield no witness or resolved root")
        .to_string();
        assert!(error.contains("invalid home launch token:"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn r8_wrong_signer_refuses_device_witness_and_root() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let parent_context = local_home_launch_token_context(parent.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(parent.path(), HOME_CAPSULE_ID, &parent_context)
                .unwrap();
        let (_, child_did) = elastos_identity::load_or_create_did(child.path()).unwrap();
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&token)
            .unwrap();
        assert!(
            crate::auth::VerifiedLaunchTokenSigner::verify(
                &bytes,
                std::slice::from_ref(&child_did)
            )
            .is_err(),
            "wrong signer must yield no witness"
        );
        let error = require_home_launch_token_value_from_expected_did(
            child.path(),
            &token,
            &[HOME_CAPSULE_ID],
            child_did,
            child.path(),
        )
        .expect_err("wrong signer must yield no witness or resolved root")
        .to_string();
        assert!(error.contains("Signer DID mismatch"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn r8_local_launch_uses_this_runtime_device_root() {
        use sha2::Digest as _;
        let data_dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(data_dir.path()).unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal = format!("device:{did}");
        let expected_root = format!(
            "localhost://Users/{}",
            hex::encode(&sha2::Sha256::digest(principal.as_bytes())[..12])
        );
        assert_eq!(context.principal_id(), principal);
        assert_eq!(context.root().localhost_root(), expected_root);
        let token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CAPSULE_ID, &context)
                .unwrap();
        let checked = require_home_launch_token_value_from_expected_did(
            data_dir.path(),
            &token,
            &[HOME_CAPSULE_ID],
            did,
            data_dir.path(),
        )
        .unwrap();
        assert_eq!(checked.context.root().localhost_root(), expected_root);
    }

    #[cfg(unix)]
    #[test]
    fn proofless_parent_token_uses_stored_device_record_before_witness_root() {
        // A device id is not an agent id. Kind Agent on that record is
        // quarantined, so the proofless context refuses before the witness root.
        let parent = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(parent.path()).unwrap();
        let principal_id = format!("device:{did}");
        crate::auth::store_test_human_principal(parent.path(), &principal_id);
        crate::auth::tests::mint_agent_record(parent.path(), &principal_id, None);
        let error = local_home_launch_token_context(parent.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("quarantined agent record"),
            "a device id cannot carry an agent binding, so the witness root is not used: {error}"
        );

        // The stored-root half uses a valid agent. The token is issued and
        // checked through the same launch functions, and the root is the hand literal.
        let home = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let (_, signer) = elastos_identity::load_or_create_did(home.path()).unwrap();
        let agent = crate::auth::valid_agent::plant(home.path());
        let now = crate::auth::now_ts();
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:agent-root".into(),
            session_id: "session:agent-root".into(),
            principal_did: None,
            principal_id: agent.principal_id.clone(),
            proof_binding_id: agent.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 600,
            apps: vec!["marketplace".into()],
        };
        crate::auth::plant_session_grant(home.path(), grant.clone());
        let token =
            issue_home_launch_token_for_auth_grant(home.path(), "marketplace", &grant).unwrap();
        let verified = require_home_launch_token_value_from_expected_did(
            child.path(),
            &token,
            &["marketplace"],
            signer,
            home.path(),
        )
        .unwrap();
        assert_eq!(
            verified.context.root().localhost_root(),
            crate::auth::valid_agent::ROOT,
            "stored agent record must win before a witness root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn proofless_parent_token_without_record_uses_witness_device_root() {
        use sha2::Digest as _;
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(parent.path()).unwrap();
        let (_, did) = elastos_identity::load_or_create_did(parent.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(parent.path(), HOME_CAPSULE_ID, &context).unwrap();
        let verified = require_home_launch_token_value_from_expected_did(
            child.path(),
            &token,
            &[HOME_CAPSULE_ID],
            did.clone(),
            parent.path(),
        )
        .unwrap();
        let principal_id = format!("device:{did}");
        let expected_root = format!(
            "localhost://Users/{}",
            hex::encode(&sha2::Sha256::digest(principal_id.as_bytes())[..12])
        );
        assert_eq!(verified.context.root().localhost_root(), expected_root);
    }

    #[cfg(unix)]
    #[test]
    fn browser_renewal_preserves_identity_and_validates_stored_authority() {
        let dir = tempfile::tempdir().unwrap();
        // A device context's stored grant names Home and the Home CLI only,
        // and a proofless token is limited to them, so it cannot open Browser
        // (`device_context_refuses_an_app_outside_the_grant`). A stored person
        // with a session grant for Home stands in (S12): the Browser
        // projection is bound to that grant's `home` authority.
        let record =
            crate::auth::store_test_human_principal(dir.path(), "person:local:browser-renewal");
        let now = now_ts();
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:browser-renewal".to_string(),
            session_id: "session:browser-renewal".to_string(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::plant_session_grant(dir.path(), grant.clone());
        let root = crate::auth::ResolvedPrincipalRoot::resolve(
            dir.path(),
            dir.path(),
            &record.principal_id,
        )
        .unwrap();
        let context = HomeLaunchTokenContext::resolved(
            root,
            grant.session_id.clone(),
            Some(grant.proof_binding_id.clone()),
            grant.grant_id.clone(),
        );
        let old = issue_home_projection_launch_token_with_context(
            dir.path(),
            BROWSER_CAPSULE_ID,
            BROWSER_CAPSULE_ID,
            &context,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-browser-renew-token", old.parse().unwrap());
        let fresh =
            renew_browser_launch_for_home(dir.path(), &headers, BROWSER_CAPSULE_ID, &context)
                .unwrap()
                .unwrap();
        assert_ne!(old, fresh);
        assert_eq!(
            decode_launch_token(&old).payload.launch_id,
            decode_launch_token(&fresh).payload.launch_id
        );
        require_carried_home_launch_token(dir.path(), &fresh, &[BROWSER_CAPSULE_ID]).unwrap();
        assert!(
            renew_browser_launch_for_home(dir.path(), &headers, INBOX_CAPSULE_ID, &context)
                .is_err()
        );
        let other = HomeLaunchTokenContext {
            root: crate::auth::ResolvedPrincipalRoot::for_test_principal(
                "person:other",
                crate::auth::PrincipalKind::Human,
            ),
            ..context.clone()
        };
        assert!(
            renew_browser_launch_for_home(dir.path(), &headers, BROWSER_CAPSULE_ID, &other)
                .is_err()
        );
        let mut expired = decode_launch_token(&old);
        expired.payload.iat = now_ts() - HOME_LAUNCH_TOKEN_TTL_SECS - 1;
        expired.payload.exp = now_ts() - 1;
        let (key, _) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let expired_v1 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            crate::signature_envelope::sign_envelope(
                &key,
                &serde_json::to_vec(&expired.payload).unwrap(),
                HOME_LAUNCH_TOKEN_DOMAIN,
            )
            .unwrap(),
        );
        let expired_legacy =
            sign_launch_token_for_test(dir.path(), expired, HOME_LAUNCH_TOKEN_DOMAIN);
        for expired in [expired_v1, expired_legacy] {
            assert!(
                require_carried_home_launch_token(dir.path(), &expired, &[BROWSER_CAPSULE_ID])
                    .is_err()
            );
            headers.insert("x-elastos-browser-renew-token", expired.parse().unwrap());
            let fresh =
                renew_browser_launch_for_home(dir.path(), &headers, BROWSER_CAPSULE_ID, &context)
                    .unwrap()
                    .unwrap();
            assert_ne!(expired, fresh);
            assert_eq!(
                decode_launch_token(&old).payload.launch_id,
                decode_launch_token(&fresh).payload.launch_id
            );
            require_carried_home_launch_token(dir.path(), &fresh, &[BROWSER_CAPSULE_ID]).unwrap();
        }
        let mut tampered = decode_launch_token(&old);
        tampered.payload.launch_id = format!("launch:{}", "f".repeat(32));
        let tampered = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&tampered).unwrap());
        headers.insert("x-elastos-browser-renew-token", tampered.parse().unwrap());
        assert!(
            renew_browser_launch_for_home(dir.path(), &headers, BROWSER_CAPSULE_ID, &context)
                .is_err()
        );
    }

    #[test]
    fn home_sessions_are_isolated_between_localhost_ports() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_context = local_home_launch_token_context(first.path()).unwrap();
        let second_context = local_home_launch_token_context(second.path()).unwrap();
        let first_token =
            issue_home_launch_token_with_context(first.path(), HOME_CAPSULE_ID, &first_context)
                .unwrap();
        let second_token =
            issue_home_launch_token_with_context(second.path(), HOME_CAPSULE_ID, &second_context)
                .unwrap();
        let headers_for = |port| {
            let mut headers = HeaderMap::new();
            headers.insert("host", format!("localhost:{port}").parse().unwrap());
            headers.insert(
                "origin",
                format!("http://localhost:{port}").parse().unwrap(),
            );
            headers
        };
        let mut first_headers = headers_for(61561);
        let mut second_headers = headers_for(61562);
        let first_name = home_session_cookie_name(&first_headers).unwrap();
        let second_name = home_session_cookie_name(&second_headers).unwrap();
        assert_ne!(first_name, second_name);
        let jar = format!(
            "{first_name}={first_token}; {second_name}={second_token}; home-session=legacy"
        );
        first_headers.insert("cookie", jar.parse().unwrap());
        second_headers.insert("cookie", jar.parse().unwrap());
        assert_eq!(
            require_home_token_context(first.path(), &first_headers).unwrap(),
            first_context
        );
        assert_eq!(
            require_home_token_context(second.path(), &second_headers).unwrap(),
            second_context
        );
        // An open tab can keep its header while the other Home signs in.
        first_headers.insert("x-elastos-home-token", first_token.parse().unwrap());
        require_home_token_context(first.path(), &first_headers).unwrap();
        let set =
            home_session_cookie_header_for_token(&first_headers, &first_token, false).unwrap();
        assert!(set.to_str().unwrap().starts_with(&format!("{first_name}=")));
        let clear = home_session_clear_cookie_header(&first_headers, false).unwrap();
        assert!(clear
            .to_str()
            .unwrap()
            .starts_with(&format!("{first_name}=;")));
        assert!(!clear.to_str().unwrap().contains(&second_name));
        // Removing the first Home's cookie leaves the second Home signed in.
        second_headers.insert(
            "cookie",
            format!("{second_name}={second_token}").parse().unwrap(),
        );
        require_home_token_context(second.path(), &second_headers).unwrap();
        // System's opaque origin uses the same cookie namespace as Home.
        first_headers.insert("origin", "null".parse().unwrap());
        assert_eq!(
            home_session_cookie_name(&first_headers).unwrap(),
            first_name
        );
        first_headers.insert("host", "LOCALHOST:61561".parse().unwrap());
        assert_eq!(
            home_session_cookie_name(&first_headers).unwrap(),
            first_name
        );
        first_headers.insert("host", "example.test".parse().unwrap());
        let default_name = home_session_cookie_name(&first_headers).unwrap();
        first_headers.insert("host", "example.test:80".parse().unwrap());
        assert_ne!(
            home_session_cookie_name(&first_headers).unwrap(),
            default_name
        );
        first_headers.append("host", "localhost:61562".parse().unwrap());
        assert!(home_session_cookie_name(&first_headers).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn browser_launch_token_requires_an_opaque_capsule_origin() {
        let data_dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let token = issue_home_launch_token(data_dir.path(), "browser").unwrap();

        let mut valid = HeaderMap::new();
        valid.insert("x-elastos-home-token", token.parse().unwrap());
        valid.insert("host", "localhost:61180".parse().unwrap());
        valid.insert("origin", "null".parse().unwrap());
        require_home_launch_token(data_dir.path(), &valid, "browser").unwrap();

        let mut stolen = valid.clone();
        stolen.insert("origin", "https://evil.example".parse().unwrap());
        let error = require_home_launch_token(data_dir.path(), &stolen, "browser").unwrap_err();
        assert!(error
            .to_string()
            .contains("requires an opaque capsule origin"));

        let mut missing_origin = valid;
        missing_origin.remove("origin");
        missing_origin.insert("sec-fetch-site", "cross-site".parse().unwrap());
        let error =
            require_home_launch_token(data_dir.path(), &missing_origin, "browser").unwrap_err();
        assert!(error.to_string().contains("missing its opaque origin"));

        let mut missing_host = capsule_headers(&token);
        missing_host.remove("host");
        assert!(
            require_home_launch_token(data_dir.path(), &missing_host, "browser")
                .unwrap_err()
                .to_string()
                .contains("missing its host")
        );

        let mut duplicate_origin = capsule_headers(&token);
        duplicate_origin.append("origin", "null".parse().unwrap());
        assert!(
            require_home_launch_token(data_dir.path(), &duplicate_origin, "browser")
                .unwrap_err()
                .to_string()
                .contains("duplicate origin")
        );
    }

    #[cfg(unix)]
    #[test]
    fn projection_token_binds_resource_actor_and_unique_launch() {
        let data_dir = tempfile::tempdir().unwrap();
        let context = bind_device_session_grant(data_dir.path(), &[HOME_CAPSULE_ID]).unwrap();
        // One clock reading for both issues: two wall-clock reads can straddle
        // a second boundary and give the tokens different `iat` values.
        let issued_at = now_ts();
        let first = issue_home_projection_launch_token_with_context_at(
            data_dir.path(),
            "gba-ucity",
            "gba-emulator",
            &context,
            issued_at,
        )
        .unwrap();
        let second = issue_home_projection_launch_token_with_context_at(
            data_dir.path(),
            "gba-ucity",
            "gba-emulator",
            &context,
            issued_at,
        )
        .unwrap();
        let first_envelope = decode_launch_token(&first);
        let second_envelope = decode_launch_token(&second);
        for envelope in [&first_envelope, &second_envelope] {
            assert_eq!(
                envelope.payload.launch_context.authority_actor,
                HOME_CAPSULE_ID
            );
            assert_eq!(
                envelope.payload.launch_context.executable_actor,
                "gba-emulator"
            );
        }
        assert_eq!(first_envelope.payload.iat, second_envelope.payload.iat);
        assert_ne!(
            first_envelope.payload.launch_id,
            second_envelope.payload.launch_id
        );

        let headers = capsule_headers(&first);
        require_home_projection_launch_token_context(
            data_dir.path(),
            &headers,
            "gba-ucity",
            "gba-emulator",
        )
        .unwrap();
        assert!(require_home_projection_launch_token_context(
            data_dir.path(),
            &headers,
            "gba-attacker",
            "gba-emulator",
        )
        .unwrap_err()
        .to_string()
        .contains("projection authority mismatch"));
        assert!(require_home_projection_launch_token_context(
            data_dir.path(),
            &headers,
            "gba-ucity",
            "archive-manager",
        )
        .unwrap_err()
        .to_string()
        .contains("not authorized"));
    }
    #[cfg(unix)]
    #[test]
    fn frame_renewal_is_bounded_by_launch_ttl_and_current_parent_grant() {
        let dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let context = HomeLaunchTokenContext::for_test(
            "person:local:alice",
            "auth:alice",
            Some("proof:alice".into()),
            "grant:alice",
            crate::auth::PrincipalKind::Human,
        );
        let mut grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            session_id: context.session_id.clone(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            grant_id: context.grant_id.clone(),
            issued_at: now,
            expires_at: now + 60,
            apps: vec![HOME_CAPSULE_ID.into()],
        };
        let renew = || {
            issue_home_projection_launch_token_with_context(
                dir.path(),
                "chat-room",
                "chat-room",
                &context,
            )
        };
        for lifetime in [60, HOME_LAUNCH_TOKEN_TTL_SECS * 2] {
            grant.expires_at = now + lifetime;
            crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
            let token = renew().unwrap();
            let payload = decode_launch_token(&token).payload;
            assert_eq!(
                payload.exp,
                grant
                    .expires_at
                    .min(payload.iat + HOME_LAUNCH_TOKEN_TTL_SECS)
            );
            // An app launch cannot act as Home to obtain a replacement.
            assert!(require_home_launch_token_context(
                dir.path(),
                &capsule_headers(&token),
                HOME_CAPSULE_ID,
            )
            .is_err());
        }
        grant.expires_at = now;
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        assert!(renew().is_err(), "expired parent");
        grant.expires_at = now + 60;
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        crate::auth::revoke_session_grant(dir.path(), &grant.session_id, now).unwrap();
        assert!(renew().is_err(), "revoked parent");
        grant.principal_id = "person:local:bob".into();
        crate::auth::store_session_grant(dir.path(), grant).unwrap();
        assert!(renew().is_err(), "another principal's parent");
    }

    #[cfg(unix)]
    #[test]
    fn proof_bound_home_projection_uses_home_as_its_non_transitive_authority() {
        let data_dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let now = now_ts();
        let context = HomeLaunchTokenContext::for_test(
            "person:local:alice",
            "auth:alice",
            Some("proof:passkey:alice".to_string()),
            "grant:alice",
            crate::auth::PrincipalKind::Human,
        );
        crate::auth::store_test_human_principal(data_dir.path(), context.principal_id());
        crate::auth::store_session_grant(
            data_dir.path(),
            elastos_runtime::auth::AuthSessionGrantV1 {
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: context.grant_id.clone(),
                session_id: context.session_id.clone(),
                principal_did: None,
                principal_id: context.principal_id().to_string(),
                proof_binding_id: context.proof_binding_id.clone().unwrap(),
                issued_at: now,
                expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
                apps: vec![HOME_CAPSULE_ID.to_string()],
            },
        )
        .unwrap();

        let token = issue_home_projection_launch_token_with_context(
            data_dir.path(),
            "chat-room",
            "chat-room",
            &context,
        )
        .unwrap();
        let envelope = decode_launch_token(&token);
        assert_eq!(
            envelope.payload.launch_context.authority_actor,
            HOME_CAPSULE_ID
        );
        assert_eq!(
            envelope.payload.launch_context.executable_actor,
            "chat-room"
        );
        require_home_projection_launch_token_context(
            data_dir.path(),
            &capsule_headers(&token),
            "chat-room",
            "chat-room",
        )
        .unwrap();
        assert!(require_home_launch_token_context(
            data_dir.path(),
            &capsule_headers(&token),
            HOME_CAPSULE_ID,
        )
        .unwrap_err()
        .to_string()
        .contains("not authorized"));

        let system_context = HomeLaunchTokenContext::for_test(
            context.principal_id().to_string(),
            "auth:system",
            Some("proof:passkey:system".to_string()),
            "grant:system",
            crate::auth::PrincipalKind::Human,
        );
        crate::auth::store_session_grant(
            data_dir.path(),
            elastos_runtime::auth::AuthSessionGrantV1 {
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: system_context.grant_id.clone(),
                session_id: system_context.session_id.clone(),
                principal_did: None,
                principal_id: system_context.principal_id().to_string(),
                proof_binding_id: system_context.proof_binding_id.clone().unwrap(),
                issued_at: now,
                expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
                apps: vec![SYSTEM_CAPSULE_ID.to_string()],
            },
        )
        .unwrap();
        let refused_projection = issue_home_projection_launch_token_with_context(
            data_dir.path(),
            "chat-room",
            "chat-room",
            &system_context,
        )
        .unwrap_err();
        assert!(
            refused_projection
                .to_string()
                .contains("not authorized for app"),
            "{refused_projection}"
        );
        let unauthorized = sign_context_for_test(
            data_dir.path(),
            HomeLaunchContext::projection("chat-room", "chat-room"),
            &system_context,
        );
        assert!(require_home_projection_launch_token_context(
            data_dir.path(),
            &capsule_headers(&unauthorized),
            "chat-room",
            "chat-room",
        )
        .unwrap_err()
        .to_string()
        .contains("authority context mismatch"));
    }

    #[cfg(unix)]
    #[test]
    fn proof_bound_tokens_end_with_the_grant() {
        let data = tempfile::tempdir().unwrap();
        let now = now_ts();
        // The grant issuer resolves the principal's stored root and binding;
        // give the fixture both from one stored record.
        let record = crate::auth::store_test_human_principal(data.path(), "person:local:expiry");
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:expiry".into(),
            session_id: "auth:expiry".into(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 300,
            apps: vec![HOME_CAPSULE_ID.into()],
        };
        let context = HomeLaunchTokenContext::for_test(
            grant.principal_id.clone(),
            grant.session_id.clone(),
            Some(grant.proof_binding_id.clone()),
            grant.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        let direct =
            issue_home_launch_token_for_auth_grant(data.path(), HOME_CAPSULE_ID, &grant).unwrap();
        crate::auth::store_session_grant(data.path(), grant.clone()).unwrap();
        let projection = issue_home_projection_launch_token_with_context(
            data.path(),
            "chat-room",
            "chat-room",
            &context,
        )
        .unwrap();
        for token in [direct, projection] {
            assert_eq!(decode_launch_token(&token).payload.exp, grant.expires_at);
        }
    }

    #[cfg(unix)]
    #[test]
    fn launch_token_rejects_expiry_stale_schema_and_mixed_shape() {
        let data_dir = tempfile::tempdir().unwrap();
        let context = bind_device_session_grant(data_dir.path(), &["browser"]).unwrap();
        let expired =
            issue_expired_home_launch_token_with_context(data_dir.path(), "browser", &context)
                .unwrap();
        assert!(
            require_home_launch_token(data_dir.path(), &capsule_headers(&expired), "browser")
                .unwrap_err()
                .to_string()
                .contains("expired")
        );

        let valid =
            issue_home_launch_token_with_context(data_dir.path(), "browser", &context).unwrap();
        let raw = serde_json::to_vec(&decode_launch_token(&valid)).unwrap();
        let sign_value = |mut value: serde_json::Value| {
            let (key, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
            let payload = serde_json::to_vec(&value["payload"]).unwrap();
            let (sig, _) =
                crate::crypto::domain_separated_sign(&key, HOME_LAUNCH_TOKEN_DOMAIN, &payload);
            value["signature"] = serde_json::json!(sig);
            value["signer_did"] = serde_json::json!(did);
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&value).unwrap())
        };
        for stale_schema in [
            "elastos.home.launch-token/v2",
            "elastos.home.launch-token/v3",
        ] {
            let mut stale: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            stale["payload"]["schema"] = serde_json::json!(stale_schema);
            let stale = sign_value(stale);
            assert!(require_home_launch_token(
                data_dir.path(),
                &capsule_headers(&stale),
                "browser"
            )
            .unwrap_err()
            .to_string()
            .contains("unsupported home launch token schema"));
        }

        let valid_envelope = decode_launch_token(&valid);
        for stale_domain in ["elastos.home.launch.v1", "elastos.home.launch.v3"] {
            let stale =
                sign_launch_token_for_test(data_dir.path(), valid_envelope.clone(), stale_domain);
            assert!(require_home_launch_token(
                data_dir.path(),
                &capsule_headers(&stale),
                "browser"
            )
            .unwrap_err()
            .to_string()
            .contains("invalid home launch token"));
        }

        let mut mixed: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        mixed["payload"]["app"] = serde_json::json!("browser");
        let mixed = sign_value(mixed);
        assert!(
            require_home_launch_token(data_dir.path(), &capsule_headers(&mixed), "browser")
                .unwrap_err()
                .to_string()
                .contains("invalid home launch token payload")
        );

        let mut missing_authority: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        missing_authority["payload"]["launch_context"]
            .as_object_mut()
            .unwrap()
            .remove("authority_actor");
        let missing_authority = sign_value(missing_authority);
        assert!(require_home_launch_token(
            data_dir.path(),
            &capsule_headers(&missing_authority),
            "browser"
        )
        .unwrap_err()
        .to_string()
        .contains("invalid home launch token payload"));

        let mut future = valid_envelope.clone();
        // Signing and verification can cross a second under suite load.
        // Keep this fixture well beyond the 60-second clock allowance.
        future.payload.iat = now_ts().saturating_add(3600);
        future.payload.exp = future
            .payload
            .iat
            .saturating_add(HOME_LAUNCH_TOKEN_TTL_SECS);
        let future = sign_launch_token_for_test(data_dir.path(), future, HOME_LAUNCH_TOKEN_DOMAIN);
        assert!(
            require_home_launch_token(data_dir.path(), &capsule_headers(&future), "browser")
                .unwrap_err()
                .to_string()
                .contains("lifetime is invalid")
        );

        let mut overlong = valid_envelope.clone();
        overlong.payload.exp = overlong
            .payload
            .iat
            .saturating_add(HOME_LAUNCH_TOKEN_TTL_SECS + 1);
        let overlong =
            sign_launch_token_for_test(data_dir.path(), overlong, HOME_LAUNCH_TOKEN_DOMAIN);
        assert!(
            require_home_launch_token(data_dir.path(), &capsule_headers(&overlong), "browser")
                .unwrap_err()
                .to_string()
                .contains("lifetime is invalid")
        );

        let mut delegatable = valid_envelope;
        delegatable.payload.non_delegatable = false;
        let delegatable =
            sign_launch_token_for_test(data_dir.path(), delegatable, HOME_LAUNCH_TOKEN_DOMAIN);
        assert!(require_home_launch_token(
            data_dir.path(),
            &capsule_headers(&delegatable),
            "browser"
        )
        .unwrap_err()
        .to_string()
        .contains("must be non-delegatable"));
    }

    #[cfg(unix)]
    #[test]
    fn launch_token_requires_exact_session_authority_and_origin() {
        let data_dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let now = now_ts();
        let stored = HomeLaunchTokenContext::for_test(
            "person:local:alice",
            "auth:alice",
            Some("proof:passkey:alice".to_string()),
            "grant:alice",
            crate::auth::PrincipalKind::Human,
        );
        crate::auth::store_test_human_principal(data_dir.path(), stored.principal_id());
        crate::auth::store_session_grant(
            data_dir.path(),
            elastos_runtime::auth::AuthSessionGrantV1 {
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: stored.grant_id.clone(),
                session_id: stored.session_id.clone(),
                principal_did: None,
                principal_id: stored.principal_id().to_string(),
                proof_binding_id: stored.proof_binding_id.clone().unwrap(),
                issued_at: now,
                expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
                apps: vec![SYSTEM_CAPSULE_ID.to_string()],
            },
        )
        .unwrap();
        let substituted = HomeLaunchTokenContext::for_test(
            "person:local:bob",
            stored.session_id().to_string(),
            stored.proof_binding_id().map(ToString::to_string),
            stored.grant_id().to_string(),
            crate::auth::PrincipalKind::Human,
        );
        assert!(issue_home_launch_token_with_context(
            data_dir.path(),
            SYSTEM_CAPSULE_ID,
            &substituted
        )
        .is_err());
        let token = sign_context_for_test(
            data_dir.path(),
            HomeLaunchContext::direct(SYSTEM_CAPSULE_ID),
            &substituted,
        );
        assert!(require_home_launch_token_context(
            data_dir.path(),
            &capsule_headers(&token),
            SYSTEM_CAPSULE_ID,
        )
        .unwrap_err()
        .to_string()
        .contains("authority context mismatch"));

        for substituted in [
            HomeLaunchTokenContext::for_test(
                stored.principal_id().to_string(),
                "auth:other",
                stored.proof_binding_id().map(ToString::to_string),
                stored.grant_id().to_string(),
                crate::auth::PrincipalKind::Human,
            ),
            HomeLaunchTokenContext::for_test(
                stored.principal_id().to_string(),
                stored.session_id().to_string(),
                Some("proof:passkey:other".to_string()),
                stored.grant_id().to_string(),
                crate::auth::PrincipalKind::Human,
            ),
            HomeLaunchTokenContext::for_test(
                stored.principal_id().to_string(),
                stored.session_id().to_string(),
                stored.proof_binding_id().map(ToString::to_string),
                "grant:other",
                crate::auth::PrincipalKind::Human,
            ),
        ] {
            assert!(issue_home_launch_token_with_context(
                data_dir.path(),
                SYSTEM_CAPSULE_ID,
                &substituted
            )
            .is_err());
            let token = sign_context_for_test(
                data_dir.path(),
                HomeLaunchContext::direct(SYSTEM_CAPSULE_ID),
                &substituted,
            );
            let error = require_home_launch_token_context(
                data_dir.path(),
                &capsule_headers(&token),
                SYSTEM_CAPSULE_ID,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("authority context mismatch") || error.contains("not active"));
        }

        let refused_inbox =
            issue_home_launch_token_with_context(data_dir.path(), INBOX_CAPSULE_ID, &stored)
                .unwrap_err();
        assert!(
            refused_inbox.to_string().contains("not authorized for app"),
            "{refused_inbox}"
        );
        let wrong_actor = sign_context_for_test(
            data_dir.path(),
            HomeLaunchContext::direct(INBOX_CAPSULE_ID),
            &stored,
        );
        assert!(require_home_launch_token_context(
            data_dir.path(),
            &capsule_headers(&wrong_actor),
            INBOX_CAPSULE_ID,
        )
        .unwrap_err()
        .to_string()
        .contains("authority context mismatch"));

        let proofless = HomeLaunchTokenContext::for_test(
            stored.principal_id().to_string(),
            stored.session_id().to_string(),
            None,
            stored.grant_id().to_string(),
            crate::auth::PrincipalKind::Human,
        );
        assert!(issue_home_launch_token_with_context(
            data_dir.path(),
            SYSTEM_CAPSULE_ID,
            &proofless
        )
        .is_err());
        let token = sign_context_for_test(
            data_dir.path(),
            HomeLaunchContext::direct(SYSTEM_CAPSULE_ID),
            &proofless,
        );
        assert!(require_home_launch_token_context(
            data_dir.path(),
            &capsule_headers(&token),
            SYSTEM_CAPSULE_ID,
        )
        .unwrap_err()
        .to_string()
        .contains("proofless home launch token"));

        let home_context = local_home_launch_token_context(data_dir.path()).unwrap();
        let home_token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CAPSULE_ID, &home_context)
                .unwrap();
        let mut home = HeaderMap::new();
        home.insert("x-elastos-home-token", home_token.parse().unwrap());
        home.insert("host", "localhost:45542".parse().unwrap());
        home.insert("origin", "http://localhost:45542".parse().unwrap());
        home.insert("sec-fetch-site", "same-origin".parse().unwrap());
        require_home_token_context(data_dir.path(), &home).unwrap();

        let mut same_cookie = home.clone();
        same_cookie.insert(
            axum::http::header::COOKIE,
            format!("{}={home_token}", home_session_cookie_name(&home).unwrap())
                .parse()
                .unwrap(),
        );
        require_home_token_context(data_dir.path(), &same_cookie).unwrap();

        let now = now_ts();
        let other = HomeLaunchTokenContext::for_test(
            "person:local:other-home",
            "auth:other-home",
            Some("proof:passkey:other-home".to_string()),
            "grant:other-home",
            crate::auth::PrincipalKind::Human,
        );
        crate::auth::store_test_human_principal(data_dir.path(), other.principal_id());
        crate::auth::store_session_grant(
            data_dir.path(),
            elastos_runtime::auth::AuthSessionGrantV1 {
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: other.grant_id.clone(),
                session_id: other.session_id.clone(),
                principal_did: None,
                principal_id: other.principal_id().to_string(),
                proof_binding_id: other.proof_binding_id.clone().unwrap(),
                issued_at: now,
                expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
                apps: vec![HOME_CAPSULE_ID.to_string()],
            },
        )
        .unwrap();
        let other_home_token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CAPSULE_ID, &other).unwrap();
        let mut conflicting_cookie = home.clone();
        conflicting_cookie.insert(
            axum::http::header::COOKIE,
            format!(
                "{}={other_home_token}",
                home_session_cookie_name(&home).unwrap()
            )
            .parse()
            .unwrap(),
        );
        assert!(
            require_home_token_context(data_dir.path(), &conflicting_cookie)
                .unwrap_err()
                .to_string()
                .contains("conflicting Home launch-token authorities")
        );

        let rotated_token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CAPSULE_ID, &home_context)
                .unwrap();
        assert_ne!(rotated_token, home_token);
        let mut rotated_cookie = home.clone();
        rotated_cookie.insert(
            axum::http::header::COOKIE,
            format!(
                "{}={rotated_token}",
                home_session_cookie_name(&home).unwrap()
            )
            .parse()
            .unwrap(),
        );
        require_home_token_context(data_dir.path(), &rotated_cookie)
            .expect("a rotated same-session cookie beside a stale header must stay signed");

        let mut sibling = home.clone();
        sibling.insert("origin", "http://localhost:45543".parse().unwrap());
        assert!(require_home_token_context(data_dir.path(), &sibling)
            .unwrap_err()
            .to_string()
            .contains("exact destination origin"));
        let mut fetch_metadata = home.clone();
        fetch_metadata.remove("origin");
        require_home_token_context(data_dir.path(), &fetch_metadata).unwrap();

        let mut referer = home.clone();
        referer.remove("origin");
        referer.remove("sec-fetch-site");
        referer.insert(
            axum::http::header::REFERER,
            "http://localhost:45542/apps/home/".parse().unwrap(),
        );
        require_home_token_context(data_dir.path(), &referer).unwrap();

        let mut sibling_referer = referer;
        sibling_referer.insert(
            axum::http::header::REFERER,
            "http://localhost:45543/apps/home/".parse().unwrap(),
        );
        assert!(
            require_home_token_context(data_dir.path(), &sibling_referer)
                .unwrap_err()
                .to_string()
                .contains("exact destination origin")
        );

        let mut missing = home;
        missing.remove("origin");
        missing.remove("sec-fetch-site");
        assert!(require_home_token_context(data_dir.path(), &missing)
            .unwrap_err()
            .to_string()
            .contains("missing same-origin provenance"));
    }

    #[cfg(unix)]
    #[test]
    fn launch_grant_accepts_explicit_parent_gateway_signer() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let (_parent_key, parent_did) =
            elastos_identity::load_or_create_did(parent.path()).unwrap();
        let (_child_key, child_did) = elastos_identity::load_or_create_did(child.path()).unwrap();
        assert_ne!(parent_did, child_did);

        let context = local_home_launch_token_context(parent.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(parent.path(), HOME_CAPSULE_ID, &context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());

        let child_result = require_home_launch_token_for_any_from_expected_did(
            child.path(),
            &headers,
            &[HOME_CAPSULE_ID],
            None,
            child_did,
            child.path(),
            HomeLaunchOriginPolicy::InternalShell,
        );
        match child_result {
            Ok(_) => panic!("child runtime DID should not verify parent gateway grant"),
            Err(err) => assert!(err.to_string().contains("Signer DID mismatch")),
        }

        let child_store = require_home_launch_token_for_any_from_expected_did(
            child.path(),
            &headers,
            &[HOME_CAPSULE_ID],
            None,
            parent_did.clone(),
            child.path(),
            HomeLaunchOriginPolicy::InternalShell,
        );
        match child_store {
            Ok(_) => panic!("child auth store does not hold the parent device grant"),
            Err(err) => assert!(
                err.to_string().contains("not active"),
                "parent device grant must be looked up: {err}"
            ),
        }

        let parent_result = require_home_launch_token_for_any_from_expected_did(
            child.path(),
            &headers,
            &[HOME_CAPSULE_ID],
            None,
            parent_did.clone(),
            parent.path(),
            HomeLaunchOriginPolicy::InternalShell,
        )
        .unwrap();
        assert_eq!(parent_result.context.principal_id(), context.principal_id());

        let mut browser_headers = headers;
        browser_headers.insert(axum::http::header::ORIGIN, "null".parse().unwrap());
        assert!(require_home_launch_token_for_any_from_expected_did(
            child.path(),
            &browser_headers,
            &[HOME_CAPSULE_ID],
            None,
            parent_did,
            parent.path(),
            HomeLaunchOriginPolicy::InternalShell,
        )
        .unwrap_err()
        .to_string()
        .contains("must not carry browser provenance"));
    }

    #[cfg(unix)]
    #[test]
    fn launch_grant_checks_parent_auth_sessions_for_child_runtime() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let (_parent_key, parent_did) =
            elastos_identity::load_or_create_did(parent.path()).unwrap();
        let (_child_key, child_did) = elastos_identity::load_or_create_did(child.path()).unwrap();
        assert_ne!(parent_did, child_did);

        let now = now_ts();
        let context = HomeLaunchTokenContext::for_test(
            "person:local:alice",
            "auth:alice",
            Some("proof:passkey:alice".to_string()),
            "grant:alice",
            crate::auth::PrincipalKind::Human,
        );
        crate::auth::store_test_human_principal(parent.path(), context.principal_id());
        crate::auth::store_session_grant(
            parent.path(),
            elastos_runtime::auth::AuthSessionGrantV1 {
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: context.grant_id.clone(),
                session_id: context.session_id.clone(),
                principal_did: None,
                principal_id: context.principal_id().to_string(),
                proof_binding_id: context.proof_binding_id.clone().unwrap(),
                issued_at: now,
                expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
                apps: vec!["home".to_string(), "marketplace".to_string()],
            },
        )
        .unwrap();

        let token =
            issue_home_launch_token_with_context(parent.path(), "marketplace", &context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());

        let child_result = require_home_launch_token_for_any_from_expected_did(
            child.path(),
            &headers,
            &["marketplace"],
            None,
            parent_did.clone(),
            child.path(),
            HomeLaunchOriginPolicy::InternalShell,
        );
        match child_result {
            Ok(_) => panic!("child runtime must not use its own auth state for parent grants"),
            Err(err) => assert!(err
                .to_string()
                .contains("home launch token auth session is not active")),
        }

        let parent_auth_result = require_home_launch_token_for_any_from_expected_did(
            child.path(),
            &headers,
            &["marketplace"],
            None,
            parent_did,
            parent.path(),
            HomeLaunchOriginPolicy::InternalShell,
        )
        .unwrap();
        assert_eq!(parent_auth_result.context.session_id, "auth:alice");
    }

    #[cfg(unix)]
    #[test]
    fn internal_shell_runtime_wallet_authority_accepts_only_home_cli_without_browser_provenance() {
        let data_dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(data_dir.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CLI_SHELL_ID, &context)
                .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());

        let authority = require_internal_shell_runtime_wallet_authority(
            data_dir.path(),
            &headers,
            &[HOME_CLI_SHELL_ID],
        )
        .unwrap();
        assert_eq!(
            authority.home_launch_context().principal_id(),
            context.principal_id()
        );
        assert_eq!(authority.home_launch_context().root(), context.root());

        headers.insert(axum::http::header::ORIGIN, "null".parse().unwrap());
        assert!(require_internal_shell_runtime_wallet_authority(
            data_dir.path(),
            &headers,
            &[HOME_CLI_SHELL_ID],
        )
        .unwrap_err()
        .to_string()
        .contains("must not carry browser provenance"));

        let refused_regular =
            issue_home_launch_token_with_context(data_dir.path(), "regular-app", &context)
                .unwrap_err();
        assert!(
            refused_regular
                .to_string()
                .contains("not authorized for app"),
            "{refused_regular}"
        );
        let regular_token = sign_context_for_test(
            data_dir.path(),
            HomeLaunchContext::direct("regular-app"),
            &context,
        );
        let mut regular_headers = HeaderMap::new();
        regular_headers.insert("x-elastos-home-token", regular_token.parse().unwrap());
        assert!(require_internal_shell_runtime_wallet_authority(
            data_dir.path(),
            &regular_headers,
            &[HOME_CLI_SHELL_ID],
        )
        .is_err());
    }
    #[cfg(unix)]
    #[test]
    fn p2a_ii_0b_wallet_authority_for_principal_without_stored_record_fails_to_build() {
        use elastos_runtime::auth::{AuthSessionGrantV1, ProofBinding};

        let dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let build = |principal_id: String,
                     proof_binding_id: String|
         -> anyhow::Result<RuntimeWalletAuthority> {
            let grant = AuthSessionGrantV1 {
                schema: AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: format!("grant:{}", uuid_like_token()),
                session_id: format!("auth:{}", uuid_like_token()),
                principal_did: None,
                principal_id,
                proof_binding_id,
                issued_at: now,
                expires_at: now + 600,
                apps: vec!["wallet".to_string()],
            };
            crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
            let token = issue_home_launch_token_for_auth_grant(dir.path(), "wallet", &grant)?;
            require_runtime_wallet_authority(dir.path(), &capsule_headers(&token), &["wallet"])
        };

        let err = build(
            "person:local:no-stored-record".to_string(),
            "proof:p2a-ii-0b".to_string(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("principal root unresolved"));
        // Control: the production upsert stores that principal; the flow then builds.
        let stored = crate::auth::upsert_principal_for_binding(
            dir.path(),
            ProofBinding::evm_account(20, "0x4444444444444444444444444444444444444444", now),
            now,
        )
        .unwrap();
        let control = build(stored.principal_id.clone(), stored.proof_binding_id.clone()).unwrap();
        let launched = control.home_launch_context();
        assert_eq!(launched.principal_id(), stored.principal_id);
        // R1: the wallet authority's context carries the root the token
        // resolved, not a second derivation.
        assert_eq!(
            launched.root(),
            &crate::auth::ResolvedPrincipalRoot::resolve(
                dir.path(),
                dir.path(),
                &stored.principal_id
            )
            .unwrap()
        );
    }

    /// R1: the local context stores the device root, and a launch token rebuilt
    /// from the wire keeps it. Same Users root as before.
    #[cfg(unix)]
    #[test]
    fn r1_local_context_and_token_verification_keep_the_device_users_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(data_dir.path()).unwrap();
        let users_root = crate::auth::principal_localhost_root(context.principal_id());
        context
            .root()
            .owns_object_uri(&format!("{users_root}/Documents/a.txt"))
            .unwrap();
        let token =
            issue_home_launch_token_with_context(data_dir.path(), HOME_CAPSULE_ID, &context)
                .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        let verified = require_home_token_context(data_dir.path(), &headers).unwrap();
        assert_eq!(verified, context);
        assert_eq!(verified.root(), context.root());
    }

    /// R1: an auth-grant launch stores the stored Human's root, the same Users
    /// root the id rule gave before.
    #[cfg(unix)]
    #[test]
    fn r1_auth_grant_launch_keeps_the_stored_humans_users_root() {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = now_ts();
        let record = crate::auth::store_test_human_principal(dir.path(), "person:local:r1-human");
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:r1-human".to_string(),
            session_id: "auth:r1-human".to_string(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        let token =
            issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        let verified = require_home_token_context(dir.path(), &headers).unwrap();
        let stored = crate::auth::ResolvedPrincipalRoot::resolve(
            dir.path(),
            dir.path(),
            &record.principal_id,
        )
        .unwrap();
        assert_eq!(verified.root(), &stored);
        verified
            .root()
            .owns_object_uri(&format!(
                "{}/Documents/a.txt",
                crate::auth::principal_localhost_root(&record.principal_id)
            ))
            .unwrap();
    }

    #[cfg(unix)]
    fn r1_unstored_grant(
        dir: &std::path::Path,
        principal_id: &str,
    ) -> elastos_runtime::auth::AuthSessionGrantV1 {
        use elastos_runtime::auth::AuthSessionGrantV1;
        let now = now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: format!("grant:{}", uuid_like_token()),
            session_id: format!("auth:{}", uuid_like_token()),
            principal_did: None,
            principal_id: principal_id.to_string(),
            proof_binding_id: format!("proof:r1:{principal_id}"),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir, grant.clone()).unwrap();
        grant
    }

    /// R1: an unstored principal refuses before a token is minted. The named
    /// error replaces the id-rule fallback.
    #[cfg(unix)]
    #[test]
    fn r1_auth_grant_issue_refuses_a_principal_with_no_stored_root() {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let grant = r1_unstored_grant(dir.path(), "person:local:r1-no-record");
        let err = issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant)
            .unwrap_err();
        assert_eq!(err.to_string(), "Home launch principal root unresolved");
    }

    /// Defence in depth: a stored grant naming person B while carrying
    /// person A's proof binding refuses instead of minting B a token from
    /// A's record.
    #[cfg(unix)]
    #[test]
    fn auth_grant_issue_refuses_a_proof_binding_owned_by_another_principal() {
        use elastos_runtime::auth::{AuthSessionGrantV1, ProofBinding};

        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = now_ts();
        let owner = crate::auth::upsert_principal_for_binding(
            dir.path(),
            ProofBinding::evm_account(20, "0x3333333333333333333333333333333333333333", now),
            now,
        )
        .unwrap();
        let other =
            crate::auth::store_test_human_principal(dir.path(), "person:local:grant-binding-other");
        assert_ne!(owner.principal_id, other.principal_id);
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: format!("grant:{}", uuid_like_token()),
            session_id: format!("auth:{}", uuid_like_token()),
            principal_did: None,
            principal_id: other.principal_id.clone(),
            proof_binding_id: owner.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        let err = issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "auth session grant proof binding belongs to another principal"
        );
    }

    /// Defence in depth: a grant whose proof binding has no stored owner
    /// refuses instead of minting a token.
    #[cfg(unix)]
    #[test]
    fn auth_grant_issue_refuses_a_proof_binding_with_no_stored_owner() {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = now_ts();
        let record =
            crate::auth::store_test_human_principal(dir.path(), "person:local:r1-orphan-binding");
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: format!("grant:{}", uuid_like_token()),
            session_id: format!("auth:{}", uuid_like_token()),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: "proof:vanished-binding".to_string(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        let err = issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant)
            .unwrap_err();
        assert_eq!(err.to_string(), "proof binding not found");
    }

    /// R1: a token whose principal has no stored record refuses when verified,
    /// with the same named error.
    #[cfg(unix)]
    #[test]
    fn r1_launch_token_verification_refuses_a_principal_with_no_stored_root() {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let grant = r1_unstored_grant(dir.path(), "person:local:r1-no-record");
        let context = HomeLaunchTokenContext::for_test(
            grant.principal_id.clone(),
            grant.session_id.clone(),
            Some(grant.proof_binding_id.clone()),
            grant.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        let token =
            issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        let err = require_home_token_context(dir.path(), &headers).unwrap_err();
        assert_eq!(err.to_string(), "Home launch principal root unresolved");
    }

    /// R6-1 row r1: the one production construction of `VerifiedLaunchGrant`
    /// copies the principal the signed token names. A real signed token from
    /// the stored-human fixture is verified through the same function route 3
    /// and route 1 use, and the grant it carries names that literal person.
    #[cfg(unix)]
    #[test]
    fn r6_verified_launch_token_carries_its_grant_principal() {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = now_ts();
        let record = crate::auth::store_test_human_principal(dir.path(), "person:local:r6-grant");
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:r6-grant".to_string(),
            session_id: "auth:r6-grant".to_string(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        let token =
            issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant).unwrap();
        let required = require_home_launch_token_value_from_expected_did(
            dir.path(),
            &token,
            &[HOME_CAPSULE_ID],
            did,
            dir.path(),
        )
        .unwrap();
        assert_eq!(required.grant.principal_id(), "person:local:r6-grant");
        assert_eq!(
            required.grant.principal_id(),
            required.context.principal_id(),
            "the grant names the same verified principal the context holds"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_launch_carries_the_identity_that_its_stored_session_has() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data).unwrap();
        let child = tempfile::tempdir().unwrap();
        let verify = |token: &str| {
            require_home_launch_token_value_from_expected_did(
                child.path(),
                token,
                &[HOME_CAPSULE_ID],
                did.clone(),
                data,
            )
        };
        let check = |token: &str, identity, message: &str| {
            let mut envelope = decode_launch_token(token);
            envelope.payload.principal_did = identity;
            let changed = sign_launch_token_for_test(data, envelope, HOME_LAUNCH_TOKEN_DOMAIN);
            assert_eq!(verify(&changed).unwrap_err().to_string(), message);
        };
        let local = issue_local_runtime_home_launch_token(data, HOME_CAPSULE_ID).unwrap();
        assert_eq!(verify(&local).unwrap().grant.principal_did(), None);
        check(
            &local,
            Some(did.clone()),
            "proofless home launch token is not exact Runtime-local device authority",
        );

        let record = crate::auth::store_test_human_principal(data, "person:local:u14");
        let now = now_ts();
        let mut grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
            grant_id: "grant:u14".into(),
            session_id: "auth:u14".into(),
            principal_id: record.principal_id,
            proof_binding_id: record.proof_binding_id,
            principal_did: None,
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.into()],
        };
        crate::auth::store_session_grant(data, grant.clone()).unwrap();
        let issue = |grant: &elastos_runtime::auth::AuthSessionGrantV1| {
            issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, grant)
        };
        let before_the_profile = issue(&grant).unwrap();
        let none = verify(&before_the_profile).unwrap();
        assert_eq!(none.grant.principal_did(), None);

        crate::auth::store_test_principal_root_protection(data, &grant.principal_id);
        let profile = crate::collaboration_profile_authority::test_plant_profile_authority(
            data,
            &grant.principal_id,
            &record.localhost_root,
            "Alice",
            None,
            now,
        )
        .unwrap();
        let person = profile.document().profile_did.clone();
        assert_ne!(person, did);
        grant = crate::principal_did::bind_active(data, &grant.session_id).unwrap();
        assert_eq!(grant.principal_did.as_ref(), Some(&person));
        let token = issue(&grant).unwrap();
        let payload = decode_home_launch_token_payload_for_test(&token);
        assert_eq!(payload["principal_did"].as_str(), Some(person.as_str()));
        // The stored session answers for a token that names nobody: one from
        // before the Profile, and the cookie that older releases read.
        let cookie = legacy_session_cookie_token(data, &token).unwrap();
        let legacy = decode_home_launch_token_payload_for_test(&cookie);
        assert!(legacy.get("principal_did").is_none());
        for token in [&token, &before_the_profile, &cookie] {
            let required = verify(token).unwrap();
            assert_eq!(required.grant.principal_did(), Some(person.as_str()));
            assert_eq!(required.context.principal_did(), Some(person.as_str()));
            // Inbox reads the session from its wallet authority.
            let inbox = runtime_wallet_authority(data, &required).unwrap();
            assert_eq!(inbox.home_launch_context(), required.context);
        }
        let mismatch = "home launch token authority context mismatch";
        check(&token, Some(did.clone()), mismatch);
        check(&token, Some("did:key:another-person".into()), mismatch);
        // A stored session that names this computer is not taken either.
        let mut swapped = grant.clone();
        swapped.principal_did = Some(did.clone());
        crate::auth::renew_session_grant(data, swapped.clone()).unwrap();
        for token in [&cookie, &issue(&swapped).unwrap()] {
            assert_eq!(verify(token).unwrap_err().to_string(), mismatch);
        }
        crate::auth::renew_session_grant(data, grant.clone()).unwrap();
        check(
            &token,
            Some(" ".into()),
            "home launch token is missing authority context",
        );
        grant.principal_did = Some(" ".into());
        assert_eq!(
            issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &grant)
                .unwrap_err()
                .to_string(),
            "home launch token is missing authority context"
        );
    }

    #[cfg(unix)]
    const FENCE_AGENT_REFUSAL: &str = GATEWAY_AGENT_REFUSAL;

    /// The Home browser headers for one token. The cookie carrier carries a
    /// single well-formed Home session cookie; the header carrier carries the
    /// token header and two Cookie headers, so path 1 refuses at
    /// `single_cookie_value` and path 2 verifies the header token.
    #[cfg(unix)]
    fn fence_home_headers(token: &str, cookie_carrier: bool) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        if cookie_carrier {
            let name = home_session_cookie_name(&headers).unwrap();
            headers.insert("cookie", format!("{name}={token}").parse().unwrap());
        } else {
            headers.insert("x-elastos-home-token", token.parse().unwrap());
            headers.append("cookie", "first=1".parse().unwrap());
            headers.append("cookie", "second=2".parse().unwrap());
        }
        headers
    }

    #[cfg(unix)]
    fn fence_agent_token(home: &std::path::Path) -> String {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let agent = crate::auth::valid_agent::plant(home);
        let now = now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:fence-agent".to_string(),
            session_id: "session:fence-agent".to_string(),
            principal_did: None,
            principal_id: agent.principal_id.clone(),
            proof_binding_id: agent.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::plant_session_grant(home, grant.clone());
        issue_home_launch_token_for_auth_grant(home, HOME_CAPSULE_ID, &grant).unwrap()
    }

    #[cfg(unix)]
    fn fence_person_token(home: &std::path::Path) -> String {
        use elastos_runtime::auth::AuthSessionGrantV1;

        let record = crate::auth::store_test_human_principal(home, "person:local:fence-person");
        let now = now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:fence-person".to_string(),
            session_id: "session:fence-person".to_string(),
            principal_did: None,
            principal_id: record.principal_id.clone(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::plant_session_grant(home, grant.clone());
        issue_home_launch_token_for_auth_grant(home, HOME_CAPSULE_ID, &grant).unwrap()
    }

    /// The launch-token binding refuses an agent principal itself, so the
    /// routes the front door exempts from `require_gateway_launch_for` (wallet
    /// sign-in and the WalletConnect transports) still never act for an agent.
    /// The same binding admits a person token.
    #[cfg(unix)]
    #[test]
    fn launch_token_binding_refuses_an_agent_principal() {
        let dir = tempfile::tempdir().unwrap();
        let agent_token = fence_agent_token(dir.path());
        let person_token = fence_person_token(dir.path());
        let refused = require_home_launch_token_binding(
            dir.path(),
            &fence_home_headers(&agent_token, false),
            &[HOME_CAPSULE_ID],
        )
        .expect_err("an agent token never passes the binding");
        assert_eq!(refused.to_string(), FENCE_AGENT_REFUSAL);
        let admitted = require_home_launch_token_binding(
            dir.path(),
            &fence_home_headers(&person_token, false),
            &[HOME_CAPSULE_ID],
        )
        .expect("a person token passes the binding");
        assert_eq!(admitted.context.principal_id(), "person:local:fence-person");
    }

    /// A valid Home launch token of the `:1710-1742` shape whose resolved
    /// principal is a stored agent. The generic verifier accepts it, and
    /// `require_gateway_launch` refuses it by the Agent literal for every
    /// gateway fence route and in both carriers. The same shape with a person
    /// principal is admitted.
    #[cfg(unix)]
    #[test]
    fn gateway_admission_refuses_a_valid_agent_token_on_every_fence_route_and_both_carriers() {
        let dir = tempfile::tempdir().unwrap();
        let agent_token = fence_agent_token(dir.path());
        let person_token = fence_person_token(dir.path());

        // The same agent token remains acceptable to the generic verifiers:
        // the refusal is the admission guard, not an invalid token.
        let cookie_context =
            require_home_token_context(dir.path(), &fence_home_headers(&agent_token, true))
                .expect("the cookie carrier verifies the agent token");
        assert_eq!(
            cookie_context.root().kind(),
            Some(crate::auth::PrincipalKind::Agent),
            "the verifier resolves the stored agent kind"
        );
        require_home_launch_grant(
            dir.path(),
            &fence_home_headers(&agent_token, false),
            HOME_CAPSULE_ID,
        )
        .expect("the header carrier verifies the agent token");

        let routes = [
            "/api/provider/object/stat",
            "/api/viewers/archive-manager/storage/archive-manager/save/note.md",
            "/api/viewers/archive-manager/library-object",
            "/api/provider/object/upload",
        ];
        for route in routes {
            for cookie_carrier in [true, false] {
                let refused = require_gateway_launch_for(
                    dir.path(),
                    &fence_home_headers(&agent_token, cookie_carrier),
                    route,
                )
                .expect_err("an agent principal is refused at the gateway admission");
                assert_eq!(
                    refused.to_string(),
                    FENCE_AGENT_REFUSAL,
                    "{route} cookie_carrier={cookie_carrier}"
                );
                require_gateway_launch_for(
                    dir.path(),
                    &fence_home_headers(&person_token, cookie_carrier),
                    route,
                )
                .unwrap_or_else(|err| {
                    panic!("a person token is admitted on {route} cookie_carrier={cookie_carrier}: {err:#}")
                });
            }
        }
    }

    /// A production device token stays admitted after the guard. The same test
    /// asserts an agent token is refused, so removing or widening the guard
    /// reddens it at the Agent literal or at the device acceptance.
    #[cfg(unix)]
    #[test]
    fn gateway_admission_keeps_a_device_token_and_refuses_an_agent_token() {
        let dir = tempfile::tempdir().unwrap();
        let device_token =
            issue_local_runtime_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
        let headers = fence_home_headers(&device_token, false);
        require_gateway_launch(dir.path(), &headers)
            .expect("a production device token remains admissible");

        let agent_token = fence_agent_token(dir.path());
        let refused = require_gateway_launch(dir.path(), &fence_home_headers(&agent_token, false))
            .expect_err("an agent principal is refused");
        assert_eq!(refused.to_string(), FENCE_AGENT_REFUSAL);
    }

    #[cfg(unix)]
    #[test]
    fn home_page_launch_gate_names_other_callers_and_keeps_cli_grant_narrow() {
        let dir = tempfile::tempdir().unwrap();
        let home = issue_local_runtime_home_launch_token(dir.path(), HOME_CAPSULE_ID).unwrap();
        let cli = issue_home_projection_launch_token_with_context(
            dir.path(),
            "home-launch",
            "home-cli",
            &local_home_launch_token_context(dir.path()).unwrap(),
        )
        .unwrap();
        let mut page = HeaderMap::new();
        page.insert("host", "localhost:61180".parse().unwrap());
        page.insert("origin", "http://localhost:61180".parse().unwrap());
        page.insert("sec-fetch-site", "same-origin".parse().unwrap());
        page.insert("referer", "http://localhost:61180/home/".parse().unwrap());
        page.insert("x-elastos-home-token", home.parse().unwrap());
        require_home_page_or_cli_launch_context(dir.path(), &page).unwrap();
        for alias in ["/home/index.html", "/apps/home/index.html"] {
            let mut alias_page = page.clone();
            alias_page.insert(
                "referer",
                format!("http://localhost:61180{alias}").parse().unwrap(),
            );
            require_home_page_or_cli_launch_context(dir.path(), &alias_page)
                .unwrap_or_else(|err| panic!("{alias}: {err}"));
        }

        let mut other_page = page.clone();
        other_page.insert(
            "referer",
            "http://localhost:61180/apps/system/".parse().unwrap(),
        );
        assert_eq!(
            require_home_page_or_cli_launch_context(dir.path(), &other_page)
                .unwrap_err()
                .to_string(),
            "home_page_only"
        );
        let mut headless_home = HeaderMap::new();
        headless_home.insert("x-elastos-home-token", home.parse().unwrap());
        assert_eq!(
            require_home_page_or_cli_launch_context(dir.path(), &headless_home)
                .unwrap_err()
                .to_string(),
            "home_page_only"
        );

        let mut cli_headers = HeaderMap::new();
        cli_headers.insert("x-elastos-home-token", cli.parse().unwrap());
        require_home_page_or_cli_launch_context(dir.path(), &cli_headers).unwrap();
        assert!(require_gateway_launch(dir.path(), &cli_headers).is_err());
        page.insert("x-elastos-home-token", cli.parse().unwrap());
        assert!(require_home_token_context(dir.path(), &page).is_err());
        assert!(require_internal_shell_content_open_context(dir.path(), &cli_headers).is_err());
        let projected_cli = issue_home_projection_launch_token_with_context(
            dir.path(),
            "other-resource",
            "home-cli",
            &local_home_launch_token_context(dir.path()).unwrap(),
        )
        .unwrap();
        cli_headers.insert("x-elastos-home-token", projected_cli.parse().unwrap());
        assert_eq!(
            require_home_page_or_cli_launch_context(dir.path(), &cli_headers)
                .unwrap_err()
                .to_string(),
            "home_cli_launch_grant_mismatch"
        );
    }

    #[cfg(unix)]
    #[test]
    fn home_and_shell_launch_gates_refuse_verified_agent_contexts() {
        let dir = tempfile::tempdir().unwrap();
        let agent_token = fence_agent_token(dir.path());
        let mut page = HeaderMap::new();
        page.insert("host", "localhost:61180".parse().unwrap());
        page.insert("origin", "http://localhost:61180".parse().unwrap());
        page.insert("x-elastos-home-token", agent_token.parse().unwrap());
        page.insert("referer", "http://localhost:61180/home/".parse().unwrap());
        page.insert("sec-fetch-site", "same-origin".parse().unwrap());
        let context = require_home_token_context(dir.path(), &page)
            .expect("the stored agent has a valid Home token");
        assert_eq!(
            context.root().kind(),
            Some(crate::auth::PrincipalKind::Agent)
        );
        assert_eq!(
            require_home_page_or_cli_launch_context(dir.path(), &page)
                .unwrap_err()
                .to_string(),
            FENCE_AGENT_REFUSAL
        );

        for (resource, actor, shell_open) in [
            ("home-launch", "home-cli", false),
            ("home", "home-shell", true),
        ] {
            let token = issue_home_projection_launch_token_with_context(
                dir.path(),
                resource,
                actor,
                &context,
            )
            .unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("x-elastos-home-token", token.parse().unwrap());
            let refusal = if shell_open {
                require_internal_shell_content_open_context(dir.path(), &headers)
            } else {
                require_home_page_or_cli_launch_context(dir.path(), &headers)
            }
            .unwrap_err();
            assert_eq!(refusal.to_string(), FENCE_AGENT_REFUSAL, "{actor}");
        }

        let bound = issue_launch_page_token(
            dir.path(),
            "abababababababababababababababab",
            "image-viewer",
            "photo-set",
            "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd",
            &context,
        )
        .unwrap();
        let mut read = HeaderMap::new();
        read.insert("host", "localhost:61180".parse().unwrap());
        read.insert("origin", "null".parse().unwrap());
        read.insert("x-elastos-home-token", bound.parse().unwrap());
        assert_eq!(
            require_launch_bound_token(dir.path(), &read, "image-viewer", false)
                .unwrap_err()
                .to_string(),
            FENCE_AGENT_REFUSAL
        );
    }

    #[cfg(unix)]
    #[test]
    fn shell_content_open_grant_is_bound_to_its_operation() {
        let dir = tempfile::tempdir().unwrap();
        let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
        let shell = issue_home_projection_launch_token_with_context(
            dir.path(),
            "home",
            "home-shell",
            &context,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", shell.parse().unwrap());
        require_internal_shell_content_open_context(dir.path(), &headers).unwrap();
        assert!(require_gateway_launch(dir.path(), &headers).is_err());
        assert!(require_home_page_or_cli_launch_context(dir.path(), &headers).is_err());
        assert!(
            require_internal_shell_launch_grant_principal(dir.path(), &headers, &["system"])
                .is_err()
        );

        let wrong = issue_home_projection_launch_token_with_context(
            dir.path(),
            "system",
            "home-shell",
            &context,
        )
        .unwrap();
        headers.insert("x-elastos-home-token", wrong.parse().unwrap());
        assert_eq!(
            require_internal_shell_content_open_context(dir.path(), &headers)
                .unwrap_err()
                .to_string(),
            "home_shell_content_open_grant_mismatch"
        );
    }

    // Home launch tokens need the private identity store, which Windows
    // refuses until the owner-only file rule (P2-11 W2) lands.
    #[cfg(unix)]
    #[test]
    fn device_launch_authority_is_limited_to_home_and_home_cli() {
        let dir = tempfile::tempdir().unwrap();
        for app in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID] {
            let token = issue_local_runtime_home_launch_token(dir.path(), app)
                .unwrap_or_else(|err| panic!("{app} is Home's own shell: {err}"));
            assert_eq!(
                decode_launch_token(&token)
                    .payload
                    .launch_context
                    .executable_actor,
                app
            );
        }
        for app in ["people", "marketplace"] {
            let err =
                issue_local_runtime_home_launch_token(dir.path(), app).expect_err("another app");
            assert_eq!(
                err.to_string(),
                "device launch authority is limited to home and home-cli"
            );
        }
    }

    // Home launch tokens need the private identity store, which Windows
    // refuses until the owner-only file rule (P2-11 W2) lands.
    #[cfg(unix)]
    #[test]
    fn verifier_refuses_a_proofless_device_token_for_people() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let direct =
            sign_context_for_test(dir.path(), HomeLaunchContext::direct("people"), &context);
        let direct_err = require_carried_home_launch_token(dir.path(), &direct, &["people"])
            .unwrap_err()
            .to_string();
        assert!(
            direct_err.contains("proofless home launch token is limited to home and home-cli"),
            "{direct_err}"
        );
        let projected = sign_context_for_test(
            dir.path(),
            HomeLaunchContext::projection("people", "people"),
            &context,
        );
        let projected_err = require_carried_home_launch_token(dir.path(), &projected, &["people"])
            .unwrap_err()
            .to_string();
        assert!(
            projected_err.contains("proofless home launch token is limited to home and home-cli"),
            "{projected_err}"
        );
        for app in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID] {
            let token = issue_home_launch_token_with_context(dir.path(), app, &context).unwrap();
            require_carried_home_launch_token(dir.path(), &token, &[app])
                .unwrap_or_else(|err| panic!("{app} stays accepted: {err}"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn device_context_refuses_an_app_outside_the_grant() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let direct = issue_home_launch_token_with_context(dir.path(), "people", &context)
            .expect_err("people is outside the device grant");
        assert!(
            direct.to_string().contains("not authorized for app"),
            "{direct}"
        );
        let projected = issue_home_projection_launch_token_with_context(
            dir.path(),
            "people",
            "people",
            &context,
        )
        .expect_err("a device projection for people is outside the grant");
        assert!(
            projected.to_string().contains("not authorized for app"),
            "{projected}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn device_context_refuses_a_token_without_a_stored_grant() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let path = device_launch_grant_path(&home_launch_auth_data_dir(dir.path())).unwrap();
        std::fs::remove_file(&path).expect("the device grant is stored");
        let issued = issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context);
        assert!(
            issued.is_err(),
            "a device token with no stored grant was issued: {issued:?}"
        );
        assert!(
            issued.unwrap_err().to_string().contains("not active"),
            "the refusal must be the missing grant"
        );
    }

    #[cfg(unix)]
    #[test]
    fn device_home_and_home_cli_launches_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        for app in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID] {
            let token = issue_local_runtime_home_launch_token(dir.path(), app)
                .unwrap_or_else(|err| panic!("{app} launch: {err}"));
            require_carried_home_launch_token(dir.path(), &token, &[app])
                .unwrap_or_else(|err| panic!("{app} verify: {err}"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn repeated_home_launches_keep_one_grant_and_enrollment_works() {
        let dir = tempfile::tempdir().unwrap();
        let mut grant_id = String::new();
        for _ in 0..3 {
            let token = issue_local_runtime_home_launch_token(dir.path(), HOME_CAPSULE_ID)
                .expect("elastos home mints a device token");
            let envelope = decode_launch_token(&token);
            if grant_id.is_empty() {
                grant_id = envelope.payload.grant_id.clone();
            }
            assert_eq!(envelope.payload.grant_id, grant_id);
            require_carried_home_launch_token(dir.path(), &token, &[HOME_CAPSULE_ID]).unwrap();
        }
        let path = device_launch_grant_path(&home_launch_auth_data_dir(dir.path())).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(value.is_object(), "the grant file is one record");
        assert_eq!(value["grant_id"], grant_id);
        let auth = crate::auth::auth_state_path(dir.path()).unwrap();
        if auth.exists() {
            let state: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&auth).unwrap()).unwrap();
            let sessions = state["sessions"].as_array().map(Vec::len).unwrap_or(0);
            assert_eq!(sessions, 0, "device launch must not write a session");
        }
        let secret = crate::auth::random_secret_hex();
        let mut identity = elastos_identity::IdentityManager::new(dir.path().into()).unwrap();
        let started = crate::auth::begin_owner_enrollment(
            dir.path(),
            &mut identity,
            &crate::auth::OwnerAdmission {
                origin: "http://localhost:61180",
                rp_id: "localhost",
                claimant: &secret,
                loopback: true,
            },
            "owner",
            now_ts(),
        )
        .expect("passkey enrollment still starts on an unowned Home");
        assert!(started.is_some(), "enrollment was refused");
    }

    #[cfg(unix)]
    #[test]
    fn proofless_device_token_outside_the_grant_is_refused_at_verify() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
        let mut envelope = decode_launch_token(&token);
        envelope.payload.launch_context = HomeLaunchContext::direct(HOME_CLI_SHELL_ID);
        let home_cli = sign_launch_token_for_test(dir.path(), envelope, HOME_LAUNCH_TOKEN_DOMAIN);
        let auth = home_launch_auth_data_dir(dir.path());
        let mut grant = read_device_launch_grant(&auth).unwrap().unwrap();
        grant.apps = vec![HOME_CAPSULE_ID.to_string()];
        write_device_launch_grant(&auth, &grant).unwrap();
        let err = require_carried_home_launch_token(dir.path(), &home_cli, &[HOME_CLI_SHELL_ID])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("not authorized for app"),
            "verify must refuse an app outside the grant: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn device_grant_expiry_caps_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let auth = home_launch_auth_data_dir(dir.path());
        let mut grant = read_device_launch_grant(&auth).unwrap().unwrap();
        let capped = now_ts().saturating_add(30);
        grant.expires_at = capped;
        write_device_launch_grant(&auth, &grant).unwrap();
        let token =
            issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
        assert_eq!(decode_launch_token(&token).payload.exp, capped);
        let longer = issue_home_launch_token_at(
            dir.path(),
            &HomeLaunchContext::direct(HOME_CAPSULE_ID),
            &context,
            now_ts(),
            LaunchExpiry::Cap(now_ts().saturating_add(HOME_LAUNCH_TOKEN_TTL_SECS)),
        )
        .unwrap();
        assert_eq!(decode_launch_token(&longer).payload.exp, capped);
        grant.expires_at = now_ts();
        write_device_launch_grant(&auth, &grant).unwrap();
        let expired = issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context);
        assert!(
            expired.unwrap_err().to_string().contains("not active"),
            "an expired device grant does not mint"
        );
    }

    #[cfg(unix)]
    #[test]
    fn verify_refuses_a_proofless_token_past_the_grant_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
        let minted = decode_launch_token(&token).payload.exp;
        let auth = home_launch_auth_data_dir(dir.path());
        let mut grant = read_device_launch_grant(&auth).unwrap().unwrap();
        grant.expires_at = now_ts().saturating_add(30);
        assert!(
            minted > grant.expires_at,
            "the row needs a token past the grant"
        );
        write_device_launch_grant(&auth, &grant).unwrap();
        let err = require_carried_home_launch_token(dir.path(), &token, &[HOME_CAPSULE_ID])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("home launch token lifetime is invalid"),
            "{err}"
        );
    }

    #[cfg(unix)]
    fn device_principal(dir: &std::path::Path) -> String {
        let (_key, did) = elastos_identity::load_or_create_did(dir).unwrap();
        elastos_runtime::auth::PrincipalId::device_did(&did)
            .as_str()
            .to_string()
    }

    #[cfg(unix)]
    fn prepared_device_grant_path(dir: &std::path::Path) -> std::path::PathBuf {
        let path = device_launch_grant_path(&home_launch_auth_data_dir(dir)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_device_grant_callers_share_one_grant() {
        let dir = tempfile::tempdir().unwrap();
        let principal = device_principal(dir.path());
        let now = now_ts();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *DEVICE_GRANT_ENTERED.lock().unwrap() = Some(entered_tx);
        *DEVICE_GRANT_RELEASE.lock().unwrap() = Some(release_rx);
        let dir_a = dir.path().to_path_buf();
        let dir_b = dir_a.clone();
        let principal_a = principal.clone();
        let principal_b = principal.clone();
        let first = std::thread::spawn(move || {
            PAUSE_DEVICE_GRANT_CREATE.with(|flag| flag.set(true));
            load_or_create_device_launch_grant(&dir_a, &principal_a, now).unwrap()
        });
        entered_rx
            .recv()
            .expect("first caller reaches create while holding the lock");
        let second = std::thread::spawn(move || {
            load_or_create_device_launch_grant(&dir_b, &principal_b, now).unwrap()
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        release_tx.send(()).unwrap();
        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_eq!(first.grant_id, second.grant_id);
        assert_eq!(first.session_id, second.session_id);
        let stored = read_device_launch_grant(&home_launch_auth_data_dir(dir.path()))
            .unwrap()
            .unwrap();
        assert_eq!(stored.grant_id, first.grant_id);
        let root = crate::auth::ResolvedPrincipalRoot::resolve(dir.path(), dir.path(), &principal)
            .unwrap();
        let context =
            HomeLaunchTokenContext::resolved(root, first.session_id, None, first.grant_id);
        for app in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID] {
            let token = issue_home_launch_token_with_context(dir.path(), app, &context).unwrap();
            require_carried_home_launch_token(dir.path(), &token, &[app])
                .unwrap_or_else(|err| panic!("{app} token did not verify: {err}"));
        }
    }

    #[cfg(unix)]
    fn device_grant_expiry_child() {
        let dir = std::path::PathBuf::from(std::env::var("ELASTOS_DEVICE_GRANT_DIR").unwrap());
        let now = std::env::var("ELASTOS_DEVICE_GRANT_NOW")
            .unwrap()
            .parse()
            .unwrap();
        let result =
            std::path::PathBuf::from(std::env::var("ELASTOS_DEVICE_GRANT_RESULT").unwrap());
        let started =
            std::path::PathBuf::from(std::env::var("ELASTOS_DEVICE_GRANT_STARTED").unwrap());
        let go = std::path::PathBuf::from(std::env::var("ELASTOS_DEVICE_GRANT_GO").unwrap());
        let app = std::env::var("ELASTOS_DEVICE_GRANT_APP").unwrap();
        std::fs::write(&started, b"1").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !go.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the parent did not start the expiry callers"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let principal = device_principal(&dir);
        let grant = load_or_create_device_launch_grant(&dir, &principal, now).unwrap();
        let root = crate::auth::ResolvedPrincipalRoot::resolve(&dir, &dir, &principal).unwrap();
        let context =
            HomeLaunchTokenContext::resolved(root, grant.session_id, None, grant.grant_id.clone());
        let token = issue_home_launch_token_with_context(&dir, &app, &context).unwrap();
        std::fs::write(&result, format!("{}\n{token}\n", grant.grant_id)).unwrap();
    }

    #[cfg(unix)]
    fn device_grant_entered_count(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with("entered-"))
            })
            .count()
    }

    #[cfg(unix)]
    struct DeviceGrantChildren {
        pause: std::path::PathBuf,
        children: Vec<std::process::Child>,
    }

    #[cfg(unix)]
    impl Drop for DeviceGrantChildren {
        fn drop(&mut self) {
            let _ = std::fs::write(self.pause.join("release"), b"1");
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn two_processes_at_grant_expiry_share_one_grant() {
        if std::env::var_os("ELASTOS_DEVICE_GRANT_CHILD").is_some() {
            device_grant_expiry_child();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let pause = tempfile::tempdir().unwrap();
        let principal = device_principal(dir.path());
        let now = now_ts();
        // The auth folder is created once here. Two callers resolving it together
        // both try to create ElastOS/System/Auth, and one gets "File exists".
        crate::auth::ResolvedPrincipalRoot::resolve(dir.path(), dir.path(), &principal).unwrap();
        let seeded = load_or_create_device_launch_grant(dir.path(), &principal, now).unwrap();
        let auth = home_launch_auth_data_dir(dir.path());
        let mut stored = read_device_launch_grant(&auth).unwrap().unwrap();
        stored.expires_at = now;
        write_device_launch_grant(&auth, &stored).unwrap();
        let exe = std::env::current_exe().unwrap();
        let test_name =
            "api::gateway::gateway_home_token::tests::two_processes_at_grant_expiry_share_one_grant";
        let mut children = DeviceGrantChildren {
            pause: pause.path().to_path_buf(),
            children: Vec::new(),
        };
        for (index, app) in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID].into_iter().enumerate() {
            let child = std::process::Command::new(&exe)
                .env("ELASTOS_DEVICE_GRANT_CHILD", "1")
                .env("ELASTOS_DEVICE_GRANT_PAUSE", pause.path())
                .env("ELASTOS_DEVICE_GRANT_DIR", dir.path())
                .env("ELASTOS_DEVICE_GRANT_NOW", now.to_string())
                .env(
                    "ELASTOS_DEVICE_GRANT_RESULT",
                    pause.path().join(format!("result-{index}")),
                )
                .env(
                    "ELASTOS_DEVICE_GRANT_STARTED",
                    pause.path().join(format!("started-{index}")),
                )
                .env("ELASTOS_DEVICE_GRANT_GO", pause.path().join("go"))
                .env("ELASTOS_DEVICE_GRANT_APP", app)
                .arg(test_name)
                .arg("--exact")
                .arg("--test-threads=1")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            children.children.push(child);
        }
        let start_deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !pause.path().join("started-0").exists() || !pause.path().join("started-1").exists() {
            assert!(
                std::time::Instant::now() < start_deadline,
                "expiry callers did not start"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::write(pause.path().join("go"), b"1").unwrap();
        let watch = std::time::Instant::now();
        let mut entered;
        let mut one_since = None;
        loop {
            entered = device_grant_entered_count(pause.path());
            if entered >= 2 {
                break;
            }
            if entered == 1 {
                let since = one_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= std::time::Duration::from_millis(800) {
                    break;
                }
            }
            assert!(
                watch.elapsed() < std::time::Duration::from_secs(25),
                "no process reached device grant create"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::write(pause.path().join("release"), b"1").unwrap();
        let mut outputs = Vec::new();
        for child in std::mem::take(&mut children.children) {
            outputs.push(child.wait_with_output().unwrap());
        }
        for output in &outputs {
            assert!(
                output.status.success(),
                "expiry caller failed\n{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let mut ids = Vec::new();
        let mut tokens = Vec::new();
        for index in 0..2 {
            let text =
                std::fs::read_to_string(pause.path().join(format!("result-{index}"))).unwrap();
            let mut lines = text.lines();
            ids.push(lines.next().unwrap().to_string());
            tokens.push(lines.next().unwrap().to_string());
        }
        assert_eq!(ids[0], ids[1], "expiry boundary left two grants: {ids:?}");
        assert_ne!(ids[0], seeded.grant_id, "the expired grant was reused");
        let kept = read_device_launch_grant(&auth).unwrap().unwrap();
        assert_eq!(kept.grant_id, ids[0]);
        assert_eq!(
            entered, 1,
            "both processes created a grant at the expiry boundary"
        );
        for (app, token) in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID]
            .into_iter()
            .zip(&tokens)
        {
            require_carried_home_launch_token(dir.path(), token, &[app])
                .unwrap_or_else(|err| panic!("{app} token did not verify: {err}"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn device_grant_refuses_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let principal = device_principal(dir.path());
        let path = prepared_device_grant_path(dir.path());
        let target = path.with_file_name("other-grant.json");
        std::fs::write(&target, b"{}").unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let err = load_or_create_device_launch_grant(dir.path(), &principal, now_ts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(DEVICE_GRANT_FILE) && err.contains("symlink"),
            "{err}"
        );
        assert!(std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn device_grant_refuses_an_oversized_file() {
        let dir = tempfile::tempdir().unwrap();
        let principal = device_principal(dir.path());
        let path = prepared_device_grant_path(dir.path());
        let bytes = vec![b'x'; DEVICE_GRANT_MAX_BYTES as usize + 1];
        std::fs::write(&path, &bytes).unwrap();
        let err = load_or_create_device_launch_grant(dir.path(), &principal, now_ts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(DEVICE_GRANT_FILE) && err.contains("oversized"),
            "{err}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn device_grant_refuses_corrupt_content() {
        let dir = tempfile::tempdir().unwrap();
        let principal = device_principal(dir.path());
        let path = prepared_device_grant_path(dir.path());
        std::fs::write(&path, b"{").unwrap();
        let err = load_or_create_device_launch_grant(dir.path(), &principal, now_ts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(DEVICE_GRANT_FILE) && err.contains("corrupt"),
            "{err}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
    }

    #[cfg(unix)]
    #[test]
    fn device_grant_refuses_a_foreign_file() {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let auth = home_launch_auth_data_dir(dir.path());
        let mut grant = read_device_launch_grant(&auth).unwrap().unwrap();
        let grant_id = grant.grant_id.clone();
        grant.principal_id = "person:local:foreign".to_string();
        write_device_launch_grant(&auth, &grant).unwrap();
        let err = load_or_create_device_launch_grant(dir.path(), context.principal_id(), now_ts())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(DEVICE_GRANT_FILE) && err.contains("foreign"),
            "{err}"
        );
        let kept = read_device_launch_grant(&auth).unwrap().unwrap();
        assert_eq!(kept.principal_id, "person:local:foreign");
        assert_eq!(kept.grant_id, grant_id);
    }

    #[cfg(unix)]
    #[test]
    fn passkey_bound_home_launch_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = now_ts();
        let record =
            crate::auth::store_test_human_principal(dir.path(), "person:local:passkey-home");
        let context = HomeLaunchTokenContext::for_test(
            "person:local:passkey-home",
            "auth:passkey-home",
            Some(record.proof_binding_id.clone()),
            "grant:passkey-home",
            crate::auth::PrincipalKind::Human,
        );
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: context.grant_id.clone(),
            session_id: context.session_id.clone(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string(), "system".to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        let token =
            issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
        let verified = require_home_token_context(dir.path(), &headers).unwrap();
        assert_eq!(verified.principal_id(), context.principal_id());
        let refused =
            issue_home_launch_token_for_auth_grant(dir.path(), "people", &grant).unwrap_err();
        assert!(
            refused.to_string().contains("not authorized for app"),
            "{refused}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn live_session_grant_accepts_sign_in_and_pre_setup_device_token() {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let device = local_home_launch_token_context(dir.path()).unwrap();
        ensure_live_session_grant(
            dir.path(),
            device.session_id(),
            device.principal_id(),
            device.grant_id(),
            None,
        )
        .expect("pre-setup device token");

        let now = now_ts();
        let record =
            crate::auth::store_test_human_principal(dir.path(), "person:local:live-session");
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: "grant:live-session".to_string(),
            session_id: "auth:live-session".to_string(),
            principal_did: None,
            principal_id: "person:local:live-session".to_string(),
            proof_binding_id: record.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        };
        crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
        ensure_live_session_grant(
            dir.path(),
            &grant.session_id,
            &grant.principal_id,
            &grant.grant_id,
            Some(&grant.proof_binding_id),
        )
        .expect("passkey sign-in");

        crate::auth::revoke_session_grant(dir.path(), &grant.session_id, now).unwrap();
        let ended = ensure_live_session_grant(
            dir.path(),
            &grant.session_id,
            &grant.principal_id,
            &grant.grant_id,
            Some(&grant.proof_binding_id),
        )
        .unwrap_err();
        assert!(ended.to_string().contains("auth session"), "{ended}");
    }
}
