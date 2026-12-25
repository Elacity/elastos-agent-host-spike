//! Canonical Assistant workspace adoption. Runtime retains all legacy sources;
//! the capsule owns the new document shape. Adoption never dispatches a run.
use super::*;
use crate::auth::ResolvedPrincipalRoot;
use serde_json::Value;
use std::path::Path;
#[cfg(not(unix))]
use std::sync::{Mutex, MutexGuard, OnceLock};

pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 48;
const SCHEMA: &str = "elastos.assistant.workspace/v2";
const RELATIVE_PATH: &str = ".AppData/ElastOS/Assistant/workspace-v2.json";
const MIGRATED: &str = "assistant_workspace_migrated";
const CONFLICT: &str = "assistant_workspace_revision_conflict";
const SOURCE_CONFLICT: &str = "assistant_workspace_migration_conflict";
const FULL: &str = "assistant_workspace_full";
const TOO_LARGE: &str = "All chats together are larger than Assistant can save. Delete a chat you no longer need, then save again.";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredWorkspace {
    schema: String,
    revision: u64,
    document: Value,
    // Immutable server-owned originals, retained independently of client saves.
    legacy: Value,
    migration_revision: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PutRequest {
    schema: String,
    if_revision: u64,
    document: Value,
    #[serde(default)]
    migration_revision: Option<String>,
}

// Unix locks the existing Home directory itself. Its inode survives each
// atomic object replacement and a read or refused write creates no lock file.
// Order: workspace, legacy writer (if any), principal object. All are
// synchronous with no deadlines. No await or process startup in this scope.
#[cfg(unix)]
fn workspace_guard(data_dir: &Path) -> anyhow::Result<crate::host_lock::FileLock> {
    let directory = std::fs::File::open(data_dir)?;
    Ok(crate::host_lock::FileLock::exclusive(directory)?)
}

// The three synchronous legacy writers start their guard before passing
// their directory to ensure_legacy_writable or preserve_legacy_home_agent.
// Bind that lock to the caller's guard so it lasts through the final write.
#[cfg(unix)]
type LegacyLock = std::cell::RefCell<Option<crate::host_lock::FileLock>>;

#[cfg(unix)]
thread_local! {
    static LEGACY_WRITER: std::cell::RefCell<std::rc::Weak<LegacyLock>> =
        const { std::cell::RefCell::new(std::rc::Weak::new()) };
}

#[cfg(unix)]
pub(super) fn mutation_guard() -> anyhow::Result<std::rc::Rc<LegacyLock>> {
    let guard = std::rc::Rc::new(LegacyLock::default());
    LEGACY_WRITER.with_borrow_mut(|slot| {
        anyhow::ensure!(
            slot.strong_count() == 0,
            "Assistant workspace write already active"
        );
        *slot = std::rc::Rc::downgrade(&guard);
        Ok(guard)
    })
}

#[cfg(unix)]
fn lock_legacy_workspace(data_dir: &Path) -> anyhow::Result<()> {
    let guard = LEGACY_WRITER
        .with_borrow(std::rc::Weak::upgrade)
        .ok_or_else(|| anyhow::anyhow!("Assistant workspace write guard missing"))?;
    let mut lock = guard.borrow_mut();
    anyhow::ensure!(lock.is_none(), "Assistant workspace write already active");
    *lock = Some(workspace_guard(data_dir)?);
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn legacy_write_guard_owns_one_lock_until_drop() {
    let home = tempfile::tempdir().unwrap();
    let bind = || lock_legacy_workspace(home.path());
    assert_eq!(
        bind().unwrap_err().to_string(),
        "Assistant workspace write guard missing"
    );
    let guard = mutation_guard().unwrap();
    let busy = "Assistant workspace write already active";
    assert_eq!(mutation_guard().unwrap_err().to_string(), busy);
    bind().unwrap();
    assert_eq!(bind().unwrap_err().to_string(), busy);
    let other = std::fs::File::open(home.path()).unwrap();
    assert!(matches!(
        other.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(guard);
    other.try_lock().unwrap();
}

#[cfg(not(unix))]
fn workspace_guard(_dir: &Path) -> anyhow::Result<MutexGuard<'static, ()>> {
    mutation_guard()
}

#[cfg(not(unix))]
pub(super) fn mutation_guard() -> anyhow::Result<MutexGuard<'static, ()>> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| anyhow::anyhow!("Assistant workspace mutation lock poisoned"))
}

fn migration_code(error: &anyhow::Error) -> Option<&'static str> {
    [MIGRATED, CONFLICT, SOURCE_CONFLICT]
        .into_iter()
        .find(|code| error.chain().any(|cause| cause.to_string() == *code))
}

pub(super) fn migration_error_response(error: &anyhow::Error) -> Option<Response> {
    let code = migration_code(error)?;
    Some(
        (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "schema": "elastos.assistant.workspace.error/v1",
                "code": code,
                "message": if code == MIGRATED {
                    "This workspace is now owned by Assistant. Reopen Assistant to continue."
                } else {
                    "The saved workspace changed. Keep local work and reload before saving."
                }
            })),
        )
            .into_response(),
    )
}

