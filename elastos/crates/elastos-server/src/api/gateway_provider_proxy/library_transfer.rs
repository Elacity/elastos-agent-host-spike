use super::*;
use crate::api::gateway::gateway_home_token::require_drawn_app_launch_context;
use crate::crypto::FileCipher;
use rand::RngCore;

const LIBRARY_EVENTS_STREAM_KEEPALIVE_SECS: u64 = 15;
const LIBRARY_EVENTS_STREAM_SESSION_CHECK_SECS: u64 = 1;

const LIBRARY_TRANSFER_RECEIPT_SCHEMA: &str = "elastos.object.transfer.receipt/v1";

const LIBRARY_TRANSFER_REQUEST_ID_HEADER: &str = "x-elastos-request-id";

const LIBRARY_TRANSFER_RECEIPT_HEADER: &str = "x-elastos-transfer-receipt";

const LIBRARY_DOWNLOAD_STREAM_CHUNK_BYTES: usize = 64 * 1024;

const LIBRARY_UPLOAD_SESSION_SCHEMA: &str = "elastos.object.upload-session/v1";

const LIBRARY_UPLOAD_SESSION_TTL_SECS: u64 = 24 * 60 * 60;

/// How many uploads of one person wait for their next part. Library and Creator
/// send one file after the other in each window, so the rest was left behind.
const LIBRARY_OPEN_UPLOADS: usize = if cfg!(test) { 4 } else { 64 };

static LIBRARY_UPLOAD_SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Deserialize)]
pub(in crate::api::gateway) struct LibraryUploadQuery {
    uri: String,
    #[serde(default)]
    if_revision: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(in crate::api::gateway) struct LibraryUploadStartBody {
    uri: String,
    #[serde(default)]
    mime: Option<String>,
    #[serde(default)]
    size_bytes: Option<u64>,
    #[serde(default)]
    if_revision: Option<String>,
}

#[derive(Debug, Clone)]
struct LibraryUploadSession {
    upload_id: String,
    principal_id: String,
    session_id: String,
    uri: String,
    mime: Option<String>,
    if_revision: Option<String>,
    total_bytes: Option<u64>,
    received_bytes: u64,
    chunk_count: u64,
    updated_at: u64,
}

pub(in crate::api::gateway) async fn gateway_library_upload(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<LibraryUploadQuery>,
    body: Bytes,
) -> Response {
    let uri = query.uri.trim();
    if uri.is_empty() {
        return (StatusCode::BAD_REQUEST, "library upload uri is required").into_response();
    }
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[LIBRARY_CAPSULE_ID, CREATOR_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return gateway_provider_error_response("object", err),
    };
    if let Some(refusal) = library_upload_without_space(&state.data_dir, body.len() as u64) {
        return refusal;
    }
    let registry = match state.provider_registry.as_ref().cloned() {
        Some(registry) => registry,
        None => {
            return gateway_provider_error_response(
                "object",
                anyhow::anyhow!("object provider unavailable"),
            )
        }
    };
    if registry
        .registration_for_uri("localhost://object/*")
        .await
        .is_none()
    {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider unavailable"),
        );
    }

    let request_id = format!("object:upload:{}", now_ts());
    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: "object.provider.requested",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &request_id,
            result: "requested",
            reason: "Library requested object provider operation upload",
        },
    ) {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider audit failed: {}", err),
        );
    }

    let mime = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut response = match crate::library::handle_library_upload_bytes_runtime(
        &state.data_dir,
        registry,
        context.principal_id(),
        uri,
        mime,
        query.if_revision.as_deref(),
        &body,
    )
    .await
    {
        Ok(value) => value,
        Err(err) => crate::library::upload_refusal(&err),
    };
    let completed = response.get("status").and_then(|value| value.as_str()) == Some("ok");
    let transfer_receipt = if completed {
        let receipt = library_transfer_receipt(
            "upload",
            &request_id,
            uri,
            body.len(),
            Some(body.len()),
            None,
            "completed",
        );
        if let Some(data) = response
            .get_mut("data")
            .and_then(serde_json::Value::as_object_mut)
        {
            data.insert("request_id".to_string(), serde_json::json!(request_id));
            data.insert("receipt".to_string(), receipt.clone());
        }
        Some(receipt)
    } else {
        None
    };
    if completed {
        crate::library::library_event_notifier().notify_waiters();
    }
    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: if completed {
                "object.provider.completed"
            } else {
                "object.provider.failed"
            },
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &request_id,
            result: if completed { "completed" } else { "failed" },
            reason: if completed {
                "Library completed object provider operation upload"
            } else {
                "Library failed object provider operation upload"
            },
        },
    ) {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider audit failed: {}", err),
        );
    }

    let mut response = Json(response).into_response();
    if let Some(receipt) = transfer_receipt.as_ref() {
        insert_library_transfer_headers(response.headers_mut(), receipt);
    }
    response
}

