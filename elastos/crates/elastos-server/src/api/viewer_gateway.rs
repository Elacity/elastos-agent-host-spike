use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_runtime::auth::RuntimeAuditEventV1;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::gateway::{
    content_type, gateway_attach_runtime_token, issue_home_projection_launch_token_with_context,
    issue_launch_page_token, load_live_runtime_coords, require_home_page_or_cli_launch_context,
    require_home_projection_launch_token_context, require_home_viewer_launch_token_context,
    require_launch_bound_token, revision_in_tab, viewer_object_shell_description,
    viewer_object_shell_title, GatewayState, HomeLaunchTokenContext,
};

#[derive(Debug, Serialize)]
struct ViewerLibraryResponse {
    items: Vec<ViewerLibraryItem>,
}

#[derive(Debug, Serialize)]
struct ViewerLibraryItem {
    capsule: String,
    title: String,
    description: String,
    entrypoint: String,
}

#[derive(Debug, Deserialize)]
pub struct ViewerLibraryObjectQuery {
    uri: String,
    #[serde(default)]
    raw: bool,
    #[serde(default)]
    stat_only: bool,
}

pub async fn viewer_library_summary(
    State(state): State<GatewayState>,
    Path(viewer): Path<String>,
    headers: HeaderMap,
) -> Response {
    let viewer = match clean_capsule_ref(&viewer, "viewer") {
        Ok(viewer) => viewer,
        Err(err) => return viewer_error_response(err),
    };
    if !super::browser_capsules::is_viewer_capsule(&state.data_dir, &viewer) {
        return (StatusCode::NOT_FOUND, "viewer capsule not found").into_response();
    }
    let (selected_resource, _context) =
        match require_viewer_library_launch_context(&state.data_dir, &headers, &viewer) {
            Ok(required) => required,
            Err(err) => return viewer_error_response(err),
        };

    Json(ViewerLibraryResponse {
        items: super::browser_capsules::list_viewer_bound_capsules(&state.data_dir, &viewer)
            .into_iter()
            .filter(|capsule| selected_resource == viewer || capsule.name == selected_resource)
            .map(|capsule| ViewerLibraryItem {
                title: viewer_object_shell_title(&capsule.name, capsule.description.as_deref()),
                description: viewer_object_shell_description(
                    &capsule.viewer,
                    capsule.description.as_deref(),
                ),
                entrypoint: capsule.entrypoint,
                capsule: capsule.name,
            })
            .collect(),
    })
    .into_response()
}

pub async fn viewer_content(
    State(state): State<GatewayState>,
    Path((viewer, capsule)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let viewer = match clean_capsule_ref(&viewer, "viewer") {
        Ok(viewer) => viewer,
        Err(err) => return viewer_error_response(err),
    };
    let capsule = match clean_capsule_ref(&capsule, "capsule") {
        Ok(capsule) => capsule,
        Err(err) => return viewer_error_response(err),
    };
    if !super::browser_capsules::is_viewer_capsule(&state.data_dir, &viewer) {
        return (StatusCode::NOT_FOUND, "viewer capsule not found").into_response();
    }
    if let Err(err) =
        require_viewer_bound_launch_token_context(&state.data_dir, &headers, &viewer, &capsule)
    {
        return viewer_error_response(err);
    }

    let Some(capsule) =
        super::browser_capsules::resolve_viewer_bound_capsule(&state.data_dir, &capsule, &viewer)
    else {
        return (StatusCode::NOT_FOUND, "viewer content capsule not found").into_response();
    };
    let bytes = match read_bound_content(&state.data_dir, &capsule).await {
        Ok(bytes) => bytes,
        Err(refusal) => return (StatusCode::NOT_FOUND, refusal).into_response(),
    };
    (
        StatusCode::OK,
        [
            ("content-type", content_type(&capsule.entrypoint)),
            ("cache-control", "no-store"),
        ],
        bytes,
    )
        .into_response()
}

/// The bytes of an installed content package, for a page and for a sealed app.
/// The same gate as for a browser page. A refusal has no bytes of the package,
/// and no words except when it is not installed.
pub(crate) async fn read_bound_content(
    data_dir: &FsPath,
    capsule: &super::browser_capsules::ViewerBoundCapsule,
) -> Result<Vec<u8>, &'static str> {
    let folder = super::capsule_inventory::installed_active_capsule_dir(data_dir, &capsule.name)
        .ok_or("viewer content file not found")?;
    let admission = crate::setup::admit_browser_capsule_folder(data_dir, &capsule.name)
        .await
        .map_err(|_| "")?;
    let asset_path = tokio::fs::canonicalize(folder.join(&capsule.entrypoint))
        .await
        .map_err(|_| "")?;
    admission.read_asset(asset_path).await.map_err(|_| "")
}

pub async fn viewer_library_object_get(
    State(state): State<GatewayState>,
    Path(viewer): Path<String>,
    Query(query): Query<ViewerLibraryObjectQuery>,
    headers: HeaderMap,
) -> Response {
    let viewer = match clean_capsule_ref(&viewer, "viewer") {
        Ok(viewer) => viewer,
        Err(err) => return viewer_error_response(err),
    };
    let context = match require_library_object_viewer_context(&state.data_dir, &headers, &viewer) {
        Ok(context) => context,
        Err(err) => return viewer_error_response(err),
    };
    if query.raw {
        if query.stat_only {
            return (
                StatusCode::BAD_REQUEST,
                "raw viewer reads cannot include metadata options",
            )
                .into_response();
        }
        return match read_viewer_library_object_bytes(&state, &context, &viewer, &query.uri).await {
            Ok(bytes) => (
                StatusCode::OK,
                [
                    ("content-type", "application/octet-stream"),
                    ("cache-control", "no-store"),
                ],
                bytes,
            )
                .into_response(),
            Err(err) => viewer_error_response(err),
        };
    }
    match viewer_library_object(&state, &context, &viewer, &query.uri, query.stat_only).await {
        Ok(response) => Json(response).into_response(),
        Err(err) => viewer_error_response(err),
    }
}

pub async fn viewer_storage_get(
    State(state): State<GatewayState>,
    Path((viewer, capsule, scope, name)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let target =
        match viewer_storage_target(&state.data_dir, &headers, &viewer, &capsule, &scope, &name) {
            Ok(target) => target,
            Err(err) => return viewer_error_response(err),
        };
    if let Err(response) = admit_bound_content_capsule(&state.data_dir, &viewer, &capsule).await {
        return response;
    }
    match std::fs::symlink_metadata(&target.path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (StatusCode::NOT_FOUND, "viewer storage file not found").into_response();
        }
        Ok(metadata) if metadata.is_file() => {}
        _ => return (StatusCode::BAD_REQUEST, "viewer storage file unavailable").into_response(),
    }
    match viewer_storage_read(&state.data_dir, &target) {
        Ok(bytes) => {
            let revision = crate::auth::principal_root_object_revision(
                &target.principal_id,
                &target.object_uri,
                &bytes,
            );
            (
                StatusCode::OK,
                [
                    ("content-type", "application/octet-stream"),
                    ("cache-control", "no-store"),
                    ("etag", revision.as_str()),
                    ("access-control-expose-headers", "ETag"),
                ],
                bytes,
            )
                .into_response()
        }
        Err(err) => viewer_error_response(err),
    }
}