pub(super) async fn get(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let context = match require_home_launch_token_context(&state.data_dir, &headers, "assistant") {
        Ok(context) => context,
        Err(error) => return home_error_response(error),
    };
    match read(&state.data_dir, context.root()) {
        Ok(value) => Json(value).into_response(),
        Err(error) => home_error_response(error),
    }
}

/// Assistant has the document that it saves. With `answer=revision` it does not
/// get all of it back for each small change.
#[derive(Debug, Default, Deserialize)]
pub(super) struct PutOptions {
    #[serde(default)]
    answer: String,
}

pub(super) async fn put(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(options): Query<PutOptions>,
    Json(request): Json<PutRequest>,
) -> Response {
    let context = match require_home_launch_token_context(&state.data_dir, &headers, "assistant") {
        Ok(context) => context,
        Err(error) => return home_error_response(error),
    };
    if let Err(error) = validate_document(&request.schema, &request.document) {
        return (StatusCode::BAD_REQUEST, error.to_string()).into_response();
    }
    match save(&state.data_dir, context.root(), request) {
        Ok(mut value) => {
            if options.answer == "revision" {
                value["document"] = serde_json::json!({});
            }
            Json(value).into_response()
        }
        Err(error) if error.to_string() == TOO_LARGE => (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({
                "schema": "elastos.assistant.workspace.error/v1",
                "code": FULL,
                "message": TOO_LARGE
            })),
        )
            .into_response(),
        Err(error) => {
            migration_error_response(&error).unwrap_or_else(|| home_error_response(error))
        }
    }
}

impl GatewayState {
    pub(crate) const WORKSPACE_BODY_LIMIT: usize = MAX_BYTES;

    /// The id of the model that this person chose in Assistant. `None` when
    /// they never chose one.
    pub(crate) fn chosen_model(
        data_dir: &Path,
        principal_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let auth_dir = home_launch_auth_data_dir(data_dir);
        let root = ResolvedPrincipalRoot::resolve(data_dir, &auth_dir, principal_id)?;
        let saved = load(data_dir, &root)?;
        let chosen = saved
            .as_ref()
            .and_then(|saved| saved.document["liveOfferId"].as_str());
        Ok(chosen.filter(|id| !id.is_empty()).map(str::to_string))
    }