pub(in crate::api::gateway) async fn gateway_library_upload_start(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(body): Json<LibraryUploadStartBody>,
) -> Response {
    let uri = body.uri.trim();
    if uri.is_empty() {
        return library_upload_json_error(
            StatusCode::BAD_REQUEST,
            "missing_uri",
            "library upload uri is required",
        );
    }
    if let Some(size) = body.size_bytes {
        if size as usize > MAX_GATEWAY_FILE_SIZE {
            return library_upload_json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "object_too_large",
                format!(
                    say!("server.library_upload_exceeds_runtime_object_upload"),
                    max_gateway_file_size = MAX_GATEWAY_FILE_SIZE
                ),
            );
        }
        if let Err(err) = crate::library::refuse_large_space_file(uri, size) {
            return library_upload_json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "object_too_large",
                err.to_string(),
            );
        }
    }
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[LIBRARY_CAPSULE_ID, CREATOR_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return gateway_provider_error_response("object", err),
    };
    let registry = match state.provider_registry.as_ref().cloned() {
        Some(registry) => registry,
        None => {
            return gateway_provider_error_response(
                "object",
                anyhow::anyhow!("object provider unavailable"),
            )
        }
    };
    if registry
        .registration_for_uri("localhost://object/*")
        .await
        .is_none()
    {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider unavailable"),
        );
    }

    let upload_id = new_library_upload_session_id();
    let now = now_ts();
    let _ = drop_library_uploads(&state.data_dir, |session| {
        now.saturating_sub(session.updated_at) > LIBRARY_UPLOAD_SESSION_TTL_SECS
    });
    // At the end the parts and the file they make lie side by side for a moment.
    // The app chooses the size of its parts, and none is empty.
    let size = body.size_bytes.unwrap_or(0);
    let heads = size.min(STAGED_PARTS) * STAGED_PART_EXTRA as u64;
    let both = size.saturating_mul(2).saturating_add(heads);
    if let Some(refusal) = library_upload_without_space(&state.data_dir, both) {
        return refusal;
    }
    let session = LibraryUploadSession {
        upload_id: upload_id.clone(),
        principal_id: context.principal_id().to_string(),
        session_id: context.session_id().to_string(),
        uri: uri.to_string(),
        mime: body
            .mime
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        if_revision: body
            .if_revision
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        total_bytes: body.size_bytes,
        received_bytes: 0,
        chunk_count: 0,
        updated_at: now,
    };
    if let Err(err) = create_library_upload_session(&state.data_dir, &session) {
        return library_upload_not_kept(&err);
    }
    let _ = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: "object.provider.upload_session_started",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &upload_id,
            result: "started",
            reason: "Library started chunked object provider upload session",
        },
    );
    Json(serde_json::json!({
        "status": "ok",
        "data": library_upload_session_status(&session),
    }))
    .into_response()
}

pub(in crate::api::gateway) async fn gateway_library_upload_chunk(
    State(state): State<GatewayState>,
    Path(upload_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.len() > LIBRARY_UPLOAD_CHUNK_MAX_BYTES {
        return library_upload_json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "chunk_too_large",
            format!(
                say!("server.library_upload_chunk_exceeds_runtime_chunk"),
                library_upload_chunk_max_bytes = LIBRARY_UPLOAD_CHUNK_MAX_BYTES
            ),
        );
    }
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[LIBRARY_CAPSULE_ID, CREATOR_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return gateway_provider_error_response("object", err),
    };
    let offset = match library_upload_offset_from_headers(&headers) {
        Ok(offset) => offset,
        Err(err) => {
            return library_upload_json_error(StatusCode::BAD_REQUEST, "invalid_offset", err)
        }
    };
    let mut session = match read_library_upload_session(&state.data_dir, &upload_id) {
        Ok(session) => session,
        Err(err) => {
            return library_upload_json_error(
                StatusCode::NOT_FOUND,
                "upload_session_not_found",
                err.to_string(),
            )
        }
    };
    if let Err(err) = require_library_upload_session_context(&session, &context) {
        return library_upload_json_error(StatusCode::FORBIDDEN, "upload_session_forbidden", err);
    }
    if offset != session.received_bytes {
        return library_upload_json_error(
            StatusCode::BAD_REQUEST,
            "upload_offset_mismatch",
            format!(
                "expected upload offset {}, got {}",
                session.received_bytes, offset
            ),
        );
    }
    if body.is_empty() || session.chunk_count >= STAGED_PARTS {
        return library_upload_json_error(
            StatusCode::BAD_REQUEST,
            "invalid_chunk",
            "an upload takes a limited number of parts, and none without content",
        );
    }
    let projected = session.received_bytes.saturating_add(body.len() as u64);
    if projected as usize > MAX_GATEWAY_FILE_SIZE {
        return library_upload_json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "object_too_large",
            format!(
                say!("server.library_upload_exceeds_runtime_object_upload"),
                max_gateway_file_size = MAX_GATEWAY_FILE_SIZE
            ),
        );
    }
    if let Some(total) = session.total_bytes {
        if projected > total {
            return library_upload_json_error(
                StatusCode::BAD_REQUEST,
                "upload_exceeds_declared_size",
                "upload chunk exceeds declared total size",
            );
        }
    }
    if let Some(refusal) = library_upload_without_space(&state.data_dir, body.len() as u64) {
        return refusal;
    }
    if let Err(err) = append_library_upload_chunk(&state.data_dir, &mut session, &body) {
        return library_upload_not_kept(&err);
    }
    Json(serde_json::json!({
        "status": "ok",
        "data": library_upload_session_status(&session),
    }))
    .into_response()
}