pub async fn viewer_storage_put(
    State(state): State<GatewayState>,
    Path((viewer, capsule, scope, name)): Path<(String, String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let target =
        match viewer_storage_target(&state.data_dir, &headers, &viewer, &capsule, &scope, &name) {
            Ok(target) => target,
            Err(err) => return viewer_error_response(err),
        };
    if let Err(response) = admit_bound_content_capsule(&state.data_dir, &viewer, &capsule).await {
        return response;
    }
    let precondition = match viewer_storage_precondition(&headers) {
        Ok(precondition) => precondition,
        Err(status) => {
            return (
                status,
                "viewer storage requires one valid save precondition",
            )
                .into_response()
        }
    };
    match viewer_storage_write(&state.data_dir, &target, body.as_ref(), precondition) {
        Ok(()) => {
            let revision = crate::auth::principal_root_object_revision(
                &target.principal_id,
                &target.object_uri,
                body.as_ref(),
            );
            (
                StatusCode::NO_CONTENT,
                [
                    ("etag", revision.as_str()),
                    ("cache-control", "no-store"),
                    ("access-control-expose-headers", "ETag"),
                ],
            )
                .into_response()
        }
        Err(err) if err.is::<crate::auth::PrincipalRootObjectWriteConflict>() => (
            StatusCode::PRECONDITION_FAILED,
            "saved data changed in another window",
        )
            .into_response(),
        Err(err) => viewer_error_response(err),
    }
}

fn viewer_storage_precondition(
    headers: &HeaderMap,
) -> Result<crate::auth::PrincipalRootObjectPrecondition<'_>, StatusCode> {
    use crate::auth::PrincipalRootObjectPrecondition;
    let matching = headers.get_all("if-match").iter().collect::<Vec<_>>();
    let absent = headers.get_all("if-none-match").iter().collect::<Vec<_>>();
    match (matching.as_slice(), absent.as_slice()) {
        ([], []) => Err(StatusCode::PRECONDITION_REQUIRED),
        ([], [value]) if value.as_bytes() == b"*" => Ok(PrincipalRootObjectPrecondition::Absent),
        ([value], []) => {
            let value = value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
            if value.len() != 66
                || !value.starts_with('"')
                || !value.ends_with('"')
                || !value.as_bytes()[1..65]
                    .iter()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            Ok(PrincipalRootObjectPrecondition::Revision(value))
        }
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

async fn viewer_library_object(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    uri: &str,
    stat_only: bool,
) -> anyhow::Result<Value> {
    let stat =
        viewer_object_provider_request(state, context, viewer, "stat", json!({ "uri": uri }))
            .await?;
    ensure_viewer_can_view_library_object(&stat, viewer)?;
    if !stat_only {
        anyhow::bail!("viewer supports Library object metadata only");
    }
    Ok(stat)
}

async fn viewer_object_provider_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    op: &str,
    request: Value,
) -> anyhow::Result<Value> {
    let registry = state
        .provider_registry
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("object provider unavailable"))?;
    viewer_object_request(&state.data_dir, registry, context, viewer, op, request).await
}

/// One question of a viewer to Library, for the person who opened it. It is on
/// record before it is asked, and so is how it ended.
pub(super) async fn viewer_object_request(
    data_dir: &FsPath,
    registry: &Arc<elastos_runtime::provider::ProviderRegistry>,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    op: &str,
    mut request: Value,
) -> anyhow::Result<Value> {
    request["op"] = Value::String(op.to_string());
    request["principal_id"] = Value::String(context.principal_id().to_string());
    let request_id = format!("viewer-library:{op}:{}", crate::auth::now_ts());
    append_viewer_library_audit(
        data_dir,
        context,
        viewer,
        &request_id,
        "library.viewer.requested",
        "requested",
        &format!("Viewer requested Library object operation {op}"),
    )?;
    let answer = crate::library::handle_object_provider_runtime_request(
        data_dir,
        Arc::clone(registry),
        &request,
    );
    let person = Some(context.principal_id());
    let response = crate::built_webspaces::asked_by(person, None, answer).await;
    let completed = response.get("status").and_then(Value::as_str) == Some("ok");
    if completed && matches!(op, "write" | "archive_extract_entries") {
        crate::library::library_event_notifier().notify_waiters();
    }
    append_viewer_library_audit(
        data_dir,
        context,
        viewer,
        &request_id,
        if completed {
            "library.viewer.completed"
        } else {
            "library.viewer.failed"
        },
        if completed { "completed" } else { "failed" },
        &format!(
            "Viewer {} Library object operation {op}",
            if completed { "completed" } else { "failed" }
        ),
    )?;
    Ok(response)
}

pub(super) async fn read_viewer_library_object_bytes(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    uri: &str,
) -> anyhow::Result<Vec<u8>> {
    let stat =
        viewer_object_provider_request(state, context, viewer, "stat", json!({ "uri": uri }))
            .await?;
    ensure_viewer_can_view_library_object(&stat, viewer)?;
    let response =
        viewer_object_provider_request(state, context, viewer, "read", json!({ "uri": uri }))
            .await?;
    if response.get("status").and_then(Value::as_str) == Some("error") {
        anyhow::bail!(
            "Library object read failed: {}",
            response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown object provider error")
        );
    }
    let encoded = response
        .get("data")
        .and_then(|data| data.get("data"))
        .or_else(|| response.get("data"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("Library object read returned no bytes"))?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| anyhow::anyhow!("Library object read returned invalid base64"))
}

/// Library's record of a file that this person has and that Viewer opens.
pub(super) async fn opened_library_file(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    uri: &str,
) -> anyhow::Result<Value> {
    let viewer = crate::file_viewer::FILE_VIEWER_APP;
    let mut stat =
        viewer_object_provider_request(state, context, viewer, "stat", json!({ "uri": uri }))
            .await?;
    ensure_viewer_can_view_library_object(&stat, viewer)?;
    let object = stat["data"]["object"].take();
    if object["uri"] != uri || object["kind"] != "file" || !object["blocked_reason"].is_null() {
        anyhow::bail!("library object not found");
    }
    Ok(object)
}

/// The file a launch of Viewer was opened for, and who opened it. The grant
/// names the file, so a request has no place for a name.
fn require_opened_file(
    data_dir: &FsPath,
    headers: &HeaderMap,
    viewer: &str,
) -> anyhow::Result<(String, HomeLaunchTokenContext)> {
    let viewer = clean_capsule_ref(viewer, "viewer")?;
    if viewer != crate::file_viewer::FILE_VIEWER_APP
        || !super::browser_capsules::is_viewer_capsule(data_dir, &viewer)
    {
        anyhow::bail!("viewer capsule not found");
    }
    let (uri, context) = require_home_viewer_launch_token_context(data_dir, headers, &viewer)?;
    if !crate::file_viewer::may_be_opened(&uri) {
        anyhow::bail!("this launch opened no file: not found");
    }
    Ok((uri, context))
}

/// `GET /api/viewers/file-viewer/opened-file`: what a page shows about the
/// file before it has the file.
pub async fn viewer_opened_file(
    State(state): State<GatewayState>,
    Path(viewer): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (uri, context) = match require_opened_file(&state.data_dir, &headers, &viewer) {
        Ok(opened) => opened,
        Err(err) => return viewer_error_response(err),
    };
    let pinned = revision_in_tab(&state.data_dir, &headers);
    match opened_version(&state, &context, &uri, pinned.as_deref()).await {
        Ok(object) => (
            [("cache-control", "no-store")],
            Json(json!({
                "name": object["name"],
                "size": object["size"],
                "media_type": object["mime"],
                "modified_at": object["modified_at"],
            })),
        )
            .into_response(),
        Err(err) => viewer_error_response(err),
    }
}