    // The Bus has already checked the manifest and spent the capability.
    pub(crate) fn bus_assistant_workspace(
        data_dir: Option<&Path>,
        principal: Option<&str>,
        put: Option<Value>,
    ) -> Result<Value, (StatusCode, &'static str, String)> {
        let context_required = || {
            (
                StatusCode::FORBIDDEN,
                "principal_context_required",
                "Open Assistant from your Home to use this workspace.".to_owned(),
            )
        };
        let (dir, id) = data_dir.zip(principal).ok_or_else(context_required)?;
        let auth_dir = home_launch_auth_data_dir(dir);
        // A trusted sign-in store alone does not make this a managed child.
        // Match both the launch role and the actual gateway-owned directory.
        #[cfg(unix)]
        let dir = if crate::host_lock::is_subordinate_managed_runtime()
            && dir == crate::runtime_control::managed_home_child_data_dir(&auth_dir)
        {
            let parent = auth_dir.canonicalize().map_err(|_| context_required())?;
            if dir.canonicalize().map_err(|_| context_required())?
                != crate::runtime_control::managed_home_child_data_dir(&parent)
            {
                return Err(context_required());
            }
            auth_dir.as_path()
        } else {
            dir
        };
        let root =
            ResolvedPrincipalRoot::resolve(dir, &auth_dir, id).map_err(|_| context_required())?;
        let unavailable = if put.is_some() {
            "Assistant cannot save the workspace. Keep your draft and try again."
        } else {
            "Assistant cannot read the saved workspace."
        };
        let result = if let Some(body) = put {
            let request: PutRequest = serde_json::from_value(body).map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid_workspace",
                    "Check the workspace fields and revision.".to_owned(),
                )
            })?;
            validate_document(&request.schema, &request.document)
                .map_err(|e| (StatusCode::BAD_REQUEST, "invalid_workspace", e.to_string()))?;
            save(dir, &root, request)
        } else {
            read(dir, &root)
        };
        result.map_err(|error| {
            if let Some(held) = error
                .chain()
                .find(|cause| cause.is::<crate::auth::ProtectedRecordKeptElsewhere>())
            {
                (
                    StatusCode::FORBIDDEN,
                    "protected_record_kept_elsewhere",
                    held.to_string(),
                )
            } else if let Some(code) = migration_code(&error) {
                let message = if code == SOURCE_CONFLICT {
                    "The original conversations changed. Reload them before saving."
                } else {
                    "The saved workspace changed. Keep your draft and reload before saving."
                };
                (StatusCode::CONFLICT, code, message.to_owned())
            } else if error.to_string() == TOO_LARGE {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid_workspace",
                    TOO_LARGE.to_owned(),
                )
            } else {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "workspace_unavailable",
                    unavailable.to_owned(),
                )
            }
        })
    }
}

fn object_location(
    data_dir: &Path,
    context: &ResolvedPrincipalRoot,
    relative: &str,
) -> anyhow::Result<(String, PathBuf)> {
    let root = context.localhost_root();
    let uri = format!("{root}/{relative}");
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow::anyhow!("invalid Assistant workspace object root"))?;
    Ok((uri, path))
}

fn optional_object(
    data_dir: &Path,
    context: &ResolvedPrincipalRoot,
    relative: &str,
    max_bytes: usize,
) -> anyhow::Result<Option<Vec<u8>>> {
    let (uri, path) = object_location(data_dir, context, relative)?;
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let bytes = crate::auth::read_principal_root_object_resolved(data_dir, context, &uri, &path)?;
    anyhow::ensure!(
        bytes.len() <= max_bytes,
        "Assistant workspace source exceeds its byte limit"
    );
    Ok(Some(bytes))
}

fn load(
    data_dir: &Path,
    context: &ResolvedPrincipalRoot,
) -> anyhow::Result<Option<StoredWorkspace>> {
    let Some(bytes) = optional_object(data_dir, context, RELATIVE_PATH, MAX_BYTES)? else {
        return Ok(None);
    };
    let stored: StoredWorkspace = serde_json::from_slice(&bytes)?;
    validate_document(&stored.schema, &stored.document)?;
    anyhow::ensure!(
        stored.revision > 0,
        "invalid adopted Assistant workspace revision"
    );
    validate_legacy(&stored.legacy)?;
    anyhow::ensure!(
        migration_revision(&stored.legacy)? == stored.migration_revision,
        "Assistant workspace migration identity mismatch"
    );
    Ok(Some(stored))
}

// Called while holding mutation_guard, also held by all legacy write seams.
pub(super) fn ensure_legacy_writable(
    data_dir: &Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    lock_legacy_workspace(data_dir)?;
    if load(data_dir, context.root())?.is_some() {
        anyhow::bail!(MIGRATED);
    }
    Ok(())
}