pub(in crate::api::gateway) async fn gateway_library_upload_finish(
    State(state): State<GatewayState>,
    Path(upload_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[LIBRARY_CAPSULE_ID, CREATOR_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return gateway_provider_error_response("object", err),
    };
    let registry = match state.provider_registry.as_ref().cloned() {
        Some(registry) => registry,
        None => {
            return gateway_provider_error_response(
                "object",
                anyhow::anyhow!("object provider unavailable"),
            )
        }
    };
    if registry
        .registration_for_uri("localhost://object/*")
        .await
        .is_none()
    {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider unavailable"),
        );
    }
    let session = match read_library_upload_session(&state.data_dir, &upload_id) {
        Ok(session) => session,
        Err(err) => {
            return library_upload_json_error(
                StatusCode::NOT_FOUND,
                "upload_session_not_found",
                err.to_string(),
            )
        }
    };
    if let Err(err) = require_library_upload_session_context(&session, &context) {
        return library_upload_json_error(StatusCode::FORBIDDEN, "upload_session_forbidden", err);
    }
    if let Some(total) = session.total_bytes {
        if session.received_bytes != total {
            return library_upload_json_error(
                StatusCode::BAD_REQUEST,
                "upload_incomplete",
                format!(
                    "upload received {} bytes but expected {}",
                    session.received_bytes, total
                ),
            );
        }
    }
    // What has arrived stays, so Library can finish once there is space again.
    if let Some(refusal) = library_upload_without_space(&state.data_dir, session.received_bytes) {
        return refusal;
    }
    let bytes = match read_library_upload_session_bytes(&state.data_dir, &upload_id) {
        Ok(bytes) => bytes,
        Err(err) => return library_upload_not_kept(&err),
    };
    if bytes.len() as u64 != session.received_bytes {
        return library_upload_json_error(
            StatusCode::BAD_REQUEST,
            "upload_incomplete",
            "upload session byte count does not match received count",
        );
    }

    let request_id = format!("object:upload:{}", now_ts());
    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: "object.provider.requested",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &request_id,
            result: "requested",
            reason: "Library requested chunked object provider operation upload",
        },
    ) {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider audit failed: {}", err),
        );
    }

    let mut response = match crate::library::handle_library_upload_bytes_runtime(
        &state.data_dir,
        registry,
        context.principal_id(),
        &session.uri,
        session.mime.as_deref(),
        session.if_revision.as_deref(),
        &bytes,
    )
    .await
    {
        Ok(value) => value,
        Err(err) => crate::library::upload_refusal(&err),
    };
    let completed = response.get("status").and_then(|value| value.as_str()) == Some("ok");
    let transfer_receipt = if completed {
        let receipt = library_chunked_upload_transfer_receipt(&request_id, &session);
        if let Some(data) = response
            .get_mut("data")
            .and_then(serde_json::Value::as_object_mut)
        {
            data.insert("request_id".to_string(), serde_json::json!(request_id));
            data.insert("receipt".to_string(), receipt.clone());
            data.insert(
                "upload_session".to_string(),
                library_upload_session_status(&session),
            );
            data.insert(
                "browser_transport".to_string(),
                serde_json::json!("http-chunk-session"),
            );
        }
        Some(receipt)
    } else {
        None
    };
    if completed {
        let _ = remove_library_upload_session(&state.data_dir, &upload_id);
        crate::library::library_event_notifier().notify_waiters();
    }
    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: if completed {
                "object.provider.completed"
            } else {
                "object.provider.failed"
            },
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &request_id,
            result: if completed { "completed" } else { "failed" },
            reason: if completed {
                "Library completed chunked object provider operation upload"
            } else {
                "Library failed chunked object provider operation upload"
            },
        },
    ) {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider audit failed: {}", err),
        );
    }

    let mut response = Json(response).into_response();
    if let Some(receipt) = transfer_receipt.as_ref() {
        insert_library_transfer_headers(response.headers_mut(), receipt);
    }
    response
}

pub(in crate::api::gateway) async fn gateway_library_upload_cancel(
    State(state): State<GatewayState>,
    Path(upload_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[LIBRARY_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return gateway_provider_error_response("object", err),
    };
    let session = match read_library_upload_session(&state.data_dir, &upload_id) {
        Ok(session) => session,
        Err(err) => {
            return library_upload_json_error(
                StatusCode::NOT_FOUND,
                "upload_session_not_found",
                err.to_string(),
            )
        }
    };
    if let Err(err) = require_library_upload_session_context(&session, &context) {
        return library_upload_json_error(StatusCode::FORBIDDEN, "upload_session_forbidden", err);
    }
    if let Err(err) = remove_library_upload_session(&state.data_dir, &upload_id) {
        return library_upload_json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "upload_session_error",
            err.to_string(),
        );
    }
    Json(serde_json::json!({
        "status": "ok",
        "data": {
            "schema": LIBRARY_UPLOAD_SESSION_SCHEMA,
            "upload_id": upload_id,
            "status": "cancelled",
        },
    }))
    .into_response()
}