/// `GET /api/viewers/file-viewer/opened-file/content`: the bytes of that file.
pub async fn viewer_opened_file_content(
    State(state): State<GatewayState>,
    Path(viewer): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (uri, context) = match require_opened_file(&state.data_dir, &headers, &viewer) {
        Ok(opened) => opened,
        Err(err) => return viewer_error_response(err),
    };
    let pinned = revision_in_tab(&state.data_dir, &headers);
    match read_opened_file(&state, &context, &uri, pinned.as_deref()).await {
        Ok(bytes) => (
            [
                ("content-type", "application/octet-stream"),
                ("cache-control", "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(err) => viewer_error_response(err),
    }
}

/// The same bytes that Library's own download gives this person. The question
/// and how it ended are on record, as for every other question of a viewer.
async fn read_opened_file(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    uri: &str,
    pinned: Option<&str>,
) -> anyhow::Result<Vec<u8>> {
    let viewer = crate::file_viewer::FILE_VIEWER_APP;
    opened_version(state, context, uri, pinned).await?;
    let registry = state
        .provider_registry
        .clone()
        .ok_or_else(|| anyhow::anyhow!("object provider unavailable"))?;
    let request_id = format!("viewer-library:content:{}", crate::auth::now_ts());
    let record = |event: &str, result: &str| {
        append_viewer_library_audit(
            &state.data_dir,
            context,
            viewer,
            &request_id,
            &format!("library.viewer.{event}"),
            result,
            "Viewer read the file that was opened with it",
        )
    };
    record("requested", "requested")?;
    let read = crate::library::handle_library_download_bytes_runtime(
        &state.data_dir,
        registry,
        context.principal_id(),
        uri,
        crate::library::LibraryArchiveFormat::Zip,
    )
    .await;
    if read.is_ok() {
        record("completed", "completed")?;
    } else {
        record("failed", "failed")?;
    }
    let bytes = read?.bytes;
    // It can change while it is read.
    if pinned.is_some() {
        opened_version(state, context, uri, pinned).await?;
    }
    Ok(bytes)
}

const CHANGED: &str = "this file has changed since it was opened";

/// The file as the person opened it. A tab stays open for long, and never shows
/// another version under the same name without saying so.
async fn opened_version(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    uri: &str,
    pinned: Option<&str>,
) -> anyhow::Result<Value> {
    let object = opened_library_file(state, context, uri).await?;
    if pinned.is_some_and(|pinned| object["revision"] != pinned) {
        anyhow::bail!(CHANGED);
    }
    Ok(object)
}

/// Whether the file that this tab of Viewer opened is there, and the same.
pub(super) async fn opened_file_is_there(state: &GatewayState, headers: &HeaderMap) -> StatusCode {
    let viewer = crate::file_viewer::FILE_VIEWER_APP;
    let there = async {
        let (uri, context) = require_opened_file(&state.data_dir, headers, viewer)?;
        let pinned = revision_in_tab(&state.data_dir, headers);
        opened_version(state, &context, &uri, pinned.as_deref()).await
    };
    match there.await {
        Ok(_) => StatusCode::OK,
        Err(error) => viewer_error_response(error).status(),
    }
}

fn ensure_viewer_can_view_library_object(response: &Value, viewer_id: &str) -> anyhow::Result<()> {
    let object = response
        .get("data")
        .and_then(|data| data.get("object"))
        .ok_or_else(|| anyhow::anyhow!("library object not found"))?;
    let can_view = object
        .get("viewers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|viewer| viewer.get("id").and_then(Value::as_str) == Some(viewer_id));
    if !can_view {
        anyhow::bail!("Library object is not viewable by {viewer_id}");
    }
    Ok(())
}

fn require_library_object_viewer_context(
    data_dir: &FsPath,
    headers: &HeaderMap,
    viewer: &str,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let viewer = clean_capsule_ref(viewer, "viewer")?;
    if !super::browser_capsules::is_viewer_capsule(data_dir, &viewer) {
        anyhow::bail!("viewer capsule not found");
    }
    require_viewer_library_launch_context(data_dir, headers, &viewer).map(|(_, context)| context)
}

fn append_viewer_library_audit(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    request_id: &str,
    event_type: &str,
    result: &str,
    reason: &str,
) -> anyhow::Result<()> {
    let now = crate::auth::now_ts();
    crate::auth::append_audit_event(
        data_dir,
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:{event_type}:{request_id}:{now}"),
            event_type: event_type.to_string(),
            principal_id: Some(context.principal_id().to_string()),
            proof_binding_id: context.proof_binding_id().map(ToString::to_string),
            session_id: Some(context.session_id().to_string()),
            challenge_id: Some(request_id.to_string()),
            capsule_id: Some(viewer.to_string()),
            result: result.to_string(),
            reason: reason.to_string(),
            occurred_at: now,
            signer_did: None,
            signature: None,
        },
    )
}

struct ViewerStorageTarget {
    path: PathBuf,
    principal_id: String,
    root: crate::auth::ResolvedPrincipalRoot,
    object_uri: String,
}

fn viewer_storage_read(data_dir: &FsPath, target: &ViewerStorageTarget) -> anyhow::Result<Vec<u8>> {
    crate::auth::read_principal_root_object_resolved(
        data_dir,
        &target.root,
        &target.object_uri,
        &target.path,
    )
}

fn viewer_storage_write(
    data_dir: &FsPath,
    target: &ViewerStorageTarget,
    bytes: &[u8],
    precondition: crate::auth::PrincipalRootObjectPrecondition<'_>,
) -> anyhow::Result<()> {
    crate::auth::write_principal_root_object_if_revision_resolved(
        data_dir,
        &target.root,
        &target.object_uri,
        &target.path,
        bytes,
        precondition,
    )
}

fn require_viewer_library_launch_context(
    data_dir: &FsPath,
    headers: &HeaderMap,
    viewer: &str,
) -> anyhow::Result<(String, HomeLaunchTokenContext)> {
    let (selected_resource, context) =
        require_home_viewer_launch_token_context(data_dir, headers, viewer)?;
    if selected_resource != viewer
        && super::browser_capsules::resolve_viewer_bound_capsule(
            data_dir,
            &selected_resource,
            viewer,
        )
        .is_none()
    {
        anyhow::bail!("selected resource is not bound to the executable viewer");
    }
    Ok((selected_resource, context))
}

fn require_viewer_bound_launch_token_context(
    data_dir: &FsPath,
    headers: &HeaderMap,
    viewer: &str,
    capsule: &str,
) -> anyhow::Result<HomeLaunchTokenContext> {
    match require_home_projection_launch_token_context(data_dir, headers, capsule, viewer) {
        Ok(context) => Ok(context),
        Err(exact_error) => {
            let (selected_resource, context) =
                require_viewer_library_launch_context(data_dir, headers, viewer)?;
            if selected_resource == viewer
                && super::browser_capsules::resolve_viewer_bound_capsule(data_dir, capsule, viewer)
                    .is_some()
            {
                Ok(context)
            } else {
                Err(exact_error)
            }
        }
    }
}

/// Storage for a content capsule uses the same admission as its bytes.
/// The viewer's own storage is the viewer's grant, not a pinned dependency.
async fn admit_bound_content_capsule(
    data_dir: &FsPath,
    viewer: &str,
    capsule: &str,
) -> Result<(), Response> {
    let viewer = match clean_capsule_ref(viewer, "viewer") {
        Ok(viewer) => viewer,
        Err(err) => return Err(viewer_error_response(err)),
    };
    let capsule = match clean_capsule_ref(capsule, "capsule") {
        Ok(capsule) => capsule,
        Err(err) => return Err(viewer_error_response(err)),
    };
    if capsule == viewer {
        return Ok(());
    }
    if crate::setup::admit_browser_capsule_folder(data_dir, &capsule)
        .await
        .is_err()
    {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    Ok(())
}

fn viewer_storage_target(
    data_dir: &FsPath,
    headers: &HeaderMap,
    viewer: &str,
    capsule: &str,
    scope: &str,
    name: &str,
) -> anyhow::Result<ViewerStorageTarget> {
    let viewer = clean_capsule_ref(viewer, "viewer")?;
    let capsule = clean_capsule_ref(capsule, "capsule")?;
    if !super::browser_capsules::is_viewer_capsule(data_dir, &viewer) {
        anyhow::bail!("viewer capsule not found");
    }
    let context = require_viewer_bound_launch_token_context(data_dir, headers, &viewer, &capsule)?;
    viewer_storage_target_for_context(data_dir, &context, &viewer, &capsule, scope, name)
}

fn viewer_storage_target_for_context(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    capsule: &str,
    scope: &str,
    name: &str,
) -> anyhow::Result<ViewerStorageTarget> {
    let root_uri = viewer_storage_root_uri(data_dir, context, viewer, capsule)?;
    let root = rooted_localhost_fs_path(data_dir, &root_uri)
        .ok_or_else(|| anyhow::anyhow!("invalid viewer storage root"))?;
    let file_name = clean_storage_file_name(name)?;
    let (dir, object_uri) = match scope {
        "save" => (root, format!("{root_uri}/{file_name}")),
        "state" => (
            root.join("states"),
            format!("{root_uri}/states/{file_name}"),
        ),
        _ => anyhow::bail!("invalid viewer storage scope"),
    };
    // Agent journals live under .AppData/Agents/ and are written only through
    // the Runtime bridge, with its revision rule. Viewer storage may not reach
    // them, whatever the manifest declares.
    if crate::provider_resource::in_agents_area(&root_uri)
        || crate::provider_resource::in_agents_area(&object_uri)
    {
        anyhow::bail!("viewer storage does not support .AppData/Agents/ (agent journals)");
    }
    if crate::provider_resource::in_agent_signing_custody(&root_uri)
        || crate::provider_resource::in_agent_signing_custody(&object_uri)
    {
        anyhow::bail!("Viewer storage cannot open an agent's signing key");
    }
    let principal_id = context.principal_id().to_string();
    Ok(ViewerStorageTarget {
        path: dir.join(file_name),
        principal_id,
        root: context.root().clone(),
        object_uri,
    })
}

fn viewer_storage_root_uri(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    viewer: &str,
    capsule: &str,
) -> anyhow::Result<String> {
    viewer_storage_root(data_dir, context.root(), viewer, capsule)
}

/// Where the games of one package are kept for this person: the same folder for
/// the page of a viewer and for a sealed one. Agents' folders are no such place.
pub(crate) fn saved_games_root(
    data_dir: &FsPath,
    person: &crate::auth::ResolvedPrincipalRoot,
    viewer: &str,
    capsule: &str,
) -> anyhow::Result<String> {
    let root = viewer_storage_root(data_dir, person, viewer, capsule)?;
    if crate::provider_resource::in_agents_area(&root)
        || crate::provider_resource::in_agent_signing_custody(&root)
    {
        anyhow::bail!("saved games are not kept in an agent's folder");
    }
    Ok(root)
}

/// The storage a viewer's manifest names. A manifest with asks names it there,
/// as the folder below `.AppData` that it writes to.
fn viewer_own_storage(manifest: elastos_common::CapsuleManifest) -> Option<String> {
    let mut asks = manifest.asks.into_iter().filter(|ask| {
        ask.resource.starts_with("localhost://Users/self/.AppData/")
            && ask.actions.contains(&elastos_common::AskAction::Write)
    });
    let storage = manifest.permissions.storage.into_iter().next();
    storage.or_else(|| asks.next().map(|ask| ask.resource))
}

fn viewer_storage_root(
    data_dir: &FsPath,
    person: &crate::auth::ResolvedPrincipalRoot,
    viewer: &str,
    capsule: &str,
) -> anyhow::Result<String> {
    let storage = if capsule == viewer {
        super::capsule_inventory::list_active_capsule_manifests(data_dir)
            .into_iter()
            .find(|manifest| manifest.name == viewer)
            .and_then(viewer_own_storage)
            .ok_or_else(|| anyhow::anyhow!("viewer capsule has no storage grant"))?
    } else {
        super::browser_capsules::resolve_viewer_bound_capsule(data_dir, capsule, viewer)
            .and_then(|capsule| capsule.storage.into_iter().next())
            .ok_or_else(|| anyhow::anyhow!("viewer content capsule has no storage grant"))?
    };
    // One canonical string for every check and for the filesystem path: the
    // path resolver trims surrounding whitespace and slashes, so a check on
    // the raw grant could see "Agents " and resolve "Agents".
    let localhost_root = person.localhost_root();
    let root_uri = elastos_common::localhost::rooted_localhost_uri(
        &principal_scoped_storage_uri_for_root(&storage, localhost_root),
    )
    .ok_or_else(|| anyhow::anyhow!("invalid viewer storage root"))?;
    if !viewer_storage_root_matches(&root_uri, localhost_root) {
        anyhow::bail!("viewer storage must be scoped to the launch principal root");
    }
    Ok(root_uri)
}

pub(super) fn principal_root_protected_object_inventory(
    data_dir: &FsPath,
    localhost_root: &str,
) -> Vec<crate::auth::PrincipalRootProtectedObjectDeclarationV1> {
    let mut inventory = vec![
        crate::auth::PrincipalRootProtectedObjectDeclarationV1::root(format!(
            "{localhost_root}/.AppData/LocalHost/GBA"
        )),
    ];
    for storage in super::capsule_inventory::list_active_capsule_manifests(data_dir)
        .into_iter()
        .flat_map(|manifest| manifest.permissions.storage)
    {
        let root_uri = principal_scoped_storage_uri_for_root(&storage, localhost_root);
        if root_uri == localhost_root
            || !root_uri
                .strip_prefix(localhost_root)
                .is_some_and(|rest| rest.starts_with('/'))
        {
            continue;
        }
        let browser_profiles = format!("{localhost_root}/BrowserProfiles");
        if root_uri == browser_profiles || root_uri.starts_with(&format!("{browser_profiles}/")) {
            continue;
        }
        inventory.push(crate::auth::PrincipalRootProtectedObjectDeclarationV1::root(root_uri));
    }
    inventory.sort();
    inventory.dedup();
    inventory
}

#[cfg(test)]
fn viewer_target_root(context: &HomeLaunchTokenContext) -> String {
    context.root().localhost_root().to_string()
}

fn viewer_storage_root_matches(root_uri: &str, localhost_root: &str) -> bool {
    root_uri == localhost_root
        || root_uri
            .strip_prefix(localhost_root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn principal_scoped_storage_uri_for_root(storage: &str, principal_root: &str) -> String {
    let root_uri = storage.trim_end_matches('*').trim_end_matches('/');
    if root_uri == "localhost://Users/self" {
        return principal_root.to_string();
    }
    if let Some(rest) = root_uri.strip_prefix("localhost://Users/self/") {
        return format!("{principal_root}/{rest}");
    }
    root_uri.to_string()
}

fn clean_capsule_ref(value: &str, label: &str) -> anyhow::Result<String> {
    let value = value.trim();
    if value.is_empty() {
        anyhow::bail!("{label} must not be empty");
    }
    if value.contains('/') || value.contains('\\') || value == "." || value == ".." {
        anyhow::bail!("invalid {label}");
    }
    Ok(value.to_string())
}

fn clean_storage_file_name(name: &str) -> anyhow::Result<String> {
    let file_name = name.trim();
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name == "."
        || file_name == ".."
    {
        anyhow::bail!("invalid viewer storage file name");
    }
    Ok(file_name.to_string())
}

/// `GET /api/viewers/:viewer/launch/output/:name`: what the program of the
/// page's kept launch wrote under that one name (`page_launch.rs`).
pub async fn viewer_launch_output(
    State(state): State<GatewayState>,
    Path((viewer, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let plain = crate::resource_bridge::plain_output_name(&name);
    viewer_launch_read(&state.data_dir, &viewer, &headers, "output", &name, plain).await
}

/// `GET /api/viewers/:viewer/launch/content/*path`: the file at exactly that
/// path of the content the page's kept launch was opened with.
pub async fn viewer_launch_content(
    State(state): State<GatewayState>,
    Path((viewer, path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let plain = crate::page_launch::plain_content_path(&path);
    viewer_launch_read(&state.data_dir, &viewer, &headers, "content", &path, plain).await
}

/// A page's read of its kept launch. Only the page's own launch token opens
/// it: bound to the launch id, content name and per-open binding with `viewer` as its executable. The
/// gateway then asks the Runtime as the shell, carrying that same token, and
/// passes back its bytes, never to be stored. Anything else alike answers
/// `not_found`, and the Runtime is not asked for a token or a path that
/// fails here. Each read a valid token makes is audited once.
async fn viewer_launch_read(
    data_dir: &FsPath,
    viewer: &str,
    headers: &HeaderMap,
    kind: &str,
    rest: &str,
    plain: bool,
) -> Response {
    let not_found = || (StatusCode::NOT_FOUND, "not_found").into_response();
    let Ok((id, _content_name, _binding, token, context)) =
        require_launch_bound_token(data_dir, headers, viewer, false)
    else {
        return not_found();
    };
    let bytes = match plain {
        true => kept_launch_from_runtime(data_dir, &id, Some(&token), kind, rest).await,
        false => None,
    };
    let result = if bytes.is_some() { "ok" } else { "not_found" };
    let request_id = format!("{id}:{kind}:{rest}");
    let audited = append_viewer_library_audit(
        data_dir,
        &context,
        viewer,
        &request_id,
        "viewer.launch.read",
        result,
        &format!("{kind} {rest}"),
    );
    // A read that leaves no record gives no bytes.
    match bytes.filter(|_| audited.is_ok()) {
        Some(bytes) => (
            StatusCode::OK,
            [
                ("content-type", "application/octet-stream"),
                ("cache-control", "no-store"),
            ],
            bytes,
        )
            .into_response(),
        None => not_found(),
    }
}

/// The Runtime's answer to a read of a kept launch, asked as the shell with
/// the page's own token: the bytes, or `None` for any other answer.
pub(super) async fn kept_launch_from_runtime(
    data_dir: &FsPath,
    id: &str,
    token: Option<&str>,
    kind: &str,
    rest: &str,
) -> Option<Vec<u8>> {
    let coords = load_live_runtime_coords(data_dir).await?;
    // No redirect is followed: an answer elsewhere would carry the page's
    // token there. Any answer but 200, a 3xx among them, is `None`.
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let shell =
        gateway_attach_runtime_token(&client, &coords.api_url, &coords.attach_secret, "shell")
            .await
            .ok()?;
    let mut url = reqwest::Url::parse(&coords.api_url).ok()?;
    url.path_segments_mut()
        .ok()?
        .extend(["api", "launch", id, kind])
        .extend(rest.split('/'));
    let mut ask = client
        .get(url)
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {shell}"));
    if let Some(token) = token {
        ask = ask.header("x-elastos-home-token", token);
    }
    let answer = ask.send().await.ok()?;
    if answer.status() != reqwest::StatusCode::OK {
        return None;
    }
    answer.bytes().await.ok().map(|bytes| bytes.to_vec())
}

/// `POST /api/home/launch/content` with `{cid}`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeLaunchContentRequest {
    cid: String,
}

/// Runtime's answer to one launch request. The request has no limit of its
/// own: `finish_home_launch` ends the whole launch. A Runtime that never got
/// the request is not running; after that a lost answer decides nothing.
async fn launch_answer(
    request: reqwest::RequestBuilder,
) -> Result<(StatusCode, Option<axum::http::HeaderValue>, Bytes), (StatusCode, String)> {
    let lost = |error: reqwest::Error| match error.is_connect() {
        true => (
            StatusCode::SERVICE_UNAVAILABLE,
            "local runtime is not running".to_string(),
        ),
        false => (StatusCode::GATEWAY_TIMEOUT, "launch_unconfirmed".into()),
    };
    let request = request.timeout(super::gateway::HOME_LAUNCH_LIMIT);
    super::gateway::mark_home_launch_dispatched();
    let answer = request.send().await.map_err(lost)?;
    let status = answer.status();
    let content_type = answer.headers().get("content-type").cloned();
    let bytes = answer.bytes().await.map_err(lost)?;
    // A body without a stated length can end anywhere and still look whole.
    let cut = |error: serde_json::Error| error.is_eof();
    if status == StatusCode::OK && serde_json::from_slice::<Value>(&bytes).is_err_and(cut) {
        return Err((StatusCode::GATEWAY_TIMEOUT, "launch_unconfirmed".into()));
    }
    Ok((status, content_type, bytes))
}

/// Whether an answer of Runtime's names the app it started.
fn names_the_app(bytes: &[u8]) -> bool {
    let answer = serde_json::from_slice::<Value>(bytes).unwrap_or_default();
    answer["id"].as_str().is_some_and(|id| !id.is_empty())
}

fn launch_refusal((status, text): (StatusCode, String)) -> Response {
    match status {
        StatusCode::GATEWAY_TIMEOUT => super::gateway::launch_unconfirmed().into_response(),
        _ => (status, text).into_response(),
    }
}

/// Start one staged resident for the human Home owner.
pub async fn home_launch_resident(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<HomeLaunchContentRequest>,
) -> Response {
    let context = match super::gateway::home_resident_owner_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => return (StatusCode::FORBIDDEN, err.to_string()).into_response(),
    };
    if request
        .cid
        .parse::<elastos_bundle_identity::LabCid>()
        .is_err()
    {
        return (StatusCode::BAD_REQUEST, "cid_form_invalid").into_response();
    }
    let grant = match super::gateway::issue_home_resident_launch_token(
        &state.data_dir,
        &request.cid,
        &context,
    ) {
        Ok(grant) => grant,
        Err(err) => return (StatusCode::FORBIDDEN, err.to_string()).into_response(),
    };
    let launch = async {
        crate::runtime_control::ensure_runtime_for_home(&state.data_dir).await?;
        let coords = load_live_runtime_coords(&state.data_dir)
            .await
            .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
        // The Runtime answers when the app is ready or has failed.
        let client = super::gateway::home_launch_client()?;
        let shell =
            gateway_attach_runtime_token(&client, &coords.api_url, &coords.attach_secret, "shell")
                .await?;
        #[cfg(unix)]
        let _launching = super::home_door::launching(&state.data_dir);
        let launch = client
            .post(format!("{}/api/launch/resident", coords.api_url))
            .bearer_auth(shell)
            .header("x-elastos-home-token", grant)
            .json(&json!({"cid": request.cid}));
        let (status, content_type, bytes) = match launch_answer(launch).await {
            Ok(answer) => answer,
            Err(refusal) => return Ok(launch_refusal(refusal)),
        };
        if status == StatusCode::OK && !names_the_app(&bytes) {
            return Ok(super::gateway::launch_unconfirmed().into_response());
        }
        #[cfg(unix)]
        if status.is_success() {
            let launched: serde_json::Value = serde_json::from_slice(&bytes)?;
            super::home_door::record_launch(
                &state.data_dir,
                launched["id"].as_str().unwrap_or_default(),
                &request.cid,
                &context,
            );
        }
        // The wallet has to say yes first, so the request goes there now.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if status == StatusCode::SERVICE_UNAVAILABLE {
            let wanted = crate::access_gate::AccessDenial::WalletYes.to_string();
            if String::from_utf8_lossy(&bytes).contains(&wanted) {
                super::gateway::ask_wallet_for_bundle(&state, &context, &request.cid).await?;
            }
        }
        let mut response = (status, bytes).into_response();
        if let Some(content_type) = content_type {
            response.headers_mut().insert("content-type", content_type);
        }
        Ok::<_, anyhow::Error>(response)
    };
    match super::gateway::finish_home_launch(async { Ok(launch.await) }).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "runtime resident launch unavailable",
        )
            .into_response(),
        Err(late) => late.into_response(),
    }
}

/// What the Runtime's open answers.
#[derive(Debug, Deserialize)]
struct RuntimeOpened {
    id: String,
    page: String,
    entrypoint: String,
    content_name: String,
    binding: String,
}

/// `POST /api/home/launch/content`: Home opens a content capsule by its CID
/// for the signed-in person. The Runtime starts it and keeps its launch for
/// its page (`page_launch.rs`); Home then gets the page's address and the
/// page's own token, bound to that launch for 15 minutes at most. Any refusal
/// of the Runtime's (a wrong CID among them) is passed on as it is, by name,
/// and no token is minted.
pub async fn home_launch_content(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<HomeLaunchContentRequest>,
) -> Response {
    let context = match require_home_page_or_cli_launch_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(err) => return viewer_error_response(err),
    };
    let launch = async { Ok(open_at_runtime(&state.data_dir, &context, &request.cid).await) };
    let opened = match super::gateway::finish_home_launch(launch).await {
        Ok(Ok(opened)) => opened,
        Ok(Err(refusal)) => return launch_refusal(refusal),
        Err(late) => return late.into_response(),
    };
    let token = match issue_launch_page_token(
        &state.data_dir,
        &opened.id,
        &opened.page,
        &opened.content_name,
        &opened.binding,
        &context,
    ) {
        Ok(token) => token,
        Err(err) => return viewer_error_response(err),
    };
    Json(json!({
        "page": opened.page,
        "page_url": format!("/launch/{}/page/{}", opened.id, encoded_path(&opened.entrypoint)),
        "token": token,
    }))
    .into_response()
}

/// The Runtime's open, asked as the shell with a grant for `home` minted from
/// the person's own context: the person is never named by the request. A
/// context with no proof binding is refused before the Runtime is asked.
async fn open_at_runtime(
    data_dir: &FsPath,
    context: &HomeLaunchTokenContext,
    cid: &str,
) -> Result<RuntimeOpened, (StatusCode, String)> {
    if context.proof_binding_id().is_none() {
        return Err((
            StatusCode::UNAUTHORIZED,
            "proofless home launch token is limited to home and home-cli".to_string(),
        ));
    }
    let unavailable = |what: &str| (StatusCode::SERVICE_UNAVAILABLE, what.to_string());
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| unavailable("local runtime is not running"))?;
    let client = super::gateway::home_launch_client()
        .map_err(|_| unavailable("runtime client unavailable"))?;
    let shell =
        gateway_attach_runtime_token(&client, &coords.api_url, &coords.attach_secret, "shell")
            .await
            .map_err(|_| unavailable("runtime attach failed"))?;
    let grant =
        issue_home_projection_launch_token_with_context(data_dir, "home", "home-shell", context)
            .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
    let request = client
        .post(format!("{}/api/launch/open", coords.api_url))
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {shell}"))
        .header("x-elastos-home-token", grant)
        .json(&json!({ "cid": cid }));
    let (status, _, bytes) = launch_answer(request).await?;
    if status != StatusCode::OK {
        let refusal = String::from_utf8_lossy(&bytes).into_owned();
        return Err((status, refusal));
    }
    let odd = || {
        (
            StatusCode::BAD_GATEWAY,
            "runtime open answered oddly".to_string(),
        )
    };
    let opened: RuntimeOpened = serde_json::from_slice(&bytes).map_err(|_| odd())?;
    // Only an answer of the right shape is used for a token and an address: a
    // launch id of 32 hex, one plain page name, a plain entrypoint path.
    let launch_id = opened.id.len() == 32 && opened.id.bytes().all(|byte| byte.is_ascii_hexdigit());
    let page = !opened.page.is_empty()
        && !opened.page.contains('/')
        && crate::page_launch::plain_content_path(&opened.page);
    let content_name = !opened.content_name.is_empty()
        && !opened.content_name.contains('/')
        && !opened.content_name.contains("..")
        && crate::page_launch::plain_content_path(&opened.content_name);
    let binding =
        opened.binding.len() == 32 && opened.binding.bytes().all(|byte| byte.is_ascii_hexdigit());
    let entrypoint = crate::page_launch::plain_content_path(&opened.entrypoint);
    match launch_id && page && content_name && binding && entrypoint {
        true => Ok(opened),
        false => Err(odd()),
    }
}

/// A plain path for a URL: each part percent-encoded but for letters, digits
/// and `-._~`, the parts joined by `/`. An entrypoint may be any file name a
/// manifest allows, `#`, `?` and spaces among them.
pub(in crate::api) fn encoded_path(path: &str) -> String {
    let part = |part: &str| -> String {
        let keep = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
        part.bytes()
            .map(|byte| match keep(byte) {
                true => (byte as char).to_string(),
                false => format!("%{byte:02X}"),
            })
            .collect()
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

pub(super) fn viewer_error_response(err: anyhow::Error) -> Response {
    if let Some(response) = super::gateway::protected_record_kept_elsewhere_response(&err) {
        return response;
    }
    let text = err.to_string();
    let shown = super::gateway::gateway_shown_text("viewer", text.clone(), &err);
    let status = if text == "home_page_only" || text == "home_cli_launch_grant_mismatch" {
        StatusCode::FORBIDDEN
    } else if text == CHANGED {
        StatusCode::CONFLICT
    } else if text.contains("not found") {
        StatusCode::NOT_FOUND
    } else if text.contains("home launch token") {
        StatusCode::UNAUTHORIZED
    } else if text.contains("does not support")
        || text.contains("not viewable")
        || text.contains("is not bound to")
        || text.contains("metadata only")
        || text.contains("cannot open an agent's signing key")
    {
        StatusCode::FORBIDDEN
    } else if text.contains("invalid")
        || text.contains("must not be empty")
        || text.contains("no storage grant")
    {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, shown).into_response()
}

#[cfg(test)]
mod r4_root_tests {
    use super::*;
    #[cfg(unix)]
    use crate::api::gateway::r3_stored_root_tests::verified_parent_device_context;
    #[cfg(unix)]
    use crate::auth::r4_fixture::{store, AGENT_ID, AGENT_ROOT, HUMAN_ROOT, ID};
    #[cfg(unix)]
    use crate::auth::PrincipalKind;

    fn active_viewer(data_dir: &FsPath) {
        let capsule = data_dir.join("capsules/archive-manager");
        std::fs::create_dir_all(capsule.join("browser")).unwrap();
        std::fs::write(capsule.join("browser/index.html"), "viewer").unwrap();
        std::fs::write(
            capsule.join("capsule.json"),
            serde_json::to_vec(&json!({
                "schema": "elastos.capsule/v1", "name": "archive-manager", "version": "0.1.0",
                "author": "elastos", "role": "viewer", "type": "wasm",
                "entrypoint": "browser/index.html",
                "permissions": {"storage": ["localhost://Users/self/Documents/*"]}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&json!({"external": {"archive-manager": {
                "install_path": "capsules/archive-manager", "platforms": {}
            }}, "capsules": {}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn parent_signed_viewer_storage_round_trips_under_parent_root() {
        let dir = tempfile::tempdir().unwrap();
        active_viewer(dir.path());
        let (context, parent_root, child_root, token) =
            verified_parent_device_context(dir.path(), "archive-manager");
        assert_eq!(context.root().localhost_root(), parent_root);
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
        };
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "null".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        headers.insert("if-none-match", "*".parse().unwrap());
        let route = (
            "archive-manager".into(),
            "archive-manager".into(),
            "save".into(),
            "note.md".into(),
        );
        let denied = viewer_storage_put(
            State(state.clone()),
            Path(route.clone()),
            headers.clone(),
            Bytes::from_static(b"parent bytes"),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        let denied_body = axum::body::to_bytes(denied.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&denied_body).contains("home launch token"));
        let target = viewer_storage_target_for_context(
            dir.path(),
            &context,
            "archive-manager",
            "archive-manager",
            "save",
            "note.md",
        )
        .unwrap();
        let child_uri = format!("{child_root}/Documents/note.md");
        let child_path = rooted_localhost_fs_path(dir.path(), &child_uri).unwrap();
        std::fs::create_dir_all(child_path.parent().unwrap()).unwrap();
        std::fs::write(&child_path, b"child decoy").unwrap();
        let written = viewer_storage_write(
            dir.path(),
            &target,
            b"parent bytes",
            crate::auth::PrincipalRootObjectPrecondition::Absent,
        );
        assert!(
            written.is_ok(),
            "verified parent storage write: {written:?}"
        );
        assert_eq!(
            viewer_storage_read(dir.path(), &target).map_err(|error| error.to_string()),
            Ok(b"parent bytes".to_vec())
        );
        let denied_read = viewer_storage_get(State(state), Path(route), headers).await;
        assert_eq!(denied_read.status(), StatusCode::UNAUTHORIZED);
        let parent_uri = format!("{parent_root}/Documents/note.md");
        assert!(rooted_localhost_fs_path(dir.path(), &parent_uri)
            .unwrap()
            .is_file());
        assert_eq!(std::fs::read(&child_path).unwrap(), b"child decoy");
        assert!(!crate::auth::principal_object_io::reads(dir.path()).contains(&child_path));
        assert!(!crate::auth::principal_object_io::writes(dir.path()).contains(&child_path));
    }

    #[cfg(unix)]
    #[test]
    fn r4_viewer_target_and_storage_grant_reach_agent_root() {
        let dir = tempfile::tempdir().unwrap();
        store(dir.path(), PrincipalKind::Agent);
        active_viewer(dir.path());
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let now = crate::auth::now_ts();
        let proof_binding_id = crate::auth::stored_principal_record(dir.path(), AGENT_ID)
            .unwrap()
            .unwrap()
            .proof_binding_id;
        crate::auth::plant_session_grant(
            dir.path(),
            elastos_runtime::auth::AuthSessionGrantV1 {
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
                grant_id: "grant:r4-viewer".into(),
                session_id: "session:r4-viewer".into(),
                principal_did: None,
                principal_id: AGENT_ID.into(),
                proof_binding_id: proof_binding_id.clone(),
                issued_at: now,
                expires_at: now + 600,
                apps: vec!["archive-manager".into()],
            },
        );
        let root =
            crate::auth::ResolvedPrincipalRoot::resolve(dir.path(), dir.path(), AGENT_ID).unwrap();
        let context = HomeLaunchTokenContext::resolved(
            root,
            "session:r4-viewer".into(),
            Some(proof_binding_id),
            "grant:r4-viewer".into(),
        );
        let token = crate::api::gateway::issue_home_launch_token_with_context(
            dir.path(),
            "archive-manager",
            &context,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "null".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let live_target = viewer_storage_target(
            dir.path(),
            &headers,
            "archive-manager",
            "archive-manager",
            "save",
            "note.md",
        )
        .expect("R4 viewer request reaches stored Agent root");
        assert_eq!(
            live_target.root.localhost_root(),
            AGENT_ROOT,
            "R4 viewer request root"
        );
        assert_eq!(
            live_target.object_uri,
            format!("{AGENT_ROOT}/Documents/note.md")
        );
        let uri =
            viewer_storage_root_uri(dir.path(), &context, "archive-manager", "archive-manager")
                .expect("R4 viewer grant reaches stored Agent root");
        assert_eq!(
            uri,
            format!("{AGENT_ROOT}/Documents"),
            "R4 viewer grant root"
        );
        let target = viewer_storage_target_for_context(
            dir.path(),
            &context,
            "archive-manager",
            "archive-manager",
            "save",
            "note.md",
        )
        .expect("R4 viewer target reaches stored Agent root");
        assert_eq!(
            target.root.localhost_root(),
            AGENT_ROOT,
            "R4 viewer target root"
        );
        assert_eq!(target.object_uri, format!("{AGENT_ROOT}/Documents/note.md"));
    }

    #[cfg(unix)]
    fn viewer_with_storage(data_dir: &FsPath, name: &str, storage: &str) {
        let capsule = data_dir.join("capsules").join(name);
        std::fs::create_dir_all(capsule.join("browser")).unwrap();
        std::fs::write(capsule.join("browser/index.html"), "viewer").unwrap();
        std::fs::write(
            capsule.join("capsule.json"),
            serde_json::to_vec(&json!({
                "schema": "elastos.capsule/v1", "name": name, "version": "0.1.0",
                "author": "elastos", "role": "viewer", "type": "wasm",
                "entrypoint": "browser/index.html",
                "permissions": {"storage": [storage]}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&json!({"external": {(name): {
                "install_path": format!("capsules/{name}"), "platforms": {}
            }}, "capsules": {}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn r4_viewer_storage_refuses_agent_signing_custody_including_case_folded() {
        let dir = tempfile::tempdir().unwrap();
        store(dir.path(), PrincipalKind::Agent);
        let root =
            crate::auth::ResolvedPrincipalRoot::resolve(dir.path(), dir.path(), AGENT_ID).unwrap();
        let context =
            HomeLaunchTokenContext::resolved(root, "session:custody".into(), None, "grant".into());

        for (storage, file_name) in [
            (
                "localhost://Users/self/.AppData/ElastOS/Agent/*",
                "signing-key.json",
            ),
            (
                "localhost://Users/self/.appdata/ELASTOS/agent/*",
                "signing-key.json",
            ),
            ("localhost://Users/self/.AppData/ElastOS/*", "Agent"),
            ("localhost://Users/self/.appdata/elastos/*", "agent"),
        ] {
            viewer_with_storage(dir.path(), "custody-viewer", storage);
            let err = viewer_storage_target_for_context(
                dir.path(),
                &context,
                "custody-viewer",
                "custody-viewer",
                "save",
                file_name,
            )
            .err()
            .expect("viewer storage must refuse agent signing custody");
            assert_eq!(
                err.to_string(),
                "Viewer storage cannot open an agent's signing key",
                "{storage} / {file_name}"
            );
            assert_eq!(viewer_error_response(err).status(), StatusCode::FORBIDDEN);
        }

        // Ordinary viewer storage under the same agent root stays allowed.
        viewer_with_storage(
            dir.path(),
            "custody-viewer",
            "localhost://Users/self/Documents/*",
        );
        let allowed = viewer_storage_target_for_context(
            dir.path(),
            &context,
            "custody-viewer",
            "custody-viewer",
            "save",
            "note.md",
        )
        .expect("ordinary agent viewer storage stays allowed");
        assert_eq!(
            allowed.object_uri,
            format!("{AGENT_ROOT}/Documents/note.md")
        );
    }

    #[test]
    fn r4_remote_viewer_storage_refuses_empty_root() {
        let dir = tempfile::tempdir().unwrap();
        active_viewer(dir.path());
        let id = "remote:00000000000000000000000000000000";
        let context = HomeLaunchTokenContext::resolved(
            crate::auth::ResolvedPrincipalRoot::remote(id).unwrap(),
            "session".into(),
            None,
            "grant".into(),
        );
        assert_eq!(
            viewer_storage_root_uri(dir.path(), &context, "archive-manager", "archive-manager")
                .unwrap_err()
                .to_string(),
            "invalid viewer storage root"
        );
    }
    #[cfg(unix)]
    #[test]
    fn r4_viewer_uses_context_root_at_all_three_sites() {
        let missing = tempfile::tempdir().unwrap();
        assert_eq!(
            crate::api::gateway::launch_principal_root(missing.path(), missing.path(), ID)
                .unwrap_err()
                .to_string(),
            "Home launch principal root unresolved"
        );
        for (kind, expected) in [
            (PrincipalKind::Agent, AGENT_ROOT),
            (PrincipalKind::Human, HUMAN_ROOT),
        ] {
            let dir = tempfile::tempdir().unwrap();
            store(dir.path(), kind);
            let root = crate::auth::ResolvedPrincipalRoot::resolve(
                dir.path(),
                dir.path(),
                crate::auth::r4_fixture::principal_id(kind),
            )
            .unwrap();
            let context =
                HomeLaunchTokenContext::resolved(root, "session".into(), None, "grant".into());
            assert_eq!(
                viewer_target_root(&context),
                expected,
                "R4 viewer target root"
            );
            assert_eq!(
                principal_scoped_storage_uri_for_root(
                    "localhost://Users/self/Documents/*",
                    context.root().localhost_root()
                ),
                format!("{expected}/Documents"),
                "R4 viewer scoped URI"
            );
            assert!(
                viewer_storage_root_matches(
                    &format!("{expected}/Documents"),
                    context.root().localhost_root()
                ),
                "R4 viewer root check"
            );
        }
    }

    /// A device-minted `home` token can reach this hop with browser headers.
    /// Content open refuses it before it asks the Runtime. A proof-bound
    /// context still reaches the runtime lookup, and the shell grant it would
    /// sign is one the Runtime accepts.
    #[cfg(unix)]
    #[tokio::test]
    async fn content_open_refuses_a_proofless_context_before_the_runtime() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let proofless =
            crate::api::gateway::issue_local_runtime_home_launch_token(dir.path(), "home").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", "http://localhost:61180".parse().unwrap());
        headers.insert("referer", "http://localhost:61180/home/".parse().unwrap());
        headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
        headers.insert("x-elastos-home-token", proofless.parse().unwrap());
        let context = require_home_page_or_cli_launch_context(dir.path(), &headers).unwrap();
        assert!(context.proof_binding_id().is_none());
        let refused = open_at_runtime(dir.path(), &context, "bafy-good")
            .await
            .unwrap_err();
        assert_eq!(refused.0, StatusCode::UNAUTHORIZED);
        assert!(refused.1.contains("proofless"), "{}", refused.1);

        let mut cli_headers = HeaderMap::new();
        cli_headers.insert("x-elastos-home-token", proofless.parse().unwrap());
        let page_only =
            require_home_page_or_cli_launch_context(dir.path(), &cli_headers).unwrap_err();
        assert_eq!(page_only.to_string(), "home_page_only");

        let home_cli =
            crate::api::gateway::issue_local_runtime_home_launch_token(dir.path(), "home-cli")
                .unwrap();
        let mut cli_token_headers = HeaderMap::new();
        cli_token_headers.insert("x-elastos-home-token", home_cli.parse().unwrap());
        let mismatch =
            require_home_page_or_cli_launch_context(dir.path(), &cli_token_headers).unwrap_err();
        assert_eq!(mismatch.to_string(), "home_cli_launch_grant_mismatch");

        let bound = crate::api::gateway::bind_device_session_grant(dir.path(), &["home"]).unwrap();
        let runtime = open_at_runtime(dir.path(), &bound, "bafy-good")
            .await
            .unwrap_err();
        assert_eq!(runtime.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(runtime.1, "local runtime is not running");

        let shell = issue_home_projection_launch_token_with_context(
            dir.path(),
            "home",
            "home-shell",
            &bound,
        )
        .unwrap();
        let mut shell_headers = HeaderMap::new();
        shell_headers.insert("x-elastos-home-token", shell.parse().unwrap());
        crate::api::gateway::require_internal_shell_content_open_context(
            dir.path(),
            &shell_headers,
        )
        .unwrap();
    }
}

/// R8d evidence rows for Viewer storage, for a parent passkey person on a
/// child Runtime. Entry: `viewer_storage_target_for_context` (line 771), which
/// `viewer_storage_put` calls and which builds the target for the person's
/// root; the first row then calls `viewer_storage_write` (line 695).
#[cfg(test)]
mod r8d_passkey_rows {
    use super::*;
    #[cfg(unix)]
    use crate::api::gateway::gateway_tests::r8d_passkey_rows::{
        kept_elsewhere_refusal, passkey_person, KEPT_ELSEWHERE, ROOT,
    };

    const GBA_VIEWER: &str = "gba-emulator";
    const ARCHIVE: &str = "archive-manager";
    const GBA_RELATIVE: &str = ".AppData/LocalHost/GBA/r8d-note.gba";

    /// The `gba-emulator` viewer: the name, role and storage grant that
    /// `examples/gba-viewer/page/capsule.json` has. No capsule bytes run.
    fn gba_viewer(data_dir: &FsPath) {
        let capsule = data_dir.join("capsules/gba-emulator");
        std::fs::create_dir_all(capsule.join("browser")).unwrap();
        std::fs::write(capsule.join("browser/index.html"), "viewer").unwrap();
        std::fs::write(
            capsule.join("capsule.json"),
            serde_json::to_vec(&json!({
                "schema": "elastos.capsule/v1", "name": "gba-emulator", "version": "0.2.0",
                "author": "elastos", "role": "viewer", "type": "wasm",
                "entrypoint": "browser/index.html",
                "permissions": {"storage": ["localhost://Users/self/.AppData/LocalHost/GBA/*"]}
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&json!({"external": {"gba-emulator": {
                "install_path": "capsules/gba-emulator", "platforms": {}
            }}, "capsules": {}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
    }

    /// A web viewer whose manifest declares no storage grant, as Archive was
    /// before it became a sealed app. No capsule bytes run.
    fn archive_viewer(data_dir: &FsPath) {
        let capsule = data_dir.join("capsules/archive-manager");
        std::fs::create_dir_all(capsule.join("browser")).unwrap();
        std::fs::write(capsule.join("browser/index.html"), "viewer").unwrap();
        std::fs::write(
            capsule.join("capsule.json"),
            serde_json::to_vec(&json!({
                "schema": "elastos.capsule/v1", "name": "archive-manager", "version": "0.2.0",
                "author": "elastos", "role": "viewer", "type": "wasm",
                "entrypoint": "browser/index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&json!({"external": {"archive-manager": {
                "install_path": "capsules/archive-manager", "platforms": {}
            }}, "capsules": {}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
    }

    /// The child holds no protection for this person's root, so the write is
    /// refused and creates nothing.
    #[cfg(unix)]
    #[test]
    fn r8d_child_viewer_storage_save_for_the_passkey_person() {
        let person = passkey_person(GBA_VIEWER);
        let child = person.child.path();
        gba_viewer(child);
        let target = viewer_storage_target_for_context(
            child,
            &person.ctx,
            GBA_VIEWER,
            GBA_VIEWER,
            "save",
            "r8d-note.gba",
        )
        .unwrap_or_else(|error| panic!("{error:#}"));
        assert_eq!(target.object_uri, format!("{ROOT}/{GBA_RELATIVE}"));
        assert!(crate::api::browser_capsules::is_viewer_capsule(
            child, GBA_VIEWER
        ));
        let bytes = b"r8d child viewer note".to_vec();
        let error = viewer_storage_write(
            child,
            &target,
            &bytes,
            crate::auth::PrincipalRootObjectPrecondition::Absent,
        )
        .expect_err("the child holds no protection for this person");
        assert_eq!(
            kept_elsewhere_refusal(&error).as_deref(),
            Some(KEPT_ELSEWHERE)
        );
        person.assert_child_holds_only(&[
            "capsules/gba-emulator/browser/index.html",
            "capsules/gba-emulator/capsule.json",
            "components.json",
        ]);
    }

    /// Today a viewer whose manifest declares no storage grant is refused,
    /// and nothing is written.
    #[cfg(unix)]
    #[test]
    fn r8d_child_viewer_storage_save_is_refused_for_a_viewer_without_a_storage_grant() {
        let person = passkey_person(ARCHIVE);
        let child = person.child.path();
        archive_viewer(child);
        assert!(crate::api::browser_capsules::is_viewer_capsule(
            child, ARCHIVE
        ));
        let error = viewer_storage_target_for_context(
            child,
            &person.ctx,
            ARCHIVE,
            ARCHIVE,
            "save",
            "r8d-note.md",
        )
        .err()
        .expect("this viewer has no storage grant");
        assert_eq!(error.to_string(), "viewer capsule has no storage grant");
        assert_eq!(
            viewer_error_response(error).status(),
            StatusCode::BAD_REQUEST
        );
        person.assert_child_holds_only(&[
            "capsules/archive-manager/browser/index.html",
            "capsules/archive-manager/capsule.json",
            "components.json",
        ]);
    }
}

#[cfg(test)]
mod launch_answer_tests {
    use super::*;

    #[tokio::test]
    async fn a_lost_launch_answer_is_neither_a_failure_nor_a_success() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let client = super::super::gateway::home_launch_client().unwrap();
        let ask = || launch_answer(client.post(&url).body("one launch"));
        // Bound but not listening: Runtime never got the request.
        let refused = ask().await.unwrap_err();
        assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
        // Once a request went out, the end of the budget is "not confirmed".
        let late = super::super::gateway::finish_home_launch::<()>(async {
            let _ = ask().await;
            tokio::time::pause();
            std::future::pending().await
        });
        assert_eq!(late.await.unwrap_err().0, StatusCode::GATEWAY_TIMEOUT);
        tokio::time::resume();

        let listener = socket.listen(1).unwrap();
        for (answer, status) in [
            ("", None),
            ("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{", None),
            ("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{", None),
            ("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n", None),
            (
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\n\r\nno",
                Some(403),
            ),
        ] {
            let runtime = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                assert_eq!(stream.read_u8().await.unwrap(), b'P');
                stream.write_all(answer.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
                while stream.read_u8().await.is_ok() {}
            };
            match (tokio::join!(ask(), runtime).0, status) {
                (Ok((got, _, bytes)), Some(want)) => {
                    assert_eq!((got.as_u16(), &bytes[..]), (want, &b"no"[..]));
                }
                (Err(lost), None) => {
                    let lost = launch_refusal(lost);
                    assert_eq!(lost.status(), StatusCode::GATEWAY_TIMEOUT);
                    let body = axum::body::to_bytes(lost.into_body(), 1024).await.unwrap();
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(body["code"], "launch_unconfirmed");
                }
                (got, _) => panic!("{answer:?}: {}", got.is_ok()),
            }
        }
        assert!(names_the_app(br#"{"id":"component-1"}"#));
        for nameless in ["{", "{}", r#"{"id":""}"#, r#"{"id":7}"#, "[]", ""] {
            assert!(!names_the_app(nameless.as_bytes()), "{nameless}");
        }
    }
}