pub(super) fn legacy_home_agent(
    data_dir: &Path,
    context: &ResolvedPrincipalRoot,
) -> anyhow::Result<Option<Value>> {
    let Some(bytes) = optional_object(
        data_dir,
        context,
        ".AppData/ElastOS/Home/browser-state.json",
        HOME_BROWSER_STATE_MAX_BYTES,
    )?
    else {
        return Ok(None);
    };
    // Read the source before Home's window sanitizer. Empty/retired windows
    // do not make a legacy conversation disappear.
    let raw: Value = serde_json::from_slice(&bytes)?;
    let state: HomeBrowserStateSummary = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        state.schema == HOME_BROWSER_STATE_SCHEMA
            && state.principal_id == context.principal_id()
            && state.localhost_root == context.localhost_root(),
        "invalid legacy Home workspace identity"
    );
    if let Some(session) = raw.get("session").filter(|value| !value.is_null()) {
        anyhow::ensure!(session.is_object(), "invalid legacy Home session");
        if let Some(agent) = session.get("agent") {
            anyhow::ensure!(
                agent.is_object() || agent.is_null(),
                "invalid legacy Home Agent document"
            );
            return Ok(Some(agent.clone()));
        }
    }
    Ok(None)
}

fn capture_legacy(data_dir: &Path, context: &ResolvedPrincipalRoot) -> anyhow::Result<Value> {
    let assistant = optional_object(
        data_dir,
        context,
        ".AppData/ElastOS/Assistant/workspace.json",
        gateway_assistant::ASSISTANT_WORKSPACE_MAX_BYTES,
    )?
    .map(|bytes| gateway_assistant::validate_legacy_workspace_bytes(&bytes))
    .transpose()?;
    let home_agent = optional_object(
        data_dir,
        context,
        ".AppData/ElastOS/HomeAgent/workspace.json",
        gateway_home_agent::HOME_AGENT_WORKSPACE_MAX_BYTES,
    )?
    .map(|bytes| gateway_home_agent::validate_legacy_workspace_bytes(&bytes))
    .transpose()?;
    Ok(
        serde_json::json!({ "assistant": assistant, "homeAgent": home_agent, "homeSessionAgent": legacy_home_agent(data_dir, context)? }),
    )
}

fn validate_legacy(legacy: &Value) -> anyhow::Result<()> {
    let object = legacy
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("invalid retained Assistant sources"))?;
    anyhow::ensure!(
        object.len() == 3
            && ["assistant", "homeAgent", "homeSessionAgent"]
                .iter()
                .all(|key| object.contains_key(*key)),
        "invalid retained Assistant source keys"
    );
    anyhow::ensure!(
        json_depth(legacy) <= MAX_DEPTH,
        "retained Assistant sources exceed depth limit"
    );
    Ok(())
}

fn migration_revision(legacy: &Value) -> anyhow::Result<String> {
    Ok(format!(
        "sha256:{}",
        hex::encode(Sha256::digest(serde_json::to_vec(legacy)?))
    ))
}

fn response(stored: &StoredWorkspace) -> Value {
    serde_json::json!({ "schema": stored.schema, "revision": stored.revision, "document": stored.document })
}

fn read(data_dir: &Path, context: &ResolvedPrincipalRoot) -> anyhow::Result<Value> {
    let _guard = workspace_guard(data_dir)?;
    if let Some(stored) = load(data_dir, context)? {
        return Ok(response(&stored));
    }
    let legacy = capture_legacy(data_dir, context)?;
    validate_legacy(&legacy)?;
    Ok(
        serde_json::json!({ "schema": SCHEMA, "revision": 0, "document": {}, "migration_revision": migration_revision(&legacy)?, "legacy": legacy }),
    )
}