pub(in crate::api::gateway) async fn gateway_library_download(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let mut uris = Vec::new();
    let mut archive_format_value = None;
    for (key, value) in form_urlencoded::parse(raw_query.as_deref().unwrap_or_default().as_bytes())
    {
        match key.as_ref() {
            "uri" => {
                let uri = value.trim().to_string();
                if !uri.is_empty() {
                    uris.push(uri);
                }
            }
            "archive" => archive_format_value = Some(value.into_owned()),
            _ => {}
        }
    }
    if uris.is_empty() {
        return (StatusCode::BAD_REQUEST, "library download uri is required").into_response();
    }
    let archive_format =
        match crate::library::LibraryArchiveFormat::parse(archive_format_value.as_deref()) {
            Ok(format) => format,
            Err(err) => return (StatusCode::BAD_REQUEST, err.to_string()).into_response(),
        };
    let context =
        match require_drawn_app_launch_context(&state.data_dir, &headers, LIBRARY_CAPSULE_ID) {
            Ok(context) => context,
            Err(err) => return gateway_provider_error_response("object", err),
        };
    let registry = match state.provider_registry.as_ref().cloned() {
        Some(registry) => registry,
        None => {
            return gateway_provider_error_response(
                "object",
                anyhow::anyhow!("object provider unavailable"),
            )
        }
    };
    if registry
        .registration_for_uri("localhost://object/*")
        .await
        .is_none()
    {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider unavailable"),
        );
    }

    let request_id = format!("object:download:{}", now_ts());
    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: "object.provider.requested",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &request_id,
            result: "requested",
            reason: "Library requested object provider operation download",
        },
    ) {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider audit failed: {}", err),
        );
    }

    let receipt_uri = if uris.len() == 1 {
        uris[0].clone()
    } else {
        format!("selection:{}", uris.len())
    };
    let download_result = if uris.len() == 1 {
        crate::library::handle_library_download_bytes_runtime(
            &state.data_dir,
            registry,
            context.principal_id(),
            &uris[0],
            archive_format,
        )
        .await
    } else {
        crate::library::handle_library_download_selection_bytes_runtime(
            &state.data_dir,
            context.principal_id(),
            &uris,
            archive_format,
        )
        .await
    };
    let download = match download_result {
        Ok(download) => download,
        Err(err) => {
            let _ = append_provider_effect_audit(
                &state.data_dir,
                ProviderEffectAuditInput {
                    capsule_id: LIBRARY_CAPSULE_ID,
                    event_type: "object.provider.failed",
                    principal_id: context.principal_id(),
                    session_id: context.session_id(),
                    request_id: &request_id,
                    result: "failed",
                    reason: "Library failed object provider operation download",
                },
            );
            return gateway_provider_error_response("object", err);
        }
    };

    let (response, range_ok) =
        library_download_response(download, headers.get(RANGE), &request_id, &receipt_uri);
    if !range_ok {
        let _ = append_provider_effect_audit(
            &state.data_dir,
            ProviderEffectAuditInput {
                capsule_id: LIBRARY_CAPSULE_ID,
                event_type: "object.provider.failed",
                principal_id: context.principal_id(),
                session_id: context.session_id(),
                request_id: &request_id,
                result: "failed",
                reason: "Library failed object provider operation download",
            },
        );
        return response;
    }

    if let Err(err) = append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: LIBRARY_CAPSULE_ID,
            event_type: "object.provider.completed",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &request_id,
            result: "completed",
            reason: "Library completed object provider operation download",
        },
    ) {
        return gateway_provider_error_response(
            "object",
            anyhow::anyhow!("object provider audit failed: {}", err),
        );
    }

    response
}

fn library_download_response(
    download: crate::library::LibraryDownloadBytes,
    range_header: Option<&HeaderValue>,
    request_id: &str,
    uri: &str,
) -> (Response, bool) {
    let byte_range = match range_header {
        Some(value) => match library_download_byte_range(value, download.bytes.len()) {
            Ok(range) => Some(range),
            Err(()) => {
                return (
                    library_download_range_not_satisfiable(
                        download.bytes.len(),
                        request_id,
                        uri,
                        value.to_str().unwrap_or_default(),
                    ),
                    false,
                )
            }
        },
        None => None,
    };
    let total_bytes = download.bytes.len();
    let mut response = if let Some((start, end)) = byte_range {
        let bytes = download.bytes[start..=end].to_vec();
        let mut response = Response::new(library_download_stream_body(bytes));
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response.headers_mut().insert(
            CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{total_bytes}"))
                .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
        );
        response.headers_mut().insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&(end - start + 1).to_string())
                .unwrap_or_else(|_| HeaderValue::from_static("0")),
        );
        response
    } else {
        let length = total_bytes;
        let mut response = Response::new(library_download_stream_body(download.bytes));
        response.headers_mut().insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&length.to_string())
                .unwrap_or_else(|_| HeaderValue::from_static("0")),
        );
        response
    };
    let headers = response.headers_mut();
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&download.mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&library_download_content_disposition(&download.filename))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"download\"")),
    );
    let served_bytes = byte_range
        .map(|(start, end)| end - start + 1)
        .unwrap_or(total_bytes);
    let receipt = library_transfer_receipt(
        "download",
        request_id,
        uri,
        served_bytes,
        Some(total_bytes),
        byte_range,
        "completed",
    );
    insert_library_transfer_headers(headers, &receipt);
    (response, true)
}

fn library_download_stream_body(bytes: Vec<u8>) -> axum::body::Body {
    let bytes = Bytes::from(bytes);
    let stream = futures_lite::stream::unfold((bytes, 0usize), |(bytes, offset)| async move {
        if offset >= bytes.len() {
            return None;
        }
        let end = (offset + LIBRARY_DOWNLOAD_STREAM_CHUNK_BYTES).min(bytes.len());
        let chunk = bytes.slice(offset..end);
        Some((Ok::<Bytes, Infallible>(chunk), (bytes, end)))
    });
    axum::body::Body::from_stream(stream)
}

fn library_download_range_not_satisfiable(
    total_len: usize,
    request_id: &str,
    uri: &str,
    requested_range: &str,
) -> Response {
    let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
    response
        .headers_mut()
        .insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response.headers_mut().insert(
        CONTENT_RANGE,
        HeaderValue::from_str(&format!("bytes */{total_len}"))
            .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
    );
    let receipt = serde_json::json!({
        "schema": LIBRARY_TRANSFER_RECEIPT_SCHEMA,
        "op": "download",
        "request_id": request_id,
        "uri": uri,
        "transport": "raw-body",
        "status": "failed",
        "bytes": 0,
        "total_bytes": total_len,
        "requested_range": requested_range,
        "error": "range_not_satisfiable",
    });
    insert_library_transfer_headers(response.headers_mut(), &receipt);
    response
}

fn library_transfer_receipt(
    op: &str,
    request_id: &str,
    uri: &str,
    bytes: usize,
    total_bytes: Option<usize>,
    range: Option<(usize, usize)>,
    status: &str,
) -> serde_json::Value {
    serde_json::json!({
        "schema": LIBRARY_TRANSFER_RECEIPT_SCHEMA,
        "op": op,
        "request_id": request_id,
        "uri": uri,
        "transport": if op == "download" {
            "http-body-stream"
        } else {
            "raw-body"
        },
        "stream": if op == "download" {
            serde_json::json!({
                "schema": "elastos.object.download-stream/v1",
                "mode": "response_body_chunks",
                "chunk_size": LIBRARY_DOWNLOAD_STREAM_CHUNK_BYTES,
                "backpressure": "http_body_poll",
                "cancel": "drop_body",
                "progress_mode": "transfer_receipt",
            })
        } else {
            serde_json::Value::Null
        },
        "status": status,
        "bytes": bytes,
        "total_bytes": total_bytes,
        "range": range.map(|(start, end)| serde_json::json!({
            "start": start,
            "end": end,
        })),
    })
}

fn insert_library_transfer_headers(headers: &mut HeaderMap, receipt: &serde_json::Value) {
    if let Some(request_id) = receipt
        .get("request_id")
        .and_then(serde_json::Value::as_str)
    {
        if let Ok(value) = HeaderValue::from_str(request_id) {
            headers.insert(LIBRARY_TRANSFER_REQUEST_ID_HEADER, value);
        }
    }
    if let Ok(value) = HeaderValue::from_str(&receipt.to_string()) {
        headers.insert(LIBRARY_TRANSFER_RECEIPT_HEADER, value);
    }
}

fn new_library_upload_session_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let counter = LIBRARY_UPLOAD_SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("object-upload-{nanos}-{counter}")
}

fn library_upload_sessions_dir(data_dir: &FsPath) -> PathBuf {
    data_dir.join("Runtime").join("ObjectUploadSessions")
}

fn library_upload_session_dir(data_dir: &FsPath, upload_id: &str) -> anyhow::Result<PathBuf> {
    if !library_upload_safe_id(upload_id) {
        anyhow::bail!("invalid upload session id");
    }
    Ok(library_upload_sessions_dir(data_dir).join(upload_id))
}

fn library_upload_safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn library_upload_session_data_path(data_dir: &FsPath, upload_id: &str) -> anyhow::Result<PathBuf> {
    Ok(library_upload_session_dir(data_dir, upload_id)?.join("payload.bin"))
}

/// An upload that Library sends in parts. What has arrived waits in a file.
/// Only this process can read it: the key is kept here and nowhere else, and
/// goes with the upload, when Home locks and when Home ends.
struct StagedUpload {
    session: LibraryUploadSession,
    key: std::sync::Arc<FileCipher>,
    /// Counts on with each part of any upload: the lowest one waits longest.
    last_part: u64,
}

fn next_part_number() -> u64 {
    static PARTS: AtomicU64 = AtomicU64::new(1);
    PARTS.fetch_add(1, Ordering::Relaxed)
}

type StagedUploads = std::collections::HashMap<(PathBuf, String), StagedUpload>;

/// Before each part in the file: its length and its own random number.
const STAGED_PART_HEAD: usize = 4 + 12;
/// Library sends 200 parts at most. More cost only their heads on the disk.
const STAGED_PARTS: u64 = if cfg!(test) { 4 } else { 16 * 1024 };
/// With the tag that `FileCipher` puts after it.
const STAGED_PART_EXTRA: usize = STAGED_PART_HEAD + 16;

fn staged_uploads() -> std::sync::MutexGuard<'static, StagedUploads> {
    static STAGED: std::sync::LazyLock<std::sync::Mutex<StagedUploads>> =
        std::sync::LazyLock::new(Default::default);
    STAGED.lock().unwrap_or_else(|error| error.into_inner())
}

fn staged_upload_key(data_dir: &FsPath, upload_id: &str) -> (PathBuf, String) {
    let home = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    (home, upload_id.to_string())
}

fn create_library_upload_session(
    data_dir: &FsPath,
    session: &LibraryUploadSession,
) -> anyhow::Result<()> {
    let dir = library_upload_session_dir(data_dir, &session.upload_id)?;
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    rand::rngs::OsRng.fill_bytes(key.as_mut_slice());
    let staged = StagedUpload {
        session: session.clone(),
        key: std::sync::Arc::new(FileCipher::new(key.as_slice())?),
        last_part: next_part_number(),
    };
    // Kept first: what has no key here is removed as a leftover.
    let place = staged_upload_key(data_dir, &session.upload_id);
    let left_behind = {
        let mut uploads = staged_uploads();
        let mut own: Vec<_> = uploads
            .iter()
            .filter(|((home, _), open)| {
                *home == place.0 && open.session.principal_id == session.principal_id
            })
            .map(|((_, upload_id), open)| (open.last_part, upload_id.clone()))
            .collect();
        own.sort_unstable();
        own.truncate((own.len() + 1).saturating_sub(LIBRARY_OPEN_UPLOADS));
        for (_, upload_id) in &own {
            uploads.remove(&(place.0.clone(), upload_id.clone()));
        }
        uploads.insert(place.clone(), staged);
        own
    };
    // A folder that stays is a leftover without a key. The next start removes it.
    for (_, upload_id) in left_behind {
        let _ = remove_library_upload_session(data_dir, &upload_id);
    }
    let made = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::File::create(dir.join("payload.bin")).map(drop));
    if made.is_err() {
        staged_uploads().remove(&place);
    }
    Ok(made?)
}

fn read_library_upload_session(
    data_dir: &FsPath,
    upload_id: &str,
) -> anyhow::Result<LibraryUploadSession> {
    staged_uploads()
        .get(&staged_upload_key(data_dir, upload_id))
        .map(|staged| staged.session.clone())
        .ok_or_else(|| anyhow::anyhow!("upload session not found"))
}