fn save(
    data_dir: &Path,
    context: &ResolvedPrincipalRoot,
    request: PutRequest,
) -> anyhow::Result<Value> {
    let _guard = workspace_guard(data_dir)?;
    let current = load(data_dir, context)?;
    let revision = current.as_ref().map(|stored| stored.revision).unwrap_or(0);
    if revision != request.if_revision {
        anyhow::bail!(CONFLICT);
    }
    let (legacy, source_revision) = if let Some(current) = current {
        (current.legacy, current.migration_revision)
    } else {
        let legacy = capture_legacy(data_dir, context)?;
        let source_revision = migration_revision(&legacy)?;
        if request.migration_revision.as_deref() != Some(source_revision.as_str()) {
            anyhow::bail!(SOURCE_CONFLICT);
        }
        (legacy, source_revision)
    };
    validate_legacy(&legacy)?;
    let stored = StoredWorkspace {
        schema: request.schema,
        revision: revision
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("Assistant workspace revision overflow"))?,
        document: request.document,
        legacy,
        migration_revision: source_revision,
    };
    let bytes = serde_json::to_vec_pretty(&stored)?;
    // The limit is on the whole record, retained sources included.
    anyhow::ensure!(bytes.len() <= MAX_BYTES, TOO_LARGE);
    let (uri, path) = object_location(data_dir, context, RELATIVE_PATH)?;
    crate::auth::write_protected_principal_root_object_resolved(
        data_dir, context, &uri, &path, &bytes,
    )?;
    Ok(response(&stored))
}

fn validate_document(schema: &str, document: &Value) -> anyhow::Result<()> {
    anyhow::ensure!(
        schema == SCHEMA,
        "Assistant workspace schema must be {SCHEMA}"
    );
    anyhow::ensure!(
        document.is_object(),
        "Assistant workspace document must be an object"
    );
    anyhow::ensure!(
        json_depth(document) <= MAX_DEPTH,
        "Assistant workspace document exceeds depth limit"
    );
    Ok(())
}

fn json_depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(json_depth).max().unwrap_or(0),
        Value::Object(fields) => 1 + fields.values().map(json_depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Window/session saves remain available. They preserve the legacy Agent field
/// verbatim; after adoption, an old Agent writer gets an explicit conflict.
pub(super) fn preserve_legacy_home_agent(
    data_dir: &Path,
    context: &HomeLaunchTokenContext,
    input: &mut HomeBrowserStateUpdate,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    lock_legacy_workspace(data_dir)?;
    let existing = legacy_home_agent(data_dir, context.root())?;
    let adopted = load(data_dir, context.root())?.is_some();
    let Some(session) = input.session.as_mut() else {
        return Ok(());
    };
    anyhow::ensure!(
        session.as_ref().is_none_or(Value::is_object),
        "Home session must be an object or null while retaining Agent history"
    );
    if let Some(proposed) = session.as_ref().and_then(|value| value.get("agent")) {
        if adopted && Some(proposed) != existing.as_ref() {
            anyhow::bail!(MIGRATED);
        }
    }
    if let Some(agent) = existing {
        if session.is_none() {
            *session = Some(serde_json::json!({ "windows": [] }));
        }
        if let Some(object) = session.as_mut().and_then(Value::as_object_mut) {
            object.entry("agent").or_insert(agent);
        }
    }
    Ok(())
}

#[cfg(test)]
mod r3_tests {
    #[cfg(unix)]
    use super::super::r3_stored_root_tests::{
        fixture, seed, verified_parent_device_context, AGENT_ID, AGENT_ROOT, NEEDS_PROTECTION,
    };
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    #[test]
    fn agent_location_uses_stored_root() {
        let (dir, context) = fixture(true);
        let (uri, path) = object_location(dir.path(), context.root(), RELATIVE_PATH).unwrap();
        assert_eq!(
            uri,
            format!("{AGENT_ROOT}/.AppData/ElastOS/Assistant/workspace-v2.json"),
            "R3 v2 location uses UsersAI"
        );
        assert_eq!(
            path,
            dir.path().join(format!(
                "{}/.AppData/ElastOS/Assistant/workspace-v2.json",
                AGENT_ROOT.strip_prefix("localhost://").unwrap()
            ))
        );
    }
    #[cfg(unix)]
    #[test]
    fn agent_optional_read_uses_stored_root() {
        let (dir, context) = fixture(true);
        seed(
            dir.path(),
            ".AppData/ElastOS/Assistant/workspace-v2.json",
            b"agent bytes",
        );
        let result = optional_object(dir.path(), context.root(), RELATIVE_PATH, MAX_BYTES)
            .map_err(|err| err.to_string());
        assert_eq!(
            result,
            Ok(Some(b"agent bytes".to_vec())),
            "R3 v2 read uses UsersAI"
        );
    }
    #[cfg(unix)]
    #[test]
    fn agent_legacy_identity_uses_stored_root() {
        let (dir, context) = fixture(true);
        let browser_state = format!(
            r#"{{
            "schema":"elastos.home.browser-state/v1", "principal_id":"{AGENT_ID}",
            "localhost_root":"{AGENT_ROOT}",
            "session":{{"windows":[],"agent":{{"draft":"legacy agent"}}}},
            "layout":null,"recent_targets":[]
        }}"#
        );
        seed(
            dir.path(),
            ".AppData/ElastOS/Home/browser-state.json",
            browser_state.as_bytes(),
        );
        let result = legacy_home_agent(dir.path(), context.root()).map_err(|err| err.to_string());
        assert_eq!(
            result,
            Ok(Some(serde_json::json!({"draft":"legacy agent"}))),
            "R3 v2 legacy identity uses UsersAI"
        );
    }
    #[cfg(unix)]
    #[test]
    fn agent_write_uses_stored_root() {
        let (dir, context) = fixture(true);
        let initial = read(dir.path(), context.root()).unwrap();
        let request = PutRequest {
            schema: "elastos.assistant.workspace/v2".into(),
            if_revision: 0,
            document: serde_json::json!({"draft":"agent draft"}),
            migration_revision: Some(initial["migration_revision"].as_str().unwrap().into()),
        };
        let result = save(dir.path(), context.root(), request);
        let writes = crate::auth::principal_object_io::writes(dir.path());
        assert!(
            writes.iter().any(|path| path.ends_with(
                "UsersAI/ba287e12925d9408db0f24e3/.AppData/ElastOS/Assistant/workspace-v2.json"
            )),
            "R3 v2 write records the stored-root object: {writes:?}"
        );
        assert_eq!(
            result.unwrap_err().to_string(),
            NEEDS_PROTECTION,
            "R3 v2 write reaches UsersAI protection gate"
        );
    }
    #[cfg(unix)]
    #[test]
    fn human_keeps_workspace_round_trip() {
        let (dir, context) = fixture(false);
        let initial = read(dir.path(), context.root()).unwrap();
        assert_eq!(initial["revision"], 0);
        let request = PutRequest {
            schema: "elastos.assistant.workspace/v2".into(),
            if_revision: 0,
            document: serde_json::json!({"draft":"human draft"}),
            migration_revision: Some(initial["migration_revision"].as_str().unwrap().into()),
        };
        let saved = save(dir.path(), context.root(), request).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"schema":"elastos.assistant.workspace/v2",
            "revision":1, "document":{"draft":"human draft"}})
        );
        assert_eq!(read(dir.path(), context.root()).unwrap(), saved);
    }

    #[cfg(unix)]
    #[test]
    fn parent_signed_workspace_reads_parent_root_and_keeps_protection_gate() {
        let dir = tempfile::tempdir().unwrap();
        let (context, parent_root, child_root, token) =
            verified_parent_device_context(dir.path(), "assistant");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let route_error =
            require_home_launch_token_context(dir.path(), &headers, "assistant").unwrap_err();
        assert!(
            route_error.to_string().contains("Signer DID mismatch"),
            "{route_error}"
        );
        let (uri, path) = object_location(dir.path(), context.root(), RELATIVE_PATH).unwrap();
        assert_eq!(uri, format!("{parent_root}/{RELATIVE_PATH}"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let legacy = serde_json::json!({
            "assistant": null, "homeAgent": null, "homeSessionAgent": null
        });
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "schema": SCHEMA, "revision": 7, "document": {"draft": "parent"},
                "migration_revision": migration_revision(&legacy).unwrap(), "legacy": legacy
            }))
            .unwrap(),
        )
        .unwrap();
        let child_uri = format!("{child_root}/{RELATIVE_PATH}");
        let child_path =
            elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &child_uri).unwrap();
        std::fs::create_dir_all(child_path.parent().unwrap()).unwrap();
        let decoy_legacy = serde_json::json!({
            "assistant": null, "homeAgent": null, "homeSessionAgent": null
        });
        std::fs::write(&child_path, serde_json::to_vec(&serde_json::json!({
            "schema": SCHEMA, "revision": 99, "document": {"draft": "child decoy"},
            "migration_revision": migration_revision(&decoy_legacy).unwrap(), "legacy": decoy_legacy
        })).unwrap()).unwrap();
        assert_eq!(
            read(dir.path(), context.root())
                .map(|value| value["revision"].clone())
                .map_err(|error| error.to_string()),
            Ok(serde_json::json!(7))
        );
        let request = PutRequest {
            schema: SCHEMA.into(),
            if_revision: 7,
            document: serde_json::json!({"draft":"replacement"}),
            migration_revision: None,
        };
        assert_eq!(
            save(dir.path(), context.root(), request)
                .unwrap_err()
                .to_string(),
            NEEDS_PROTECTION
        );
        assert!(!crate::auth::principal_object_io::reads(dir.path()).contains(&child_path));
        std::fs::remove_file(&child_path).unwrap();
        assert!(std::fs::read(&path)
            .unwrap()
            .windows(6)
            .any(|bytes| bytes == b"parent"));
        std::fs::remove_file(&path).unwrap();
        crate::auth::create_owner_only_dir_all(dir.path(), path.parent().unwrap()).unwrap();
        crate::auth::store_test_principal_root_protection_for(
            dir.path(),
            context.principal_id(),
            &parent_root,
        );
        let initial = read(dir.path(), context.root()).unwrap();
        let request = PutRequest {
            schema: SCHEMA.into(),
            if_revision: 0,
            document: serde_json::json!({"draft":"protected parent"}),
            migration_revision: Some(initial["migration_revision"].as_str().unwrap().into()),
        };
        let saved = save(dir.path(), context.root(), request);
        assert!(saved.is_ok(), "parent workspace save: {saved:?}");
        assert_eq!(read(dir.path(), context.root()).unwrap()["revision"], 1);
        assert!(!child_path.exists());
        assert!(!crate::auth::principal_object_io::writes(dir.path()).contains(&child_path));
    }
}