/// The caller checked `session` as it was read. Another part that came in
/// between has the place of this one, which is refused.
fn append_library_upload_chunk(
    data_dir: &FsPath,
    session: &mut LibraryUploadSession,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let path = library_upload_session_data_path(data_dir, &session.upload_id)?;
    let mut uploads = staged_uploads();
    let staged = uploads
        .get_mut(&staged_upload_key(data_dir, &session.upload_id))
        .filter(|staged| staged.session.chunk_count == session.chunk_count)
        .ok_or_else(|| anyhow::anyhow!("upload session changed"))?;
    let mut number = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut number);
    let aad = session.chunk_count.to_be_bytes();
    let sealed = staged
        .key
        .seal(&number, bytes, &aad)
        .map_err(|_| anyhow::anyhow!("the upload cannot be sealed"))?;
    let length = u32::try_from(sealed.len())?.to_be_bytes();
    let written = session.received_bytes + session.chunk_count * STAGED_PART_EXTRA as u64;
    let mut file = std::fs::OpenOptions::new().write(true).open(&path)?;
    file.seek(SeekFrom::Start(written))?;
    file.write_all(&[&length[..], &number, &sealed].concat())?;
    session.received_bytes = session.received_bytes.saturating_add(bytes.len() as u64);
    session.chunk_count = session.chunk_count.saturating_add(1);
    session.updated_at = now_ts();
    staged.session = session.clone();
    staged.last_part = next_part_number();
    Ok(())
}

fn read_library_upload_session_bytes(
    data_dir: &FsPath,
    upload_id: &str,
) -> anyhow::Result<Vec<u8>> {
    let broken = || anyhow::anyhow!("the upload cannot be read back");
    let path = library_upload_session_data_path(data_dir, upload_id)?;
    let (parts, key) = staged_uploads()
        .get(&staged_upload_key(data_dir, upload_id))
        .map(|staged| (staged.session.chunk_count, staged.key.clone()))
        .ok_or_else(broken)?;
    let sealed = std::fs::read(path)?;
    let (mut rest, mut bytes) = (sealed.as_slice(), Vec::with_capacity(sealed.len()));
    for number in 0..parts {
        let (head, tail) = rest.split_at_checked(STAGED_PART_HEAD).ok_or_else(broken)?;
        let (length, nonce) = head.split_at(4);
        let length = u32::from_be_bytes(length.try_into()?) as usize;
        let (msg, tail) = tail.split_at_checked(length).ok_or_else(broken)?;
        let aad = &number.to_be_bytes();
        let part = key.open(nonce, msg.to_vec(), aad).map_err(|_| broken())?;
        bytes.extend_from_slice(&part);
        rest = tail;
    }
    Ok(bytes)
}

fn remove_library_upload_session(data_dir: &FsPath, upload_id: &str) -> anyhow::Result<()> {
    let dir = library_upload_session_dir(data_dir, upload_id)?;
    staged_uploads().remove(&staged_upload_key(data_dir, upload_id));
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

/// Every upload that is not finished ends here, for a Home that locks or
/// starts. The keys go first, so a file that cannot be removed says nothing.
pub(crate) fn end_library_uploads(data_dir: &FsPath) {
    if let Err(error) = drop_library_uploads(data_dir, |_| true) {
        tracing::warn!(%error, "an unfinished upload was not removed");
    }
}

/// Ends the uploads that are `over`, and removes each folder that no open
/// upload has.
fn drop_library_uploads(
    data_dir: &FsPath,
    over: impl Fn(&LibraryUploadSession) -> bool,
) -> anyhow::Result<()> {
    let (home, _) = staged_upload_key(data_dir, "");
    staged_uploads().retain(|(of, _), staged| *of != home || !over(&staged.session));
    let entries = match std::fs::read_dir(library_upload_sessions_dir(data_dir)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut result = Ok(());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(upload_id) = name.to_str().filter(|id| library_upload_safe_id(id)) else {
            continue;
        };
        let open = staged_uploads().contains_key(&(home.clone(), upload_id.to_string()));
        if !open && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            result = result.and(std::fs::remove_dir_all(entry.path()));
        }
    }
    Ok(result?)
}

fn require_library_upload_session_context(
    session: &LibraryUploadSession,
    context: &HomeLaunchTokenContext,
) -> Result<(), String> {
    if session.principal_id != context.principal_id() || session.session_id != context.session_id()
    {
        return Err("upload session belongs to a different Runtime launch context".to_string());
    }
    Ok(())
}

fn library_upload_offset_from_headers(headers: &HeaderMap) -> Result<u64, String> {
    headers
        .get("x-elastos-upload-offset")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| "missing x-elastos-upload-offset header".to_string())?
        .parse::<u64>()
        .map_err(|_| "invalid x-elastos-upload-offset header".to_string())
}

fn library_upload_session_status(session: &LibraryUploadSession) -> serde_json::Value {
    serde_json::json!({
        "schema": LIBRARY_UPLOAD_SESSION_SCHEMA,
        "upload_id": session.upload_id,
        "uri": session.uri,
        "received_bytes": session.received_bytes,
        "total_bytes": session.total_bytes,
        "chunk_count": session.chunk_count,
        "chunk_size": LIBRARY_UPLOAD_CHUNK_MAX_BYTES,
        "transport": "http-chunk-session",
        "backpressure": "client_waits_for_chunk_ack",
        "cancel": "DELETE /api/provider/object/upload/:upload_id",
    })
}

fn library_chunked_upload_transfer_receipt(
    request_id: &str,
    session: &LibraryUploadSession,
) -> serde_json::Value {
    let mut receipt = library_transfer_receipt(
        "upload",
        request_id,
        &session.uri,
        session.received_bytes as usize,
        session.total_bytes.map(|value| value as usize),
        None,
        "completed",
    );
    if let Some(receipt) = receipt.as_object_mut() {
        receipt.insert(
            "transport".to_string(),
            serde_json::json!("http-chunk-session"),
        );
        receipt.insert("stream".to_string(), library_upload_session_status(session));
    }
    receipt
}

/// The refusal of a write of `bytes` that would leave this computer without the
/// space that every write of Home keeps free.
fn library_upload_without_space(data_dir: &FsPath, bytes: u64) -> Option<Response> {
    let space = crate::install_transaction::require_controller_update_space(data_dir, bytes);
    let refused = if cfg!(unix) {
        space.err()?
    } else {
        return None;
    };
    Some(library_upload_json_error(
        StatusCode::INSUFFICIENT_STORAGE,
        "not_enough_space",
        refused.to_string(),
    ))
}

/// Why Home could not keep a part. A disk that filled while it wrote is the same
/// refusal as one that was full before: what arrived earlier waits there.
fn library_upload_not_kept(error: &anyhow::Error) -> Response {
    let mut refusal = crate::library::upload_refusal(error);
    let status = if refusal["code"] == "not_enough_space" {
        StatusCode::INSUFFICIENT_STORAGE
    } else {
        refusal["code"] = serde_json::json!("upload_session_error");
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(refusal)).into_response()
}

fn library_upload_json_error(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> Response {
    let mut response = Json(serde_json::json!({
        "status": "error",
        "code": code,
        "message": message.into(),
    }))
    .into_response();
    *response.status_mut() = status;
    response
}

fn library_download_byte_range(
    header: &HeaderValue,
    total_len: usize,
) -> Result<(usize, usize), ()> {
    let value = header.to_str().map_err(|_| ())?.trim();
    let Some(spec) = value.strip_prefix("bytes=") else {
        return Err(());
    };
    if spec.contains(',') {
        return Err(());
    }
    let (start, end) = spec.split_once('-').ok_or(())?;
    if total_len == 0 {
        return Err(());
    }
    if start.is_empty() {
        let suffix_len = end.parse::<usize>().map_err(|_| ())?;
        if suffix_len == 0 {
            return Err(());
        }
        let start = total_len.saturating_sub(suffix_len);
        return Ok((start, total_len - 1));
    }
    let start = start.parse::<usize>().map_err(|_| ())?;
    if start >= total_len {
        return Err(());
    }
    let end = if end.is_empty() {
        total_len - 1
    } else {
        end.parse::<usize>().map_err(|_| ())?.min(total_len - 1)
    };
    if start > end {
        return Err(());
    }
    Ok((start, end))
}

fn library_download_content_disposition(filename: &str) -> String {
    let clean = filename
        .chars()
        .map(|ch| {
            if ch.is_ascii() && !ch.is_ascii_control() && ch != '"' && ch != '\\' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    let clean = clean.trim();
    if clean.is_empty() {
        return "attachment; filename=\"download\"".to_string();
    }
    let plain = format!("attachment; filename=\"{clean}\"");
    // `filename*` (RFC 6266) carries the letters that the plain name cannot.
    let whole = filename.replace(char::is_control, "_");
    match whole.trim() {
        whole if whole == clean => plain,
        whole => {
            let encoded = crate::api::viewer_gateway::encoded_path(whole);
            format!("{plain}; filename*=UTF-8''{encoded}")
        }
    }
}

pub(in crate::api::gateway) async fn gateway_library_events_stream(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let context = match require_home_launch_token_for_any_context(
        &state.data_dir,
        &headers,
        &[LIBRARY_CAPSULE_ID],
    ) {
        Ok(context) => context,
        Err(err) => return gateway_provider_error_response("object", err),
    };
    let registry = match state.provider_registry.as_ref().cloned() {
        Some(registry) => registry,
        None => {
            return gateway_provider_error_response(
                "object",
                anyhow::anyhow!("object provider unavailable"),
            )
        }
    };

    let stream_state = LibraryEventsStreamState {
        registry,
        data_dir: state.data_dir.clone(),
        principal_id: context.principal_id().to_string(),
        context,
        cursor: String::new(),
        initialized: false,
        failed: false,
    };
    let stream = futures_lite::stream::unfold(stream_state, |mut stream_state| async move {
        // Nothing announces the end of a failure (a Recovery Kit being saved, a
        // stopped helper), so Library is asked again after the usual pause.
        if std::mem::take(&mut stream_state.failed) {
            tokio::time::sleep(Duration::from_secs(
                LIBRARY_EVENTS_STREAM_SESSION_CHECK_SECS,
            ))
            .await;
        }
        loop {
            let fetched = fetch_library_events_if_session_live(
                || {
                    ensure_live_stream_session(&stream_state.data_dir, &stream_state.context)
                        .is_ok()
                },
                || {
                    library_events_since_cursor(
                        &stream_state.registry,
                        &stream_state.data_dir,
                        &stream_state.principal_id,
                        &stream_state.cursor,
                    )
                },
            )
            .await?;
            match fetched {
                Ok((_events, cursor)) if !stream_state.initialized => {
                    stream_state.cursor = cursor;
                    stream_state.initialized = true;
                }
                Ok((events, cursor)) if !events.is_empty() => {
                    stream_state.cursor = cursor.clone();
                    let event = library_events_sse_event(serde_json::json!({
                        "schema": "elastos.library.events/v1",
                        "cursor": cursor,
                        "events": events,
                    }));
                    return Some((Ok::<SseEvent, Infallible>(event), stream_state));
                }
                Ok(_) => {}
                Err(err) => {
                    stream_state.failed = true;
                    let event = library_events_sse_event(serde_json::json!({
                        "schema": "elastos.library.events/v1",
                        "status": "error",
                        "message": err.to_string(),
                        "events": [],
                    }));
                    return Some((Ok::<SseEvent, Infallible>(event), stream_state));
                }
            }
            tokio::select! {
                _ = crate::library::library_event_notifier().notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(
                    LIBRARY_EVENTS_STREAM_SESSION_CHECK_SECS,
                )) => {}
            }
        }
    });

    let mut response = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(LIBRARY_EVENTS_STREAM_KEEPALIVE_SECS))
                .text("keepalive"),
        )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    headers.insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

struct LibraryEventsStreamState {
    registry: Arc<ProviderRegistry>,
    data_dir: std::path::PathBuf,
    principal_id: String,
    context: HomeLaunchTokenContext,
    cursor: String,
    initialized: bool,
    /// The last answer was an error.
    failed: bool,
}

async fn library_events_since_cursor(
    registry: &ProviderRegistry,
    data_dir: &std::path::Path,
    principal_id: &str,
    cursor: &str,
) -> anyhow::Result<(Vec<serde_json::Value>, String)> {
    let response = registry
        .send_raw(
            "object",
            &serde_json::json!({
                "op": "events",
                "principal_id": principal_id,
                "limit": 256,
            }),
        )
        .await
        .map_err(|err| anyhow::anyhow!("object provider unavailable: {err}"))?;
    let mut response = response;
    crate::library::fill_fenced_library_fields(data_dir, &mut response);
    if response.get("status").and_then(|value| value.as_str()) == Some("error") {
        let message = response
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or("library events failed");
        anyhow::bail!("{message}");
    }
    let events = response
        .get("data")
        .and_then(|data| data.get("events"))
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let next_cursor = events
        .last()
        .and_then(|event| event.get("event_id"))
        .and_then(|value| value.as_str())
        .unwrap_or(cursor)
        .to_string();
    if cursor.is_empty() {
        return Ok((events, next_cursor));
    }
    let cursor_index = events.iter().position(|event| {
        event
            .get("event_id")
            .and_then(|value| value.as_str())
            .is_some_and(|event_id| event_id == cursor)
    });
    let filtered = if let Some(index) = cursor_index {
        events.into_iter().skip(index + 1).collect()
    } else {
        events
    };
    Ok((filtered, next_cursor))
}

async fn fetch_library_events_if_session_live<S, F, Fut>(
    mut session_live: S,
    fetch: F,
) -> Option<anyhow::Result<(Vec<serde_json::Value>, String)>>
where
    S: FnMut() -> bool,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<(Vec<serde_json::Value>, String)>>,
{
    if !session_live() {
        return None;
    }
    let fetched = fetch().await;
    if !session_live() {
        return None;
    }
    Some(fetched)
}

fn library_events_sse_event(payload: serde_json::Value) -> SseEvent {
    let data = serde_json::to_string(&payload).unwrap_or_else(|_| {
        r#"{"schema":"elastos.library.events/v1","status":"error","events":[]}"#.to_string()
    });
    SseEvent::default().event("library-events").data(data)
}

#[cfg(test)]
#[tokio::test]
async fn upload_refusals_keep_the_library_message_for_a_failed_part() {
    let raw = anyhow::Error::from(std::io::Error::other("write failed"));
    let full = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
    for (error, status, code) in [
        (
            raw,
            StatusCode::INTERNAL_SERVER_ERROR,
            "upload_session_error",
        ),
        (full, StatusCode::INSUFFICIENT_STORAGE, "not_enough_space"),
    ] {
        let response = library_upload_not_kept(&error);
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(answer["code"], code);
        let library = crate::library::provider_error_from_for_test(&error);
        assert_eq!(answer["message"], library["message"]);
    }
}

#[cfg(test)]
mod library_events_session_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn library_events_drop_a_read_fetched_after_the_session_ends() {
        let live = Arc::new(AtomicBool::new(true));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let live_for_fetch = live.clone();
        let entered_for_fetch = entered.clone();
        let release_for_fetch = release.clone();
        let live_for_session = live.clone();
        let fetch = fetch_library_events_if_session_live(
            || live_for_session.load(Ordering::SeqCst),
            || async move {
                entered_for_fetch.notify_one();
                release_for_fetch.notified().await;
                let _ = live_for_fetch.load(Ordering::SeqCst);
                Ok((
                    vec![serde_json::json!({"event_id": "after-end"})],
                    "after-end".to_string(),
                ))
            },
        );
        tokio::pin!(fetch);
        tokio::select! {
            result = &mut fetch => {
                panic!("Library events finished before the held read: {result:?}");
            }
            _ = entered.notified() => {}
        }
        live.store(false, Ordering::SeqCst);
        release.notify_one();
        let result = fetch.await;
        assert!(
            result.is_none(),
            "Library stream kept a read fetched after the session ended"
        );
    }
}