/// R8d evidence row: the v2 Assistant workspace save through a child Runtime.
#[cfg(test)]
mod r8d_rows {
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use crate::api::gateway::gateway_tests::r8d_passkey_rows::{passkey_person, KEPT_ELSEWHERE};

    /// Entry: the v2 workspace PUT route with the current migration identity.
    /// The person's record is kept on the parent and the child holds no
    /// protection for their root, so the save answers 403 with the bare
    /// refusal text and writes nothing.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn r8d_child_assistant_workspace_v2_save_is_refused_for_the_passkey_person() {
        let person = passkey_person("assistant");
        let read = get(
            State(person.child_state()),
            person.route_headers("assistant"),
        )
        .await;
        assert_eq!(read.status(), StatusCode::OK);
        let body = axum::body::to_bytes(read.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let migration_revision = value["migration_revision"]
            .as_str()
            .expect("the read names the migration identity")
            .to_string();
        let request: PutRequest = serde_json::from_value(serde_json::json!({
            "schema": "elastos.assistant.workspace/v2",
            "if_revision": 0,
            "document": {},
            "migration_revision": migration_revision,
        }))
        .unwrap();
        let answer = put(
            State(person.child_state()),
            person.route_headers("assistant"),
            Query(PutOptions::default()),
            Json(request),
        )
        .await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&body), KEPT_ELSEWHERE);
        person.assert_child_holds_only(&[]);
    }
}