#[cfg(test)]
mod download_name_tests {
    use super::library_download_content_disposition as disposition;

    #[test]
    fn a_download_carries_the_name_that_library_shows() {
        // A plain English name keeps the header it always had.
        assert_eq!(
            disposition("Letter 2.pdf"),
            "attachment; filename=\"Letter 2.pdf\""
        );
        assert_eq!(disposition(" "), "attachment; filename=\"download\"");
        for name in [
            "Rechnung März.pdf",
            "Отчёт 2026.pdf",
            "写真.jpg",
            "🌅 sea.jpg",
            "50% \"off\"; now.txt",
        ] {
            let header = disposition(name);
            axum::http::HeaderValue::from_str(&header).unwrap();
            let encoded = header.split_once("; filename*=UTF-8''").unwrap().1;
            assert!(!encoded.contains([' ', ';', '"', '\'']), "{header}");
            let mut bytes = Vec::new();
            let mut rest = encoded.bytes();
            while let Some(byte) = rest.next() {
                bytes.push(match byte {
                    b'%' => {
                        let pair = [rest.next().unwrap(), rest.next().unwrap()];
                        u8::from_str_radix(std::str::from_utf8(&pair).unwrap(), 16).unwrap()
                    }
                    byte => byte,
                });
            }
            assert_eq!(String::from_utf8(bytes).unwrap(), name);
        }
        assert_eq!(
            disposition("one\r\ntwo.txt"),
            "attachment; filename=\"one__two.txt\""
        );
    }
}
