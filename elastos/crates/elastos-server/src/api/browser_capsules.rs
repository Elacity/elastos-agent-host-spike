use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use elastos_common::{CapsuleManifest, CapsuleRole, CapsuleType};
use sha2::{Digest, Sha256};

use super::capsule_inventory::{
    installed_active_capsule_dir, installed_capsules_root, list_active_capsule_manifests,
    load_capsule_manifest,
};
use super::gateway::{
    capsule_icon_variants, capsule_is_offered, content_type, request_uses_tls, validate_file_path,
    GatewayState, HOME_CAPSULE_ID, HOME_CLI_SHELL_ID, HOME_ROUTE,
};

pub(crate) const REMOVED_WEB_PROJECTIONS: &[&str] = &["documents"];

/// Canonical removed-projection name, matching mixed-case Runtime answers.
pub(crate) fn removed_web_projection_name(name: &str) -> Option<&'static str> {
    REMOVED_WEB_PROJECTIONS
        .iter()
        .copied()
        .find(|removed| removed.eq_ignore_ascii_case(name))
}

/// Bus v2 `home-cli` is a typed-frame shell. The legacy Terminal view stays
/// behind host developer mode. Host terminal execution is gated separately.
pub(crate) fn home_cli_shell_is_launchable(data_dir: &Path, typed_frame: bool) -> bool {
    typed_frame || super::gateway::home_terminal_policy_allows(data_dir)
}

const BROWSER_CAPSULE_CACHE_CONTROL: &str = "no-store";
const BROWSER_VERSIONED_ASSET_CACHE_CONTROL: &str = "private, max-age=60, must-revalidate";
const BROWSER_CAPSULE_COOP: &str = "same-origin";
const BROWSER_CAPSULE_COEP: &str = "require-corp";
const BROWSER_CAPSULE_DOCUMENT_CORP: &str = "cross-origin";
const BROWSER_CAPSULE_ASSET_CORP: &str = "cross-origin";
const BROWSER_CAPSULE_OPAQUE_ORIGIN: &str = "null";

struct BrowserCapsule {
    root: PathBuf,
    manifest: CapsuleManifest,
    entrypoint: String,
}

#[derive(Clone, Debug)]
pub(crate) struct LaunchableBrowserCapsule {
    pub name: String,
    pub window_policy: Option<elastos_common::CapsuleWindowPolicy>,
    pub description: Option<String>,
    pub role: CapsuleRole,
    /// Capsule-relative entrypoint, the anchor icon routes resolve against.
    pub entrypoint: String,
    /// Capsule-relative icon directory as declared in the manifest.
    pub icon: Option<String>,
    /// True only for Bus v2 component capsules attached as a Home typed frame.
    pub typed_frame: bool,
}

pub(in crate::api) fn is_typed_frame_contract(
    runtime_abi: Option<&elastos_common::CapsuleRuntimeAbi>,
    bus_contract: Option<&str>,
) -> bool {
    runtime_abi == Some(&elastos_common::CapsuleRuntimeAbi::ElastosComponentV1)
        && bus_contract == Some(elastos_common::ELASTOS_BUS_V2_CONTRACT)
}

#[derive(Clone, Debug)]
pub(crate) struct ViewerBoundCapsule {
    pub name: String,
    /// Window behavior belongs to the resolved executable viewer.
    pub window_policy: Option<elastos_common::CapsuleWindowPolicy>,
    pub description: Option<String>,
    pub viewer: String,
    pub viewer_typed_frame: bool,
    pub entrypoint: String,
    pub storage: Vec<String>,
    /// Capsule-relative icon directory as declared in the manifest.
    pub icon: Option<String>,
}

pub async fn redirect_home_root(RawQuery(query): RawQuery) -> Response {
    let route = match query {
        Some(query) => format!("{HOME_ROUTE}?{query}"),
        None => HOME_ROUTE.to_string(),
    };
    Redirect::permanent(&route).into_response()
}

pub async fn serve_home_index(
    State(state): State<GatewayState>,
    headers: axum::http::HeaderMap,
) -> Response {
    serve_browser_capsule_path(&state.data_dir, &headers, HOME_CAPSULE_ID, None).await
}

/// The restart owner hashes the same installed document that the Home route serves.
pub(crate) fn installed_home_document(data_dir: &Path) -> Option<PathBuf> {
    let capsule = resolve_browser_capsule(data_dir, HOME_CAPSULE_ID).ok()?;
    validate_file_path(&capsule.entrypoint).ok()?;
    let root = std::fs::canonicalize(installed_capsules_root(data_dir)).ok()?;
    let capsule_root = std::fs::canonicalize(capsule.root).ok()?;
    if !capsule_root.starts_with(root) {
        return None;
    }
    let document = std::fs::canonicalize(capsule_root.join(capsule.entrypoint)).ok()?;
    document.starts_with(capsule_root).then_some(document)
}

pub async fn serve_home_asset(
    State(state): State<GatewayState>,
    headers: axum::http::HeaderMap,
    AxumPath(path): AxumPath<String>,
    RawQuery(query): RawQuery,
) -> Response {
    serve_browser_capsule_asset(
        &state.data_dir,
        &headers,
        HOME_CAPSULE_ID,
        Some(&path),
        query.as_deref(),
    )
    .await
}

pub async fn serve_browser_app_root(AxumPath(app): AxumPath<String>) -> Response {
    if REMOVED_WEB_PROJECTIONS.contains(&app.as_str()) {
        return removed_web_projection_response(&app);
    }
    if app == "home-agent" {
        return Redirect::to(&format!("{HOME_ROUTE}#")).into_response();
    }
    Redirect::permanent(&format!("/apps/{app}/")).into_response()
}

pub async fn serve_browser_app_index(
    State(state): State<GatewayState>,
    headers: axum::http::HeaderMap,
    AxumPath(app): AxumPath<String>,
) -> Response {
    // Old bookmarks return to the owning Home. Its launch path issues a fresh
    // Assistant token; an old Home Agent token keeps its original actor scope.
    if app == "home-agent" {
        return Redirect::to(&format!("{HOME_ROUTE}#")).into_response();
    }
    serve_browser_capsule_path(&state.data_dir, &headers, &app, None).await
}

pub async fn serve_browser_app_asset(
    State(state): State<GatewayState>,
    headers: axum::http::HeaderMap,
    AxumPath((app, path)): AxumPath<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    if app == "home-agent" {
        return if path == "index.html" {
            Redirect::to(&format!("{HOME_ROUTE}#")).into_response()
        } else {
            StatusCode::NOT_FOUND.into_response()
        };
    }
    serve_browser_capsule_asset(
        &state.data_dir,
        &headers,
        &app,
        Some(&path),
        query.as_deref(),
    )
    .await
}

pub(super) fn canonical_browser_capsule_route(route: &str) -> Result<String, String> {
    let parsed = url::Url::parse(&format!("http://elastos.invalid{route}"))
        .map_err(|_| "Runtime returned an invalid capsule route".to_string())?;
    let mut segments = parsed
        .path_segments()
        .ok_or_else(|| "Runtime returned an invalid capsule route".to_string())?;
    if segments.next() != Some("apps") {
        return Err("Runtime returned a non-capsule browser route".to_string());
    }
    segments
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "Runtime returned a capsule route without an app".to_string())?;
    Ok(parsed[url::Position::BeforePath..].to_string())
}

fn browser_capsule_versioned_static_asset(relative_path: &str, raw_query: Option<&str>) -> bool {
    let versioned = raw_query
        .unwrap_or("")
        .split('&')
        .any(|part| part.starts_with("v=browser-"));
    versioned
        && matches!(
            Path::new(relative_path)
                .extension()
                .and_then(|ext| ext.to_str()),
            Some("js" | "css" | "woff" | "woff2" | "svg")
        )
}

fn browser_capsule_cache_control(relative_path: &str, raw_query: Option<&str>) -> &'static str {
    if browser_capsule_versioned_static_asset(relative_path, raw_query) {
        BROWSER_VERSIONED_ASSET_CACHE_CONTROL
    } else {
        BROWSER_CAPSULE_CACHE_CONTROL
    }
}

fn browser_capsule_etag(bytes: &[u8]) -> String {
    format!("\"{}\"", hex::encode(Sha256::digest(bytes)))
}

fn if_none_match_contains(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|candidate| candidate == "*" || candidate == etag)
        })
}

async fn serve_browser_capsule_path(
    data_dir: &Path,
    request_headers: &axum::http::HeaderMap,
    app: &str,
    requested_path: Option<&str>,
) -> Response {
    serve_browser_capsule_asset(data_dir, request_headers, app, requested_path, None).await
}

async fn serve_browser_capsule_asset(
    data_dir: &Path,
    request_headers: &axum::http::HeaderMap,
    app: &str,
    requested_path: Option<&str>,
    raw_query: Option<&str>,
) -> Response {
    // A removed projection answers before any other check. Only an exact
    // declared icon path passes, and that same path is the one read below.
    let removed = REMOVED_WEB_PROJECTIONS.contains(&app);
    if removed
        && requested_path
            .is_none_or(|path| resolve_declared_asset_capsule(data_dir, app, path).is_err())
    {
        return removed_web_projection_response(app);
    }
    if !super::gateway::capsule_is_offered_async(data_dir, app).await {
        return (StatusCode::NOT_FOUND, "Browser capsule not found").into_response();
    }

    let Ok(admission) = crate::setup::admit_browser_capsule_folder(data_dir, app).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let data_dir = admission.data_dir();
    let capsule = if removed {
        // Never the legacy browser document: the declared icon or the removal.
        match resolve_declared_asset_capsule(data_dir, app, requested_path.unwrap_or("")) {
            Ok(capsule) => capsule,
            Err(_) => return removed_web_projection_response(app),
        }
    } else {
        match resolve_browser_capsule(data_dir, app) {
            Ok(capsule) => capsule,
            Err(_) if requested_path.is_some() => {
                match resolve_declared_asset_capsule(data_dir, app, requested_path.unwrap()) {
                    Ok(capsule) => capsule,
                    Err(status) => return (status, "Browser capsule not found").into_response(),
                }
            }
            Err(status) => return (status, "Browser capsule not found").into_response(),
        }
    };

    let relative_path = requested_path.unwrap_or(&capsule.entrypoint);
    if validate_file_path(relative_path).is_err() {
        return (StatusCode::BAD_REQUEST, "Invalid file path").into_response();
    }

    let installed_root = match tokio::fs::canonicalize(installed_capsules_root(data_dir)).await {
        Ok(path) => path,
        Err(_) => return (StatusCode::NOT_FOUND, "File not found").into_response(),
    };
    let capsule_root = match tokio::fs::canonicalize(&capsule.root).await {
        Ok(path) if path.starts_with(&installed_root) => path,
        _ => return (StatusCode::NOT_FOUND, "File not found").into_response(),
    };
    if is_declared_content_icon_path(&capsule, app, relative_path)
        && strict_declared_content_icon_path(&capsule_root, relative_path)
            .await
            .is_err()
    {
        return (StatusCode::NOT_FOUND, "File not found").into_response();
    }

    // The connector's locked SDK is a sibling of browser/. This one asset has
    // a browser route; the rest of the executable capsule stays private.
    let asset_root = if app == super::gateway::WALLET_WALLETCONNECT_CAPSULE_ID
        && relative_path == "vendor/reown-appkit.js"
        && capsule.root.ends_with("browser")
    {
        let Some(root) = capsule.root.parent() else {
            return (StatusCode::NOT_FOUND, "File not found").into_response();
        };
        let root = match tokio::fs::canonicalize(root).await {
            Ok(path) if path.starts_with(&installed_root) => path,
            _ => return (StatusCode::NOT_FOUND, "File not found").into_response(),
        };
        if strict_declared_content_icon_path(&root, relative_path)
            .await
            .is_err()
        {
            return (StatusCode::NOT_FOUND, "File not found").into_response();
        }
        root
    } else {
        capsule_root.clone()
    };
    let asset_path = match tokio::fs::canonicalize(asset_root.join(relative_path)).await {
        Ok(path) if path.starts_with(&asset_root) => path,
        _ => return (StatusCode::NOT_FOUND, "File not found").into_response(),
    };
    let Ok(bytes) = admission.read_asset(asset_path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let resource_policy =
        if relative_path == capsule.entrypoint && app != super::gateway::HOME_CAPSULE_ID {
            BROWSER_CAPSULE_DOCUMENT_CORP
        } else {
            BROWSER_CAPSULE_ASSET_CORP
        };

    let is_document = matches!(
        content_type(relative_path),
        "text/html; charset=utf-8" | "application/xhtml+xml" | "image/svg+xml"
    );
    let referrer_policy = if app == HOME_CAPSULE_ID && relative_path == capsule.entrypoint {
        "same-origin"
    } else {
        "no-referrer"
    };
    let cache_control = browser_capsule_cache_control(relative_path, raw_query);
    let etag = browser_capsule_versioned_static_asset(relative_path, raw_query)
        .then(|| browser_capsule_etag(&bytes));
    if let Some(etag) = etag.as_deref() {
        if if_none_match_contains(request_headers, etag) {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            let headers = response.headers_mut();
            headers.insert("cache-control", cache_control.parse().unwrap());
            headers.insert("etag", etag.parse().unwrap());
            headers.insert(
                "cross-origin-opener-policy",
                BROWSER_CAPSULE_COOP.parse().unwrap(),
            );
            headers.insert(
                "cross-origin-embedder-policy",
                BROWSER_CAPSULE_COEP.parse().unwrap(),
            );
            headers.insert(
                "cross-origin-resource-policy",
                resource_policy.parse().unwrap(),
            );
            headers.insert(
                axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
                BROWSER_CAPSULE_OPAQUE_ORIGIN.parse().unwrap(),
            );
            headers.insert("referrer-policy", referrer_policy.parse().unwrap());
            headers.insert("x-content-type-options", "nosniff".parse().unwrap());
            if is_document {
                if let Some(policy) = shell_content_security_policy(
                    request_headers,
                    app,
                    relative_path == capsule.entrypoint,
                    capsule.manifest.role == CapsuleRole::Shell,
                ) {
                    headers.insert("content-security-policy", policy.parse().unwrap());
                }
            }
            return response;
        }
    }
    let mut response = (
        StatusCode::OK,
        [
            ("content-type", content_type(relative_path)),
            ("cache-control", cache_control),
            ("cross-origin-opener-policy", BROWSER_CAPSULE_COOP),
            ("cross-origin-embedder-policy", BROWSER_CAPSULE_COEP),
            ("cross-origin-resource-policy", resource_policy),
        ],
        bytes,
    )
        .into_response();
    let headers = response.headers_mut();
    if let Some(etag) = etag.as_deref() {
        headers.insert("etag", etag.parse().unwrap());
    }
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
        BROWSER_CAPSULE_OPAQUE_ORIGIN.parse().unwrap(),
    );
    headers.insert("referrer-policy", referrer_policy.parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    if is_document {
        if let Some(policy) = shell_content_security_policy(
            request_headers,
            app,
            relative_path == capsule.entrypoint,
            capsule.manifest.role == CapsuleRole::Shell,
        ) {
            headers.insert("content-security-policy", policy.parse().unwrap());
        }
    }
    response
}

/// `GET /launch/:id/page/*path`: a file of the page a kept launch was opened
/// for, exactly as the start's walk read it from the bundle the content
/// pinned, asked of the Runtime as the shell. Answered with the headers an
/// installed app's asset gets, and for a document the app policy (the
/// sandbox; `blob:` pictures among what `img-src` allows). No token: a page's
/// files are not secret; the launch's id says which page, and the page's
/// reads of its launch take its token.
pub async fn serve_launch_page(
    State(state): State<GatewayState>,
    AxumPath((id, path)): AxumPath<(String, String)>,
    request_headers: axum::http::HeaderMap,
) -> Response {
    let not_found = || (StatusCode::NOT_FOUND, "not_found").into_response();
    let launch_id = id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !launch_id || !crate::page_launch::plain_content_path(&path) {
        return not_found();
    }
    let read = super::viewer_gateway::kept_launch_page_from_runtime(&state.data_dir, &id, &path);
    let bytes = match read.await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let is_document = matches!(
        content_type(&path),
        "text/html; charset=utf-8" | "application/xhtml+xml" | "image/svg+xml"
    );
    let corp = if is_document {
        BROWSER_CAPSULE_DOCUMENT_CORP
    } else {
        BROWSER_CAPSULE_ASSET_CORP
    };
    let mut response = (
        StatusCode::OK,
        [
            ("content-type", content_type(&path)),
            ("cache-control", BROWSER_CAPSULE_CACHE_CONTROL),
            ("cross-origin-opener-policy", BROWSER_CAPSULE_COOP),
            ("cross-origin-embedder-policy", BROWSER_CAPSULE_COEP),
            ("cross-origin-resource-policy", corp),
        ],
        bytes,
    )
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
        BROWSER_CAPSULE_OPAQUE_ORIGIN.parse().unwrap(),
    );
    headers.insert("referrer-policy", "no-referrer".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    if is_document {
        // A page is never Home and never a shell: the sandboxed app policy.
        let Some(policy) = shell_content_security_policy(&request_headers, "", true, false) else {
            return not_found();
        };
        headers.insert("content-security-policy", policy.parse().unwrap());
    }
    response
}

fn shell_content_security_policy(
    headers: &axum::http::HeaderMap,
    app: &str,
    entrypoint: bool,
    shell: bool,
) -> Option<String> {
    let home_source = home_document_origin(headers)?;
    let is_home_host = app == super::gateway::HOME_CAPSULE_ID && entrypoint;
    // App documents are framed by the sandboxed shell. frame-ancestors checks
    // every ancestor and an opaque origin never matches, so apps cannot carry it.
    let frame_ancestors = if is_home_host {
        "; frame-ancestors 'none'".to_string()
    } else if shell {
        format!("; frame-ancestors {home_source}")
    } else {
        String::new()
    };
    // Runtime owns the viewer policy, including the limits formerly in CSP
    // meta tags. Exact Home sources also work for WebKit's opaque origins.
    let viewer_limits = match app {
        "gba-emulator" => Some((
            " 'wasm-unsafe-eval'",
            "worker-src 'none'; media-src 'none'".to_string(),
        )),
        // The Player attaches its MediaSource with `srcObject` where the
        // engine accepts one (WebKit); Chromium accepts only a `blob:` URL
        // for it, so `blob:` stays here and nowhere wider.
        "elacity-player" => Some(("", format!("media-src {home_source} blob:"))),
        _ => None,
    };
    if let Some((script_eval, media)) = viewer_limits {
        return Some(format!(
            "sandbox allow-scripts allow-forms allow-downloads; default-src {home_source}; script-src 'self'{script_eval} {home_source}; style-src {home_source}; img-src {home_source} data:; connect-src {home_source}; {media}; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
        ));
    }
    let (default_source, style_source) = if is_home_host {
        ("'self'".to_string(), "'self'".to_string())
    } else {
        (
            home_source.clone(),
            format!("{home_source} 'unsafe-inline'"),
        )
    };
    let connect_source = if is_home_host {
        default_source.clone()
    } else {
        format!("{default_source} {}", home_websocket_origin(&home_source)?)
    };
    // No allow-popups: a new window escapes connect-src and frame-src. Home
    // opens web links for its apps (`home:open-external`).
    let sandbox = if is_home_host {
        ""
    } else {
        "sandbox allow-scripts allow-forms allow-downloads; "
    };
    let script_source = if is_home_host {
        "'self'".to_string()
    } else {
        // WebKit does not match 'self' after the sandbox makes the origin opaque.
        format!("'self' 'wasm-unsafe-eval' {home_source}")
    };
    Some(format!(
        "{sandbox}default-src {default_source}; script-src {script_source}; style-src {style_source}; img-src {default_source} blob: data:; connect-src {connect_source}; frame-src {default_source}; object-src 'none'; base-uri 'none'; form-action {default_source}{frame_ancestors}"
    ))
}

fn home_websocket_origin(home_source: &str) -> Option<String> {
    if let Some(authority) = home_source.strip_prefix("https://") {
        return Some(format!("wss://{authority}"));
    }
    home_source
        .strip_prefix("http://")
        .map(|authority| format!("ws://{authority}"))
}

fn home_document_origin(headers: &axum::http::HeaderMap) -> Option<String> {
    let authority = headers
        .get(axum::http::header::HOST)?
        .to_str()
        .ok()?
        .parse::<axum::http::uri::Authority>()
        .ok()?;
    Some(format!(
        "{}://{authority}",
        if request_uses_tls(headers) {
            "https"
        } else {
            "http"
        }
    ))
}

pub(crate) async fn list_launchable_browser_capsules_async(
    data_dir: &Path,
) -> Vec<LaunchableBrowserCapsule> {
    let data = data_dir.to_path_buf();
    super::gateway::blocking_capsule_inventory(move || list_launchable_browser_capsules(&data))
        .await
}

pub(crate) fn list_launchable_browser_capsules(data_dir: &Path) -> Vec<LaunchableBrowserCapsule> {
    list_launchable_browser_capsules_for(data_dir, &crate::setup::detect_platform())
}

pub(super) fn list_launchable_browser_capsules_for(
    data_dir: &Path,
    platform: &str,
) -> Vec<LaunchableBrowserCapsule> {
    let mut capsules = BTreeMap::new();
    for manifest in list_active_capsule_manifests(data_dir) {
        if !manifest.role.is_shell_launchable() {
            continue;
        }
        if !capsule_is_offered(data_dir, &manifest.name) {
            continue;
        }
        if manifest.name == "browser" && !crate::setup::browser_available(platform) {
            continue;
        }
        let manifest_typed_frame = manifest.is_component_capsule()
            && is_typed_frame_contract(
                manifest.runtime_abi.as_ref(),
                manifest.bus_contract.as_deref(),
            );
        let manifest = match resolve_browser_capsule(data_dir, &manifest.name) {
            Ok(capsule) => capsule.manifest,
            Err(_) if manifest_typed_frame => {
                let Some(dir) = installed_active_capsule_dir(data_dir, &manifest.name) else {
                    continue;
                };
                if !dir.join(&manifest.entrypoint).is_file() {
                    continue;
                }
                if manifest.role != CapsuleRole::App
                    && crate::setup::verify_installed_launch_closure_sync(data_dir, &manifest.name)
                        .is_err()
                {
                    continue;
                }
                manifest
            }
            Err(_) => continue,
        };
        let typed_frame = manifest.is_component_capsule()
            && is_typed_frame_contract(
                manifest.runtime_abi.as_ref(),
                manifest.bus_contract.as_deref(),
            );
        if manifest.name == HOME_CLI_SHELL_ID
            && !home_cli_shell_is_launchable(data_dir, typed_frame)
        {
            continue;
        }
        capsules.insert(
            manifest.name.clone(),
            LaunchableBrowserCapsule {
                name: manifest.name,
                window_policy: manifest.window_policy,
                description: manifest.description,
                role: manifest.role,
                entrypoint: manifest.entrypoint,
                icon: manifest.icon,
                typed_frame,
            },
        );
    }

    capsules.into_values().collect()
}

fn viewer_bound_capsule(
    data_dir: &Path,
    dir: &Path,
    manifest: CapsuleManifest,
    viewer: &str,
    viewer_manifest: &CapsuleManifest,
) -> Option<ViewerBoundCapsule> {
    let viewer_typed_frame = viewer_manifest.is_component_capsule();
    if removed_web_projection_name(&manifest.name).is_some()
        || manifest.role != CapsuleRole::Content
        || manifest.capsule_type != CapsuleType::Data
        || manifest.viewer.as_deref() != Some(viewer)
        || !dir.join(&manifest.entrypoint).is_file()
    {
        return None;
    }
    if viewer_typed_frame
        && crate::setup::verify_installed_launch_closure_sync(data_dir, &manifest.name).is_err()
    {
        return None;
    }
    Some(ViewerBoundCapsule {
        name: manifest.name,
        window_policy: viewer_manifest.window_policy,
        description: manifest.description,
        viewer: viewer.to_string(),
        viewer_typed_frame,
        entrypoint: manifest.entrypoint,
        storage: manifest.permissions.storage,
        icon: manifest.icon,
    })
}

pub(crate) fn list_viewer_bound_capsules(data_dir: &Path, viewer: &str) -> Vec<ViewerBoundCapsule> {
    let Some(viewer_manifest) = launchable_viewer_manifest(data_dir, viewer) else {
        return Vec::new();
    };
    let mut capsules = BTreeMap::new();
    let installed_root = installed_capsules_root(data_dir);
    for manifest in list_active_capsule_manifests(data_dir) {
        let dir = installed_root.join(&manifest.name);
        if let Some(capsule) =
            viewer_bound_capsule(data_dir, &dir, manifest, viewer, &viewer_manifest)
        {
            capsules.insert(capsule.name.clone(), capsule);
        }
    }
    capsules.into_values().collect()
}

pub(crate) fn list_all_viewer_bound_capsules(data_dir: &Path) -> Vec<ViewerBoundCapsule> {
    let mut capsules = BTreeMap::new();
    for viewer in list_launchable_browser_capsules(data_dir)
        .into_iter()
        .filter(|capsule| capsule.role == CapsuleRole::Viewer)
        .map(|capsule| capsule.name)
    {
        for capsule in list_viewer_bound_capsules(data_dir, &viewer) {
            capsules
                .entry((capsule.viewer.clone(), capsule.name.clone()))
                .or_insert(capsule);
        }
    }
    capsules.into_values().collect()
}

pub(crate) fn resolve_viewer_bound_capsule(
    data_dir: &Path,
    name: &str,
    viewer: &str,
) -> Option<ViewerBoundCapsule> {
    let candidate = installed_active_capsule_dir(data_dir, name)?;
    let manifest = load_capsule_manifest(&candidate, name)?;
    let viewer_manifest = launchable_viewer_manifest(data_dir, viewer)?;
    viewer_bound_capsule(data_dir, &candidate, manifest, viewer, &viewer_manifest)
}

/// True when `manifest` is a Bus v2 component with the typed frame contract.
pub(crate) fn is_bus_v2_component_manifest(manifest: &CapsuleManifest) -> bool {
    manifest.is_component_capsule()
        && is_typed_frame_contract(
            manifest.runtime_abi.as_ref(),
            manifest.bus_contract.as_deref(),
        )
}

/// True when `manifest` is a Bus v2 component viewer that opens bound content
/// capsules. Documents opens authorized library URIs instead.
pub(crate) fn is_bus_v2_content_viewer_manifest(manifest: &CapsuleManifest) -> bool {
    manifest.role == CapsuleRole::Viewer
        && manifest.name != "documents"
        && is_bus_v2_component_manifest(manifest)
}

/// True when `name` is an installed Bus v2 component viewer that opens bound
/// content capsules. Documents stays on library URIs.
pub(crate) fn is_component_content_viewer(data_dir: &Path, name: &str) -> bool {
    if name == "documents" {
        return false;
    }
    let Some(dir) = installed_active_capsule_dir(data_dir, name) else {
        return false;
    };
    load_capsule_manifest(&dir, name)
        .is_some_and(|manifest| is_bus_v2_content_viewer_manifest(&manifest))
}

/// The bound content capsule a component viewer launch may receive, if the
/// signed grant names one that discovery still admits for that viewer.
pub(crate) fn viewer_launch_content_name(
    data_dir: &Path,
    viewer: &str,
    selected: &str,
) -> Option<String> {
    resolve_viewer_bound_capsule(data_dir, selected, viewer).map(|capsule| capsule.name)
}

pub(crate) fn is_viewer_capsule(data_dir: &Path, viewer: &str) -> bool {
    viewer != HOME_CAPSULE_ID && is_launchable_viewer_capsule(data_dir, viewer)
}

fn resolve_browser_capsule(data_dir: &Path, app: &str) -> Result<BrowserCapsule, StatusCode> {
    let candidate = installed_active_capsule_dir(data_dir, app).ok_or(StatusCode::NOT_FOUND)?;
    load_browser_capsule(&candidate, app).ok_or(StatusCode::NOT_FOUND)
}

fn resolve_declared_asset_capsule(
    data_dir: &Path,
    app: &str,
    requested_path: &str,
) -> Result<BrowserCapsule, StatusCode> {
    let candidate = installed_active_capsule_dir(data_dir, app).ok_or(StatusCode::NOT_FOUND)?;
    let manifest = load_capsule_manifest(&candidate, app).ok_or(StatusCode::NOT_FOUND)?;
    // Exact match only: the caller reads this same path, untrimmed.
    if !declared_content_icon_paths(&manifest)
        .into_iter()
        .any(|relative| relative == requested_path)
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let root = asset_serving_root(&candidate, &manifest.entrypoint);
    Ok(BrowserCapsule {
        root,
        entrypoint: manifest.entrypoint.clone(),
        manifest,
    })
}

fn asset_serving_root(capsule_dir: &Path, entrypoint: &str) -> PathBuf {
    match entrypoint.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => capsule_dir.join(parent),
        _ => capsule_dir.to_path_buf(),
    }
}

/// Capsules that never serve a browser document (content data, providers) may
/// still declare an icon set; only those declared variants are servable.
fn declared_content_icon_paths(manifest: &CapsuleManifest) -> Vec<String> {
    let content_data =
        manifest.role == CapsuleRole::Content && manifest.capsule_type == CapsuleType::Data;
    if !content_data && manifest.role != CapsuleRole::Provider && !manifest.is_component_capsule() {
        return Vec::new();
    }
    let prefix = format!("/apps/{}/", manifest.name);
    capsule_icon_variants(
        &manifest.name,
        &manifest.entrypoint,
        manifest.icon.as_deref(),
    )
    .iter()
    .filter_map(|variant| variant.route.strip_prefix(&prefix).map(str::to_string))
    .collect()
}

fn is_declared_content_icon_path(
    capsule: &BrowserCapsule,
    _app: &str,
    relative_path: &str,
) -> bool {
    declared_content_icon_paths(&capsule.manifest)
        .into_iter()
        .any(|path| path == relative_path)
}

async fn strict_declared_content_icon_path(
    capsule_root: &Path,
    relative_path: &str,
) -> Result<(), ()> {
    let mut current = capsule_root.to_path_buf();
    for component in Path::new(relative_path).components() {
        match component {
            std::path::Component::Normal(part) => current.push(part),
            _ => return Err(()),
        }
        let metadata = tokio::fs::symlink_metadata(&current)
            .await
            .map_err(|_| ())?;
        if metadata.file_type().is_symlink() {
            return Err(());
        }
    }
    let metadata = tokio::fs::metadata(&current).await.map_err(|_| ())?;
    if metadata.is_file() {
        Ok(())
    } else {
        Err(())
    }
}

pub(crate) fn removed_web_projection_response(app: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        format!("web_projection_removed: {app}"),
    )
        .into_response()
}

fn launchable_viewer_manifest(data_dir: &Path, viewer: &str) -> Option<CapsuleManifest> {
    let dir = installed_active_capsule_dir(data_dir, viewer)?;
    let manifest = load_capsule_manifest(&dir, viewer)?;
    if manifest.role != CapsuleRole::Viewer {
        return None;
    }
    if manifest.is_component_capsule() {
        // Documents opens authorized library URIs, not bound content capsules.
        let ready = is_bus_v2_content_viewer_manifest(&manifest)
            && dir.join(&manifest.entrypoint).is_file()
            && crate::setup::verify_installed_launch_closure_sync(data_dir, viewer).is_ok();
        return ready.then_some(manifest);
    }
    load_browser_capsule(&dir, viewer).map(|capsule| capsule.manifest)
}

fn is_launchable_viewer_capsule(data_dir: &Path, viewer: &str) -> bool {
    // The viewer HTTP handlers require a web projection even when Home
    // can launch the same role as a component.
    matches!(
        resolve_browser_capsule(data_dir, viewer),
        Ok(capsule) if capsule.manifest.role == CapsuleRole::Viewer
    )
}

fn load_browser_capsule(dir: &Path, expected_name: &str) -> Option<BrowserCapsule> {
    if removed_web_projection_name(expected_name).is_some() {
        return None;
    }
    let manifest = load_capsule_manifest(dir, expected_name)?;

    if manifest.capsule_type == CapsuleType::Data
        && manifest.entrypoint.ends_with(".html")
        && dir.join(&manifest.entrypoint).is_file()
    {
        return Some(BrowserCapsule {
            root: dir.to_path_buf(),
            entrypoint: manifest.entrypoint.clone(),
            manifest,
        });
    }

    if manifest.is_component_capsule() {
        return None;
    }

    let browser_root = dir.join("browser");
    let browser_entrypoint = browser_root.join("index.html");
    if browser_entrypoint.is_file() {
        return Some(BrowserCapsule {
            root: browser_root,
            entrypoint: "index.html".to_string(),
            manifest,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_web_projection_name_matches_case_and_keeps_ordinary_names() {
        for name in ["documents", "Documents", "DOCUMENTS"] {
            assert_eq!(
                removed_web_projection_name(name),
                Some("documents"),
                "{name}"
            );
        }
        for name in [
            "",
            ".",
            "..",
            "document",
            "documents.js",
            "documents?",
            "documents#",
            "image-viewer",
            "photo-set",
            "home-cli",
        ] {
            assert_eq!(removed_web_projection_name(name), None, "{name}");
        }
    }

    #[tokio::test]
    async fn removed_web_projections_return_named_404_and_preserve_declared_icons() {
        assert!(REMOVED_WEB_PROJECTIONS.contains(&"documents"));
        let dir = tempfile::tempdir().unwrap();
        let body = |res: Response| async move {
            let status = res.status();
            let ct = res.headers().get("content-type").cloned();
            let raw = res.into_body();
            let bytes = axum::body::to_bytes(raw, 1024).await.unwrap();
            (status, ct, bytes)
        };
        for &app in REMOVED_WEB_PROJECTIONS {
            let want = format!("web_projection_removed: {app}");
            let (st, _, b) = body(serve_browser_app_root(AxumPath(app.to_owned())).await).await;
            assert_eq!((st, b.as_ref()), (StatusCode::NOT_FOUND, want.as_bytes()));
            for path in [None, Some("index.html")] {
                let hdrs = axum::http::HeaderMap::new();
                let res = serve_browser_capsule_path(dir.path(), &hdrs, app, path).await;
                let (st, _, b) = body(res).await;
                assert_eq!((st, b.as_ref()), (StatusCode::NOT_FOUND, want.as_bytes()));
            }
        }
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/documents");
        assert!(!src.join("browser").exists());
        assert!(load_browser_capsule(&src, "documents").is_none());
        let manifest = load_capsule_manifest(&src, "documents").unwrap();
        assert!(manifest.is_component_capsule());

        #[cfg(unix)]
        {
            activate_test_capsule(dir.path(), "documents");
            let cap = dir.path().join("capsules/documents");
            fs::create_dir_all(cap.join("icons")).unwrap();
            fs::write(
                cap.join("capsule.json"),
                include_str!("../../../../../capsules/documents/capsule.json"),
            )
            .unwrap();
            fs::write(cap.join("documents.component.wasm"), b"\0asm").unwrap();
            let hdrs = test_request_headers();
            for size in [32_u32, 64, 128, 256] {
                let path = format!("icons/icon-{size}.png");
                fs::write(cap.join(&path), format!("doc-icon-{size}")).unwrap();
                let res = serve_browser_capsule_path(dir.path(), &hdrs, "documents", Some(&path));
                let (st, ct, b) = body(res.await).await;
                assert_eq!(st, StatusCode::OK);
                assert_eq!(ct.as_ref().unwrap(), "image/png");
                assert_eq!(b.as_ref(), format!("doc-icon-{size}").as_bytes());
            }
            fs::write(cap.join("icons/extra.png"), b"undeclared").unwrap();
            // A padded twin on disk: a trimmed match would serve these bytes.
            fs::write(cap.join("icons/icon-64.png "), b"padded").unwrap();
            for path in [
                None,
                Some("index.html"),
                Some("capsule.json"),
                Some("documents.component.wasm"),
                Some("icons/extra.png"),
                Some("icons/../capsule.json"),
                Some("ICONS/icon-64.png"),
                Some("icons/icon-64.png?v=1"),
                Some("icons/icon-64.png#frag"),
                Some(""),
                Some("."),
                Some(".."),
                // Only the exact declared path passes; nothing is trimmed,
                // decoded, case-folded or normalised on the way to the file.
                Some(" icons/icon-64.png"),
                Some("icons/icon-64.png "),
                Some("\ticons/icon-64.png"),
                Some("icons/icon-64.png\n"),
                Some("%20icons/icon-64.png"),
                Some("icons/icon-64.png%20"),
                Some("icons/icon-64.png/"),
                Some("icons/ICON-64.png"),
                Some("Icons/icon-64.png"),
                Some("icons//icon-64.png"),
                Some("./icons/icon-64.png"),
            ] {
                let res = serve_browser_capsule_path(dir.path(), &hdrs, "documents", path).await;
                let (st, _, b) = body(res).await;
                assert_eq!(st, StatusCode::NOT_FOUND, "{path:?}");
                assert_eq!(b.as_ref(), b"web_projection_removed: documents", "{path:?}");
            }
            let exact = Some("icons/icon-64.png");
            let res = serve_browser_capsule_path(dir.path(), &hdrs, "documents", exact).await;
            let (st, _, b) = body(res).await;
            assert_eq!((st, b.as_ref()), (StatusCode::OK, b"doc-icon-64".as_ref()));
            let icon64 = cap.join("icons/icon-64.png");
            fs::remove_file(&icon64).unwrap();
            std::os::unix::fs::symlink("../capsule.json", &icon64).unwrap();
            let linked = serve_browser_capsule_path(
                dir.path(),
                &hdrs,
                "documents",
                Some("icons/icon-64.png"),
            );
            assert_eq!(linked.await.status(), StatusCode::NOT_FOUND);
        }
    }

    #[test]
    fn removed_web_projection_legacy_viewer_is_excluded_from_discovery_and_handlers() {
        for (capsule_type, entrypoint, rel_file) in [
            ("wasm", "browser/index.html", "browser/index.html"),
            ("web-projection", "browser/index.html", "browser/index.html"),
            ("data", "index.html", "index.html"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path();
            activate_test_capsule(data, "documents");
            let doc_dir = data.join("capsules/documents");
            let file_path = doc_dir.join(rel_file);
            fs::create_dir_all(file_path.parent().unwrap()).unwrap();
            fs::write(&file_path, "<!doctype html><title>Legacy Docs</title>").unwrap();
            let mut manifest = serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "documents",
                "version": "0.1.0",
                "description": "Legacy Documents viewer",
                "author": "elastos",
                "role": "viewer",
                "type": capsule_type,
                "entrypoint": entrypoint
            });
            if capsule_type == "web-projection" {
                manifest["runtime_abi"] = serde_json::json!("elastos.runtime-projection/v1");
                manifest["bus_contract"] = serde_json::json!("elastos.runtime-projection/v1");
                manifest["execution"] = serde_json::json!("web-projection");
                manifest["projections"] = serde_json::json!(["web"]);
            }
            fs::write(
                doc_dir.join("capsule.json"),
                serde_json::to_vec_pretty(&manifest).unwrap(),
            )
            .unwrap();
            assert!(
                load_capsule_manifest(&doc_dir, "documents").is_some(),
                "legacy {capsule_type} documents fixture must pass manifest validation"
            );

            activate_test_capsule(data, "doc-note");
            let note_dir = data.join("capsules/doc-note");
            fs::create_dir_all(&note_dir).unwrap();
            fs::write(note_dir.join("note.md"), "# Note").unwrap();
            fs::write(
                note_dir.join("capsule.json"),
                serde_json::to_vec_pretty(&serde_json::json!({
                    "schema": "elastos.capsule/v1",
                    "name": "doc-note",
                    "version": "0.1.0",
                    "description": "Doc note",
                    "author": "elastos",
                    "role": "content",
                    "type": "data",
                    "viewer": "documents",
                    "entrypoint": "note.md"
                }))
                .unwrap(),
            )
            .unwrap();

            assert!(
                load_browser_capsule(&doc_dir, "documents").is_none(),
                "legacy {capsule_type} documents must not load as browser capsule"
            );
            assert!(
                resolve_browser_capsule(data, "documents").is_err(),
                "legacy {capsule_type} documents must not resolve as browser capsule"
            );
            assert!(
                !list_launchable_browser_capsules(data)
                    .iter()
                    .any(|capsule| capsule.name == "documents"),
                "legacy {capsule_type} documents must not appear in launchable discovery"
            );
            assert!(
                launchable_viewer_manifest(data, "documents").is_none(),
                "legacy {capsule_type} documents must not qualify for viewer discovery"
            );
            assert!(
                !is_launchable_viewer_capsule(data, "documents"),
                "legacy {capsule_type} documents must not qualify for viewer HTTP handlers"
            );
            assert!(
                !is_viewer_capsule(data, "documents"),
                "legacy {capsule_type} documents must not pass is_viewer_capsule"
            );
            assert!(
                list_viewer_bound_capsules(data, "documents").is_empty(),
                "legacy {capsule_type} documents must not list bound content"
            );
            assert!(
                !list_all_viewer_bound_capsules(data)
                    .iter()
                    .any(|capsule| capsule.name == "doc-note"),
                "legacy {capsule_type} documents bound content must stay hidden"
            );
            assert!(
                resolve_viewer_bound_capsule(data, "doc-note", "documents").is_none(),
                "legacy {capsule_type} documents bound content must not resolve"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        activate_test_capsule(data, "notes-viewer");
        let viewer_dir = data.join("capsules/notes-viewer");
        fs::create_dir_all(viewer_dir.join("browser")).unwrap();
        fs::write(
            viewer_dir.join("browser/index.html"),
            "<!doctype html><title>Notes</title>",
        )
        .unwrap();
        fs::write(
            viewer_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "notes-viewer",
                "version": "0.1.0",
                "description": "Legacy notes viewer",
                "author": "elastos",
                "role": "viewer",
                "type": "web-projection",
                "runtime_abi": "elastos.runtime-projection/v1",
                "bus_contract": "elastos.runtime-projection/v1",
                "execution": "web-projection",
                "projections": ["web"],
                "entrypoint": "browser/index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            load_capsule_manifest(&viewer_dir, "notes-viewer").is_some(),
            "unlisted web-projection viewer fixture must pass manifest validation"
        );
        assert!(
            load_browser_capsule(&viewer_dir, "notes-viewer").is_some(),
            "equivalent unlisted web-projection viewer must load"
        );
        assert!(
            resolve_browser_capsule(data, "notes-viewer").is_ok(),
            "equivalent unlisted web-projection viewer must resolve"
        );
        assert!(
            list_launchable_browser_capsules(data)
                .iter()
                .any(|capsule| capsule.name == "notes-viewer"),
            "equivalent unlisted web-projection viewer must appear in discovery"
        );
    }

    #[test]
    fn removed_web_projection_content_is_excluded_from_legacy_viewer_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write_test_wasm_browser_capsule(data, "notes-viewer", "Legacy notes viewer", "viewer");
        write_test_viewer_capsule(
            data,
            "documents",
            "notes-viewer",
            "index.html",
            "Legacy documents content",
        );
        write_test_viewer_capsule(
            data,
            "ordinary-note",
            "notes-viewer",
            "index.html",
            "Ordinary note content",
        );
        fs::write(
            data.join("capsules/documents/index.html"),
            "<!doctype html><title>Legacy Docs Content</title>",
        )
        .unwrap();
        fs::write(
            data.join("capsules/ordinary-note/index.html"),
            "<!doctype html><title>Ordinary Note</title>",
        )
        .unwrap();
        assert!(
            load_capsule_manifest(&data.join("capsules/documents"), "documents").is_some(),
            "documents content fixture must pass manifest validation"
        );

        let listed = list_viewer_bound_capsules(data, "notes-viewer");
        assert!(
            !listed.iter().any(|capsule| capsule.name == "documents"),
            "removed web projection name must not be listed as legacy viewer content"
        );
        assert!(
            listed.iter().any(|capsule| capsule.name == "ordinary-note"),
            "ordinary content capsule must still be listed"
        );
        assert!(
            !list_all_viewer_bound_capsules(data)
                .iter()
                .any(|capsule| capsule.name == "documents"),
            "removed web projection name must stay out of combined viewer discovery"
        );
        assert!(
            resolve_viewer_bound_capsule(data, "documents", "notes-viewer").is_none(),
            "removed web projection name must not resolve as legacy viewer content"
        );
        assert!(
            resolve_viewer_bound_capsule(data, "ordinary-note", "notes-viewer").is_some(),
            "ordinary content capsule must still resolve"
        );
        assert!(
            viewer_launch_content_name(data, "notes-viewer", "documents").is_none(),
            "removed web projection name must not resolve as launch content"
        );
        assert_eq!(
            viewer_launch_content_name(data, "notes-viewer", "ordinary-note").as_deref(),
            Some("ordinary-note")
        );
    }

    use crate::api::gateway::WALLET_WALLETCONNECT_CAPSULE_ID;
    use std::fs;

    fn test_request_headers() -> axum::http::HeaderMap {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::HOST, "localhost:61180".parse().unwrap());
        headers
    }

    fn activate_test_capsule(data_dir: &Path, name: &str) {
        fs::write(data_dir.join("config.toml"), "dev_mode = true").unwrap();
        let path = data_dir.join("components.json");
        let mut components = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "external": {},
                    "capsules": {},
                    "profiles": {}
                })
            });
        components["external"][name] = serde_json::json!({
            "install_path": format!("capsules/{name}"),
            "platforms": {}
        });
        fs::write(path, serde_json::to_vec_pretty(&components).unwrap()).unwrap();
    }

    fn write_test_browser_capsule(data_dir: &Path, name: &str, description: &str, role: &str) {
        activate_test_capsule(data_dir, name);
        let capsule_dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(&capsule_dir).unwrap();
        fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": name,
                "version": "0.1.0",
                "description": description,
                "author": "elastos",
                "role": role,
                "type": "data",
                "entrypoint": "index.html"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(capsule_dir.join("index.html"), "<!doctype html>").unwrap();
    }

    fn write_test_wasm_browser_capsule(data_dir: &Path, name: &str, description: &str, role: &str) {
        activate_test_capsule(data_dir, name);
        let capsule_dir = data_dir.join("capsules").join(name);
        let browser_dir = capsule_dir.join("browser");
        fs::create_dir_all(&browser_dir).unwrap();
        fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": name,
                "version": "0.1.0",
                "description": description,
                "author": "elastos",
                "role": role,
                "type": "wasm",
                "entrypoint": format!("{name}.wasm")
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(browser_dir.join("index.html"), "<!doctype html>").unwrap();
    }

    fn write_test_viewer_capsule(
        data_dir: &Path,
        name: &str,
        viewer: &str,
        entrypoint: &str,
        description: &str,
    ) {
        activate_test_capsule(data_dir, name);
        let capsule_dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(&capsule_dir).unwrap();
        fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": name,
                "version": "0.1.0",
                "description": description,
                "author": "elastos",
                "role": "content",
                "type": "data",
                "entrypoint": entrypoint,
                "viewer": viewer,
                "permissions": {
                    "storage": ["localhost://Users/self/.AppData/LocalHost/GBA/test/*"]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        if let Some(parent) = capsule_dir.join(entrypoint).parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(capsule_dir.join(entrypoint), "rom-data").unwrap();
    }

    fn write_test_bus_v2_component(data_dir: &Path, name: &str, role: &str) {
        activate_test_capsule(data_dir, name);
        let dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(&dir).unwrap();
        let entry = format!("{name}.component.wasm");
        let manifest = serde_json::json!({
            "schema": "elastos.capsule/v1", "name": name, "version": "0.1.0",
            "author": "elastos", "role": role, "type": "wasm",
            "runtime_abi": "elastos.component/v1", "execution": "component",
            "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
            "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
            "entrypoint": entry
        });
        fs::write(dir.join("capsule.json"), manifest.to_string()).unwrap();
        fs::write(dir.join(entry), b"\0asm").unwrap();
    }

    fn write_test_icon_content_capsule(
        data_dir: &Path,
        name: &str,
        viewer: &str,
        entrypoint: &str,
        icon: &str,
    ) {
        write_test_viewer_capsule(data_dir, name, viewer, entrypoint, "Content with icons");
        let capsule_dir = data_dir.join("capsules").join(name);
        let manifest = serde_json::json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "description": "Content with icons",
            "author": "elastos",
            "role": "content",
            "type": "data",
            "entrypoint": entrypoint,
            "viewer": viewer,
            "icon": icon,
            "permissions": {
                "storage": ["localhost://Users/self/.AppData/LocalHost/GBA/test/*"]
            }
        });
        fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let icon_dir = capsule_dir.join(icon);
        fs::create_dir_all(&icon_dir).unwrap();
        for size in [32_u32, 64, 128, 256] {
            fs::write(
                icon_dir.join(format!("icon-{size}.png")),
                format!("icon-{size}"),
            )
            .unwrap();
        }
    }

    #[cfg(unix)]
    fn write_test_icon_provider_capsule(data_dir: &Path, name: &str, icon: &str) {
        activate_test_capsule(data_dir, name);
        let capsule_dir = data_dir.join("capsules").join(name);
        fs::create_dir_all(&capsule_dir).unwrap();
        fs::write(
            capsule_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": name,
                "version": "0.1.0",
                "description": "Service with icons",
                "author": "elastos",
                "role": "provider",
                "type": "microvm",
                "entrypoint": "rootfs.ext4",
                "provides": "elastos://model/*",
                "authority": {
                    "reason": "Test provider.",
                    "capabilities": [
                        { "resource": "elastos://model/*", "actions": ["read"], "operations": ["offers_list"] }
                    ],
                    "audit_events": ["model.offers_list"]
                },
                "icon": icon,
                "permissions": {}
            }))
            .unwrap(),
        )
        .unwrap();
        let icon_dir = capsule_dir.join(icon);
        fs::create_dir_all(&icon_dir).unwrap();
        for size in [32_u32, 64, 128, 256] {
            fs::write(
                icon_dir.join(format!("icon-{size}.png")),
                format!("icon-{size}"),
            )
            .unwrap();
        }
    }

    fn write_test_components_manifest(data_dir: &Path, names: &[&str]) {
        fs::write(data_dir.join("config.toml"), "dev_mode = true").unwrap();
        let external = names
            .iter()
            .map(|name| {
                (
                    (*name).to_string(),
                    serde_json::json!({
                        "install_path": format!("capsules/{name}"),
                        "platforms": {
                            "*": {
                                "release_path": format!("{name}.tar.gz"),
                                "extract_path": name,
                                "install_path": format!("capsules/{name}")
                            }
                        }
                    }),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "schema": "elastos.components/v1",
                "capsules": {},
                "external": external,
                "profiles": {}
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn versioned_static_assets_are_cacheable_and_documents_stay_unstored() {
        assert!(browser_capsule_versioned_static_asset(
            "browser.js",
            Some("v=browser-20260907c")
        ));
        assert_eq!(
            browser_capsule_cache_control("browser.js", Some("v=browser-20260907c")),
            BROWSER_VERSIONED_ASSET_CACHE_CONTROL
        );
        assert!(
            !BROWSER_VERSIONED_ASSET_CACHE_CONTROL.contains("immutable"),
            "versioned assets must revalidate; they must not stay cached for a year"
        );
        assert!(
            !BROWSER_VERSIONED_ASSET_CACHE_CONTROL.contains("31536000"),
            "versioned assets must revalidate; they must not stay cached for a year"
        );
        assert!(BROWSER_VERSIONED_ASSET_CACHE_CONTROL.contains("must-revalidate"));
        assert_eq!(
            browser_capsule_cache_control("index.html", Some("v=browser-20260907c")),
            BROWSER_CAPSULE_CACHE_CONTROL
        );
        assert_eq!(
            browser_capsule_cache_control("browser.js", None),
            BROWSER_CAPSULE_CACHE_CONTROL
        );
    }

    #[test]
    fn versioned_asset_etag_changes_when_bytes_change() {
        let first = browser_capsule_etag(b"browser.js v1");
        let second = browser_capsule_etag(b"browser.js v2");
        assert!(first.starts_with('"') && first.ends_with('"'));
        assert_ne!(first, second);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::IF_NONE_MATCH, first.parse().unwrap());
        assert!(if_none_match_contains(&headers, &first));
        assert!(!if_none_match_contains(&headers, &second));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn versioned_static_assets_revalidate_by_etag() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "test-browser", "Browser test", "app");
        fs::write(
            data_dir.path().join("capsules/test-browser/browser.js"),
            "export const version = 1;\n",
        )
        .unwrap();
        let first = serve_browser_capsule_asset(
            data_dir.path(),
            &test_request_headers(),
            "test-browser",
            Some("browser.js"),
            Some("v=browser-20260907c"),
        )
        .await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(
            first
                .headers()
                .get("cache-control")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_VERSIONED_ASSET_CACHE_CONTROL)
        );
        let etag = first
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .unwrap()
            .to_string();
        let mut headers = test_request_headers();
        headers.insert(axum::http::header::IF_NONE_MATCH, etag.parse().unwrap());
        let again = serve_browser_capsule_asset(
            data_dir.path(),
            &headers,
            "test-browser",
            Some("browser.js"),
            Some("v=browser-20260907c"),
        )
        .await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        fs::write(
            data_dir.path().join("capsules/test-browser/browser.js"),
            "export const version = 2;\n",
        )
        .unwrap();
        let changed = serve_browser_capsule_asset(
            data_dir.path(),
            &headers,
            "test-browser",
            Some("browser.js"),
            Some("v=browser-20260907c"),
        )
        .await;
        assert_eq!(changed.status(), StatusCode::OK);
        assert_ne!(
            changed
                .headers()
                .get("etag")
                .and_then(|value| value.to_str().ok()),
            Some(etag.as_str())
        );
    }

    /// DEMO-ISSUES A: the Elacity Player attaches every protected video
    /// through `URL.createObjectURL(MediaSource)` (player.js:1041-1043). Its
    /// document is served by the viewer branch, not the generic app path
    /// above, so it needs `blob:` in its own `media-src` or the browser
    /// refuses the load and the Player shows "Playback failed.".
    #[cfg(unix)]
    #[tokio::test]
    async fn player_document_lets_media_play_from_blob_urls() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(data_dir.path(), "elacity-player", "Viewer", "viewer");
        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "elacity-player",
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_string();
        let media = policy
            .split(';')
            .map(str::trim)
            .find(|directive| directive.starts_with("media-src "))
            .unwrap_or_else(|| panic!("player policy has no media-src: {policy}"));
        assert!(
            media.split_whitespace().any(|source| source == "blob:"),
            "the Player's media-src must allow blob: for its MediaSource: {media}"
        );
        assert!(
            !media.contains('*') && !media.contains("data:"),
            "media-src must stay narrow: {media}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cached_svg_documents_keep_the_opaque_script_policy_on_revalidation() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "test-browser", "Browser test", "app");
        fs::write(
            data_dir.path().join("capsules/test-browser/probe.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script href="probe.js"/></svg>"#,
        )
        .unwrap();
        let mut headers = test_request_headers();
        let first = serve_browser_capsule_asset(
            data_dir.path(),
            &headers,
            "test-browser",
            Some("probe.svg"),
            Some("v=browser-fixture"),
        )
        .await;
        assert_eq!(first.status(), StatusCode::OK);
        let policy = first.headers()["content-security-policy"].clone();
        assert!(policy
            .to_str()
            .unwrap()
            .contains("script-src 'self' 'wasm-unsafe-eval' http://localhost:61180;"));
        assert!(policy.to_str().unwrap().starts_with("sandbox "));
        assert!(!policy.to_str().unwrap().contains("allow-same-origin"));
        assert!(policy
            .to_str()
            .unwrap()
            .starts_with("sandbox allow-scripts allow-forms allow-downloads; "));
        assert!(!policy.to_str().unwrap().contains("allow-popups"));
        headers.insert("if-none-match", first.headers()["etag"].clone());
        let cached = serve_browser_capsule_asset(
            data_dir.path(),
            &headers,
            "test-browser",
            Some("probe.svg"),
            Some("v=browser-fixture"),
        )
        .await;
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(cached.headers()["content-security-policy"], policy);
    }

    #[test]
    fn resolves_installed_data_browser_capsule() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "data-viewer", "Data viewer", "viewer");

        let capsule = resolve_browser_capsule(data_dir.path(), "data-viewer").unwrap();
        assert_eq!(capsule.manifest.name, "data-viewer");
        assert_eq!(capsule.entrypoint, "index.html");
    }

    #[test]
    fn resolves_browser_surface_for_non_data_capsule() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(data_dir.path(), "test-home", "Home", "app");

        let capsule = resolve_browser_capsule(data_dir.path(), "test-home").unwrap();
        assert_eq!(capsule.manifest.name, "test-home");
        assert_eq!(capsule.entrypoint, "index.html");
        assert!(capsule.root.ends_with("capsules/test-home/browser"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn home_document_sends_referrer_only_to_its_own_origin() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(data_dir.path(), "home", "Home", "app");
        write_test_wasm_browser_capsule(data_dir.path(), "system", "System", "app");
        for (app, expected) in [("home", "same-origin"), ("system", "no-referrer")] {
            let response =
                serve_browser_capsule_path(data_dir.path(), &test_request_headers(), app, None)
                    .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["referrer-policy"], expected);
        }
    }

    #[test]
    fn resolves_installed_browser_capsule_before_dev_tree_copy() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(
            data_dir.path(),
            "gba-emulator",
            "Installed browser copy",
            "viewer",
        );

        let capsule = resolve_browser_capsule(data_dir.path(), "gba-emulator").unwrap();
        assert_eq!(
            capsule.root,
            data_dir.path().join("capsules").join("gba-emulator")
        );
        assert_eq!(
            capsule.manifest.description.as_deref(),
            Some("Installed browser copy")
        );
    }

    #[test]
    fn source_only_capsules_are_not_apps_or_viewer_content() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_components_manifest(data_dir.path(), &["browser", "gba-emulator", "gba-ucity"]);

        assert!(resolve_browser_capsule(data_dir.path(), "browser").is_err());
        assert!(resolve_browser_capsule(data_dir.path(), "gba-emulator").is_err());
        assert!(
            resolve_viewer_bound_capsule(data_dir.path(), "gba-ucity", "gba-emulator").is_none()
        );
        assert!(list_launchable_browser_capsules(data_dir.path()).is_empty());
    }

    #[cfg(unix)]
    fn signed_browser_fixture(
        requires: serde_json::Value,
    ) -> (
        crate::installed_release::tests::Fixture,
        crate::capsule_record::AdmittedRow,
    ) {
        let archive = crate::setup::tests::pack_manifest(
            &serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "browser-fixture",
                "version": "0.1.0",
                "description": "Browser admission fixture",
                "author": "elastos",
                "role": "app",
                "type": "data",
                "entrypoint": "index.html",
                "requires": requires,
            }),
            &[
                ("index.html", b"<!doctype html>"),
                ("app.js", b"// fixture\n"),
            ],
        );
        crate::setup::release_closure_tests::install_browser_admission_fixture(
            "browser-fixture",
            archive,
        )
    }

    #[cfg(unix)]
    async fn assert_browser_admission_refusal(data: &Path) {
        for asset in [None, Some("app.js")] {
            let response =
                serve_browser_capsule_path(data, &test_request_headers(), "browser-fixture", asset)
                    .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{asset:?}");
            assert!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap()
                    .is_empty(),
                "{asset:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsules_require_a_trusted_release_outside_source_home() {
        let data = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data.path(), "browser-fixture", "Browser test", "app");
        fs::write(
            data.path().join("capsules/browser-fixture/app.js"),
            "// fixture",
        )
        .unwrap();
        fs::write(data.path().join("config.toml"), "dev_mode = false").unwrap();
        assert_browser_admission_refusal(data.path()).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsules_verify_signed_pages_and_assets() {
        let (home, _) = signed_browser_fixture(serde_json::json!([]));
        let page = home.data.join("capsules/browser-fixture/index.html");
        fs::write(&page, b"<!doctype htmL>").unwrap();
        assert_browser_admission_refusal(&home.data).await;
        fs::write(page, b"<!doctype html>").unwrap();

        for (asset, expected) in [
            (None, b"<!doctype html>".as_slice()),
            (Some("app.js"), b"// fixture\n".as_slice()),
            (Some("app.js"), b"// fixture\n".as_slice()),
        ] {
            let response = serve_browser_capsule_path(
                &home.data,
                &test_request_headers(),
                "browser-fixture",
                asset,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK, "{asset:?}");
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap(),
                expected
            );
        }

        fs::write(
            home.data.join("capsules/browser-fixture/app.js"),
            b"// fixturE\n",
        )
        .unwrap();
        assert_browser_admission_refusal(&home.data).await;
    }

    /// Home starts Runtime as soon as it sets the shell iframe's URL. Publish
    /// its coordinates between the two checks of the same script request.
    #[cfg(unix)]
    #[tokio::test]
    async fn installed_home_gui_serves_shell_script_while_runtime_publishes_coordinates() {
        use std::os::unix::fs::PermissionsExt;

        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home-gui");
        let archive = crate::setup::tests::pack_tree(&source, "pkg");
        let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
            "home-gui", archive,
        );
        let data = &home.data;
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        crate::setup::wait_until_browser_stamps_are_stable(data);
        let headers = test_request_headers();
        let page = serve_browser_capsule_path(data, &headers, "home-gui", None).await;
        assert_eq!(page.status(), StatusCode::OK);
        let script = "home-gui-shell.js";
        let path = data.join("capsules/home-gui/browser").join(script);
        let expected = fs::read(source.join("browser").join(script)).unwrap();
        let admission = crate::setup::admit_browser_capsule_folder(data, "home-gui")
            .await
            .unwrap();
        fs::write(crate::runtime_control::home_runtime_coord_path(data), b"{}").unwrap();
        let bytes = admission
            .read_asset(path.clone())
            .await
            .expect("GET /apps/home-gui/home-gui-shell.js must survive Runtime startup");
        assert_eq!(bytes, expected);

        // A change to the root's own permissions still invalidates the read.
        let admission = crate::setup::admit_browser_capsule_folder(data, "home-gui")
            .await
            .unwrap();
        let original = fs::metadata(data).unwrap().permissions();
        fs::set_permissions(data, fs::Permissions::from_mode(0o500)).unwrap();
        let refused = admission.read_asset(path.clone()).await;
        fs::set_permissions(data, original).unwrap();
        assert!(refused.is_err());

        fs::write(path, b"changed").unwrap();
        let response = serve_browser_capsule_asset(
            data,
            &headers,
            "home-gui",
            Some(script),
            Some("v=home-20261110a"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap()
            .is_empty());
    }

    /// Asset reads of an unchanged signed app reuse its signed closure judgment.
    /// The snapshot is cached once stamps leave the current coarse tick.
    #[cfg(unix)]
    #[tokio::test]
    async fn browser_asset_hits_reuse_the_signed_closure_judgment() {
        let (home, _) = signed_browser_fixture(serde_json::json!([]));
        crate::setup::wait_until_browser_stamps_are_stable(&home.data);
        let serve = |asset| {
            let data = home.data.clone();
            async move {
                serve_browser_capsule_path(&data, &test_request_headers(), "browser-fixture", asset)
                    .await
            }
        };
        let first = serve(None).await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(first.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            b"<!doctype html>".as_slice()
        );
        let judgments = crate::setup::browser_admission_judgments_under(&home.data);
        assert!(judgments > 0, "the first serve did not judge the closure");
        for _ in 0..3 {
            for (asset, expected) in [
                (None, b"<!doctype html>".as_slice()),
                (Some("app.js"), b"// fixture\n".as_slice()),
            ] {
                let response = serve(asset).await;
                assert_eq!(response.status(), StatusCode::OK, "{asset:?}");
                assert_eq!(
                    axum::body::to_bytes(response.into_body(), 4096)
                        .await
                        .unwrap(),
                    expected
                );
            }
        }
        assert_eq!(
            crate::setup::browser_admission_judgments_under(&home.data),
            judgments,
            "unchanged asset requests repeated signed closure admission"
        );
    }

    /// Host symlinks on release inputs are not a cache key. `/home/` still serves.
    /// The signed binary path stays a regular file: the release reader refuses a
    /// symlink there.
    #[cfg(unix)]
    #[tokio::test]
    async fn home_route_serves_when_config_and_sources_are_symlinks() {
        use std::os::unix::fs::symlink;
        let archive = crate::setup::tests::pack_manifest(
            &serde_json::json!({
                "schema": "elastos.capsule/v1",
                "name": "home",
                "version": "0.1.0",
                "description": "Home admission fixture",
                "author": "elastos",
                "role": "app",
                "type": "data",
                "entrypoint": "index.html",
            }),
            &[("index.html", b"<!doctype html><p>Home</p>")],
        );
        let (home, _) =
            crate::setup::release_closure_tests::install_browser_admission_fixture("home", archive);
        let config_target = home.data.join("config-target.toml");
        std::fs::write(&config_target, "dev_mode = false\n").unwrap();
        symlink(&config_target, home.data.join("config.toml")).unwrap();
        let sources = home.data.join("sources.json");
        let sources_target = home.data.join("sources-target.json");
        std::fs::rename(&sources, &sources_target).unwrap();
        symlink(&sources_target, &sources).unwrap();

        let state = crate::api::gateway::GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
            cache_dir: home.data.clone(),
            data_dir: home.data.clone(),
        };
        let page = || {
            let state = state.clone();
            async move { serve_home_index(axum::extract::State(state), test_request_headers()).await }
        };
        for _ in 0..2 {
            let response = page().await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap()
                    .as_ref(),
                b"<!doctype html><p>Home</p>".as_slice()
            );
        }
        std::fs::write(
            home.data.join("capsules/home/index.html"),
            b"<!doctype html><p>HomE</p>",
        )
        .unwrap();
        let response = page().await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsules_refuse_linked_inputs_outside_the_home() {
        use std::os::unix::fs::symlink;

        for input in ["config.toml", "sources.json"] {
            let (home, _) = signed_browser_fixture(serde_json::json!([]));
            let outside = tempfile::tempdir().unwrap();
            let path = home.data.join(input);
            let target = outside.path().join(input);
            if input == "sources.json" {
                fs::rename(&path, &target).unwrap();
            } else {
                fs::write(&target, "dev_mode = false").unwrap();
            }
            symlink(target, path).unwrap();
            assert_browser_admission_refusal(&home.data).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsules_require_the_release_publisher() {
        let (mut home, _) = signed_browser_fixture(serde_json::json!([]));
        assert_eq!(
            serve_browser_capsule_path(
                &home.data,
                &test_request_headers(),
                "browser-fixture",
                None
            )
            .await
            .status(),
            StatusCode::OK
        );
        home.trust_fixture_publisher(crate::crypto::encode_signing_key_did(
            &ed25519_dalek::SigningKey::from_bytes(&[81; 32]),
        ));
        assert_browser_admission_refusal(&home.data).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsules_require_release_membership_for_dependencies() {
        let (home, _) = signed_browser_fixture(serde_json::json!([
            {"name":"absent-dependency","kind":"capsule"}
        ]));
        let error =
            match crate::setup::admit_browser_capsule_folder(&home.data, "browser-fixture").await {
                Ok(_) => panic!("unpinned requirement was admitted"),
                Err(error) => error,
            };
        // A missing member is refused by the signed release before a pin code
        // exists. The empty page and asset responses below are that refusal.
        let text = format!("{error:#}");
        assert!(
            text.contains("absent-dependency is not in the signed release"),
            "{text}"
        );
        assert_browser_admission_refusal(&home.data).await;
    }

    /// `GET /apps/{name}/` for a capsule whose manifest pins a requirement:
    /// no route and no bytes, for a data capsule and for a wasm capsule's
    /// browser files. Each is served before the pin is added (the control).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pinned_manifest_gets_no_browser_route_and_no_bytes() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "pinned-data", "Pinned data", "app");
        write_test_wasm_browser_capsule(data_dir.path(), "pinned-wasm", "Pinned wasm", "app");
        for name in ["pinned-data", "pinned-wasm"] {
            let served = || async {
                serve_browser_capsule_path(data_dir.path(), &test_request_headers(), name, None)
                    .await
            };
            assert_eq!(served().await.status(), StatusCode::OK, "{name}");

            let manifest_path = data_dir
                .path()
                .join("capsules")
                .join(name)
                .join("capsule.json");
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
            manifest["requires"] = serde_json::json!([{
                "name": "viewer", "kind": "capsule",
                "cid": "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"
            }]);
            fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            let response = served().await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{name}");
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(&body[..], b"Browser capsule not found", "{name}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsule_documents_allow_isolated_home_embedding() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "test-browser", "Browser test", "app");

        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "test-browser",
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(
            headers
                .get("cross-origin-opener-policy")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_COOP)
        );
        assert_eq!(
            headers
                .get("cross-origin-embedder-policy")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_COEP)
        );
        assert_eq!(
            headers
                .get("cross-origin-resource-policy")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_DOCUMENT_CORP)
        );
        let csp = headers
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok())
            .unwrap();
        assert!(csp.starts_with("sandbox "));
        assert!(!csp.contains("allow-same-origin"));
        assert!(!csp.contains("frame-ancestors"));
    }

    // KT2 A5: the kit's browser stand-in (`examples/capsule-kit/surface/stand-in.mjs`)
    // serves an app document with the headers Runtime sends. This pins the
    // stand-in's header map, read out of its source line by line, to the
    // response the production path builds; a drift on either side fails here
    // naming the header. A plant may point `KT2_STAND_IN` at a copy.
    #[cfg(unix)]
    const STAND_IN_TEST_HOST: &str = "localhost:61180";
    #[cfg(unix)]
    const STAND_IN_DOCUMENT: &str = "index.html";

    #[cfg(unix)]
    fn stand_in_source_path() -> PathBuf {
        std::env::var_os("KT2_STAND_IN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../examples/capsule-kit/surface/stand-in.mjs")
            })
    }

    #[cfg(unix)]
    fn stand_in_line_index(lines: &[&str], wanted: &str, context: &str) -> usize {
        lines
            .iter()
            .position(|line| line.trim() == wanted)
            .unwrap_or_else(|| panic!("{context}: no line `{wanted}`"))
    }

    /// One JavaScript string literal, without escapes (the stand-in has none).
    #[cfg(unix)]
    fn stand_in_string(expression: &str, context: &str) -> String {
        let expression = expression.trim();
        let quote = expression
            .chars()
            .next()
            .filter(|quote| matches!(quote, '"' | '\''))
            .unwrap_or_else(|| panic!("{context}: expected a quoted string, got `{expression}`"));
        let body = expression
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
            .unwrap_or_else(|| panic!("{context}: unterminated string `{expression}`"));
        assert!(
            !body.contains('\\') && !body.contains(quote),
            "{context}: unsupported escape in `{expression}`"
        );
        body.to_string()
    }

    /// `"key": value,` from one line of a literal object map.
    #[cfg(unix)]
    fn stand_in_entry(line: &str) -> (&str, &str) {
        let line = line.trim().trim_end_matches(',');
        let (key, value) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("stand-in map line `{line}`: expected `\"key\": value`"));
        (key.trim(), value.trim())
    }

    #[cfg(unix)]
    fn stand_in_quoted_entries(body: &str, entries: &mut Vec<(String, String)>, context: &str) {
        for entry in body.split(',') {
            let (key, value) = stand_in_entry(entry);
            entries.push((
                stand_in_string(key, context),
                stand_in_string(value, context),
            ));
        }
    }

    /// A template literal: plain text plus `${origin}` and `${request.headers.host}`.
    #[cfg(unix)]
    fn stand_in_template(expression: &str, origin: &str, host: &str, context: &str) -> String {
        let expression = expression.trim();
        let body = expression
            .strip_prefix('`')
            .and_then(|rest| rest.strip_suffix('`'))
            .unwrap_or_else(|| {
                panic!("{context}: expected a template literal, got `{expression}`")
            });
        let mut out = String::new();
        let mut at = 0;
        while at < body.len() {
            if body.as_bytes()[at] == b'$' && body.as_bytes().get(at + 1) == Some(&b'{') {
                let end = body[at..]
                    .find('}')
                    .map(|offset| at + offset)
                    .unwrap_or_else(|| panic!("{context}: unterminated `${{`"));
                match body[at + 2..end].trim() {
                    "origin" => out.push_str(origin),
                    "request.headers.host" => out.push_str(host),
                    other => {
                        panic!("{context}: unknown template expression `${{{other}}}`")
                    }
                }
                at = end + 1;
            } else {
                let ch = body[at..].chars().next().unwrap();
                out.push(ch);
                at += ch.len_utf8();
            }
        }
        out
    }

    /// `types[name.split(".").pop()]` for the served document.
    #[cfg(unix)]
    fn stand_in_types_lookup(lines: &[&str], document: &str) -> String {
        let line = lines
            .iter()
            .find(|line| line.trim().starts_with("const types = {"))
            .unwrap_or_else(|| panic!("stand-in: no `const types = {{` declaration"));
        let object = line
            .trim()
            .strip_prefix("const types = {")
            .and_then(|rest| rest.strip_suffix("};"))
            .unwrap_or_else(|| panic!("stand-in `types`: expected a one-line object, got `{line}`"))
            .trim();
        let extension = document
            .rsplit('.')
            .next()
            .unwrap_or_else(|| panic!("stand-in document `{document}` has no extension"));
        for entry in object.split(',') {
            let (key, value) = entry
                .split_once(':')
                .unwrap_or_else(|| panic!("stand-in `types` entry `{entry}`: no `:`"));
            let key = key.trim();
            if key == extension {
                return stand_in_string(value, &format!("stand-in `types` `{key}`"));
            }
        }
        panic!("stand-in `types` has no `{extension}` entry")
    }

    /// An object the served header map is built from is written only where it is
    /// declared. Anywhere in the stand-in, `name[...] =`, `name.x =`, a bare
    /// `name =`, `delete name...` or `Object.assign(name` fails here by name, so
    /// the pin cannot read one value while another is served.
    #[cfg(unix)]
    fn stand_in_never_mutated(lines: &[&str], name: &str, context: &str) {
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
        let declaration = format!("const {name} =");
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            let bytes = trimmed.as_bytes();
            let mut from = 0;
            while let Some(found) = trimmed[from..].find(name) {
                let at = from + found;
                from = at + name.len();
                let before = at.checked_sub(1).map(|i| bytes[i]);
                if matches!(before, Some(c) if word(c) || c == b'.') {
                    continue;
                }
                if matches!(bytes.get(from), Some(&c) if word(c)) {
                    continue;
                }
                let head = trimmed[..at].trim_end();
                let mutated_by_prefix =
                    head.ends_with("delete") || head.ends_with("Object.assign(");
                // Skip one `[...]` or `.ident` after the name, then look for a lone `=`.
                let mut rest = trimmed[from..].trim_start();
                if let Some(after) = rest.strip_prefix('[') {
                    rest = after
                        .split_once(']')
                        .map(|(_, tail)| tail)
                        .unwrap_or("")
                        .trim_start();
                } else if let Some(after) = rest.strip_prefix('.') {
                    let end = after.bytes().position(|c| !word(c)).unwrap_or(after.len());
                    rest = after[end..].trim_start();
                }
                let assigned =
                    rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>");
                let is_declaration = trimmed.starts_with(&declaration) && head == "const";
                assert!(
                    is_declaration || !(assigned || mutated_by_prefix),
                    "{context}: stand-in line {} `{trimmed}` writes `{name}` after its declaration; \
                     the pin reads the declared value",
                    index + 1
                );
            }
        }
    }

    #[cfg(unix)]
    fn stand_in_spread(
        lines: &[&str],
        name: &str,
        entries: &mut Vec<(String, String)>,
        context: &str,
    ) {
        stand_in_never_mutated(lines, name, context);
        let opener = format!("const {name} = {{");
        let start = lines
            .iter()
            .position(|line| line.trim().starts_with(&opener))
            .unwrap_or_else(|| panic!("{context}: spread `...{name}` has no `{opener}`"));
        let line = lines[start].trim();
        let body = line.strip_prefix(&opener).unwrap();
        if let Some(inline) = body.strip_suffix("};") {
            stand_in_quoted_entries(inline, entries, context);
            return;
        }
        let end = start
            + lines[start + 1..]
                .iter()
                .position(|line| line.trim() == "};")
                .unwrap_or_else(|| panic!("{context}: `{name}` has no closing `}};`"))
            + 1;
        for line in &lines[start + 1..end] {
            let (key, value) = stand_in_entry(line);
            entries.push((
                stand_in_string(key, context),
                stand_in_string(value, context),
            ));
        }
    }

    #[cfg(unix)]
    fn stand_in_header_map(source: &str, origin: &str, host: &str) -> Vec<(String, String)> {
        let lines: Vec<&str> = source.lines().collect();
        let start = stand_in_line_index(&lines, "const headers = {", "stand-in header map");
        let end = start
            + lines[start + 1..]
                .iter()
                .position(|line| line.trim() == "};")
                .unwrap_or_else(|| panic!("stand-in header map: no closing `}};`"))
            + 1;
        let mut entries = Vec::new();
        for line in &lines[start + 1..end] {
            let line = line.trim();
            if let Some(name) = line.strip_prefix("...") {
                let name = name.trim_end_matches(',').trim();
                stand_in_spread(&lines, name, &mut entries, "stand-in header map");
                continue;
            }
            let (key, value) = stand_in_entry(line);
            let key = stand_in_string(key, &format!("stand-in map key `{key}`"));
            let context = format!("stand-in header `{key}`");
            let value = if value == "types[name.split(\".\").pop()]" {
                stand_in_never_mutated(&lines, "types", &context);
                stand_in_types_lookup(&lines, STAND_IN_DOCUMENT)
            } else if value.starts_with('`') {
                stand_in_template(value, origin, host, &context)
            } else {
                stand_in_string(value, &context)
            };
            entries.push((key, value));
        }

        // The document's CSP is assigned into the same map right after it.
        let assignment = "headers[\"content-security-policy\"] =";
        let mut index = stand_in_line_index(&lines, assignment, "stand-in header map") + 1;
        let mut csp = String::new();
        loop {
            let line = lines
                .get(index)
                .unwrap_or_else(|| panic!("stand-in content-security-policy: no closing `;`"))
                .trim();
            let (piece, done) = if let Some(piece) = line.strip_suffix('+') {
                (piece, false)
            } else if let Some(piece) = line.strip_suffix(';') {
                (piece, true)
            } else {
                panic!("stand-in content-security-policy line `{line}`: expected `+` or `;`");
            };
            csp.push_str(&stand_in_template(
                piece,
                origin,
                host,
                "stand-in content-security-policy",
            ));
            index += 1;
            if done {
                break;
            }
        }
        entries.push(("content-security-policy".to_string(), csp));
        stand_in_headers_written_once(&lines, start, assignment);
        stand_in_origin_and_setters(&lines);
        entries
    }

    /// `origin` feeds the served CSP: the stand-in declares it on exactly one line,
    /// as the template the pin substitutes, and never writes it again. The stand-in
    /// never calls `setHeader`, `appendHeader` or `setHeaders`, which would add a
    /// header to the document that the map does not show.
    #[cfg(unix)]
    fn stand_in_origin_and_setters(lines: &[&str]) {
        let origin = "const origin = `http://${request.headers.host}`;";
        let declared = lines
            .iter()
            .filter(|line| line.trim().starts_with("const origin ="))
            .count();
        assert_eq!(
            declared, 1,
            "stand-in: `const origin =` appears {declared} times; it must be exactly one"
        );
        assert!(
            lines.iter().any(|line| line.trim() == origin),
            "stand-in: `origin` is not declared as `{origin}`"
        );
        stand_in_never_mutated(lines, "origin", "stand-in origin");
        if let Some((index, line)) = lines.iter().enumerate().find(|(_, line)| {
            ["setHeader", "appendHeader", "setHeaders"]
                .iter()
                .any(|setter| line.contains(setter))
        }) {
            panic!(
                "stand-in line {} `{}` sets a header outside the map; served headers go only through it",
                index + 1,
                line.trim()
            );
        }
    }

    /// The map read above is the one served: from `const headers = {` to
    /// `response.writeHead(200, headers);`, the stand-in names its `headers`
    /// variable only in the literal, the one CSP assignment and that call. Any
    /// other write to the map, or a different map handed to `writeHead`, fails
    /// here by name, so the pin cannot miss a later change.
    #[cfg(unix)]
    fn stand_in_headers_written_once(lines: &[&str], start: usize, assignment: &str) {
        let served = "response.writeHead(200, headers);";
        let end = start
            + lines[start..]
                .iter()
                .position(|line| line.trim() == served)
                .unwrap_or_else(|| panic!("stand-in: no `{served}` after its header map"));
        let assignments = lines[start..=end]
            .iter()
            .filter(|line| line.trim().starts_with(assignment))
            .count();
        assert_eq!(
            assignments, 1,
            "stand-in: `{assignment}` appears {assignments} times before `{served}`; the pin \
             reads one, so it must be exactly one"
        );
        for (offset, line) in lines[start..=end].iter().enumerate() {
            let trimmed = line.trim();
            if offset == 0 || trimmed == served || trimmed.starts_with(assignment) {
                continue;
            }
            let bytes = trimmed.as_bytes();
            let mut from = 0;
            while let Some(found) = trimmed[from..].find("headers") {
                let at = from + found;
                let before = at.checked_sub(1).map(|i| bytes[i]);
                let after = bytes.get(at + "headers".len()).copied();
                let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
                let names_the_map = !matches!(before, Some(c) if word(c) || c == b'.')
                    && !matches!(after, Some(c) if word(c));
                assert!(
                    !names_the_map,
                    "stand-in line {}: `{trimmed}` names the served header map outside its \
                     literal, its CSP assignment and `{served}`",
                    start + offset + 1
                );
                from = at + "headers".len();
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stand_in_headers_match_the_served_browser_capsule_headers() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "stand-in-pin", "Stand-in pin", "app");
        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "stand-in-pin",
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let origin = format!("http://{STAND_IN_TEST_HOST}");
        let source = fs::read_to_string(stand_in_source_path()).unwrap();
        let stand_in = stand_in_header_map(&source, &origin, STAND_IN_TEST_HOST);

        let served = response.headers();
        for (name, value) in &stand_in {
            let served_value = served.get(name.as_str()).unwrap_or_else(|| {
                let names: Vec<&str> = served.keys().map(|name| name.as_str()).collect();
                panic!(
                    "stand-in header `{name}` is not served by the browser capsule response; \
                     response headers: {names:?}"
                )
            });
            assert_eq!(
                served_value.as_bytes(),
                value.as_bytes(),
                "stand-in header `{name}` differs from the served header"
            );
        }

        let stand_in_names: Vec<&str> = stand_in.iter().map(|(name, _)| name.as_str()).collect();
        let mut unique = stand_in_names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            stand_in_names.len(),
            unique.len(),
            "stand-in header map has duplicate names: {stand_in_names:?}"
        );
        let extra: Vec<&str> = served
            .keys()
            .map(|name| name.as_str())
            .filter(|name| !stand_in_names.contains(name))
            .collect();
        assert!(
            extra.is_empty(),
            "browser capsule response serves headers the stand-in lacks: {extra:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsule_assets_cannot_follow_symlinks_outside_capsule_root() {
        use std::os::unix::fs::symlink;

        let data_dir = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        fs::write(outside.path(), "host secret").unwrap();
        write_test_browser_capsule(data_dir.path(), "test-browser", "Browser test", "app");
        let index = data_dir.path().join("capsules/test-browser/index.html");
        fs::remove_file(&index).unwrap();
        symlink(outside.path(), &index).unwrap();

        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "test-browser",
            None,
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn trusted_shell_documents_allow_only_the_home_host_to_embed_them() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(data_dir.path(), "home-gui", "Home GUI", "shell");
        write_test_wasm_browser_capsule(data_dir.path(), "home-cli", "Home CLI", "shell");

        for shell in ["home-gui", "home-cli"] {
            let response =
                serve_browser_capsule_path(data_dir.path(), &test_request_headers(), shell, None)
                    .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response
                    .headers()
                    .get("cross-origin-resource-policy")
                    .and_then(|value| value.to_str().ok()),
                Some(BROWSER_CAPSULE_DOCUMENT_CORP)
            );
            let csp = response
                .headers()
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok())
                .unwrap();
            assert!(csp.contains("frame-src http://localhost:61180"));
            assert!(csp.contains("frame-ancestors http://localhost:61180"));
            assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval' http://localhost:61180;"));
            assert!(csp.starts_with("sandbox "));
            assert!(!csp.contains("allow-same-origin"));
            assert!(csp.contains("connect-src http://localhost:61180 ws://localhost:61180"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn home_cli_tls_document_allows_only_its_same_origin_input_socket() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(data_dir.path(), "home-cli", "Home CLI", "shell");
        let mut headers = test_request_headers();
        headers.insert("host", "home.example.test".parse().unwrap());
        headers.insert("origin", "https://home.example.test".parse().unwrap());

        let response =
            serve_browser_capsule_path(data_dir.path(), &headers, "home-cli", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let csp = response
            .headers()
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok())
            .unwrap();
        assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval' https://home.example.test;"));
        assert!(csp.contains("connect-src https://home.example.test wss://home.example.test"));
        assert!(!csp.contains("ws://home.example.test"));
    }

    #[test]
    fn opaque_document_policy_changes_only_the_script_source() {
        let expected = "sandbox allow-scripts allow-forms allow-downloads; default-src http://localhost:61180; script-src 'self' 'wasm-unsafe-eval' http://localhost:61180; style-src http://localhost:61180 'unsafe-inline'; img-src http://localhost:61180 blob: data:; connect-src http://localhost:61180 ws://localhost:61180; frame-src http://localhost:61180; object-src 'none'; base-uri 'none'; form-action http://localhost:61180";
        for (app, entrypoint, shell, ancestors) in [
            ("documents", true, false, ""),
            ("home", false, false, ""),
            (
                "home-gui",
                true,
                true,
                "; frame-ancestors http://localhost:61180",
            ),
        ] {
            assert_eq!(
                shell_content_security_policy(&test_request_headers(), app, entrypoint, shell)
                    .unwrap(),
                format!("{expected}{ancestors}"),
                "{app}: all other directives stay fixed"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn viewer_documents_keep_their_stricter_policy_on_each_document_route() {
        let data_dir = tempfile::tempdir().unwrap();
        for (app, script_eval, media) in [
            (
                "gba-emulator",
                " 'wasm-unsafe-eval'",
                "worker-src 'none'; media-src 'none'",
            ),
            ("elacity-player", "", "media-src HOME blob:"),
        ] {
            write_test_wasm_browser_capsule(data_dir.path(), app, "Viewer", "viewer");
            fs::write(
                data_dir
                    .path()
                    .join("capsules")
                    .join(app)
                    .join("browser/details.html"),
                "<p>Details</p>",
            )
            .unwrap();
            for (host, scheme) in [("localhost:61180", "http"), ("home.example.test", "https")] {
                let origin = format!("{scheme}://{host}");
                let mut headers = test_request_headers();
                headers.insert("host", host.parse().unwrap());
                headers.insert("origin", origin.parse().unwrap());
                let media = media.replace("HOME", &origin);
                let expected = format!("sandbox allow-scripts allow-forms allow-downloads; default-src {origin}; script-src 'self'{script_eval} {origin}; style-src {origin}; img-src {origin} data:; connect-src {origin}; {media}; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'");
                for path in [None, Some("index.html"), Some("details.html")] {
                    let response =
                        serve_browser_capsule_path(data_dir.path(), &headers, app, path).await;
                    assert_eq!(response.status(), StatusCode::OK, "{app}: {path:?}");
                    assert_eq!(response.headers()["content-security-policy"], expected);
                }
            }
        }
    }

    #[test]
    fn canonical_capsule_route_stays_on_the_home_origin() {
        assert_eq!(
            canonical_browser_capsule_route(
                "/apps/browser/settings/?view=privacy#home_token=secret"
            )
            .unwrap(),
            "/apps/browser/settings/?view=privacy#home_token=secret"
        );
        assert!(canonical_browser_capsule_route("https://example.test/apps/browser/").is_err());
        assert!(canonical_browser_capsule_route(HOME_ROUTE).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_capsule_assets_can_load_in_an_opaque_frame() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "browser", "Browser", "app");
        std::fs::write(
            data_dir.path().join("capsules/browser/browser.js"),
            "console.log('browser');",
        )
        .unwrap();

        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "browser",
            Some("browser.js"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(
            headers
                .get("cross-origin-opener-policy")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_COOP)
        );
        assert_eq!(
            headers
                .get("cross-origin-embedder-policy")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_COEP)
        );
        assert_eq!(
            headers
                .get("cross-origin-resource-policy")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_ASSET_CORP)
        );
        assert_eq!(
            headers
                .get("access-control-allow-origin")
                .and_then(|value| value.to_str().ok()),
            Some(BROWSER_CAPSULE_OPAQUE_ORIGIN)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn declared_content_icons_are_servable_without_launching_the_content_capsule() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "gba-emulator", "Viewer", "viewer");
        write_test_icon_content_capsule(
            data_dir.path(),
            "gba-ucity",
            "gba-emulator",
            "games/game.gba",
            "games/icons",
        );

        for size in [32_u32, 64, 128, 256] {
            let response = serve_browser_capsule_path(
                data_dir.path(),
                &test_request_headers(),
                "gba-ucity",
                Some(&format!("icons/icon-{size}.png")),
            )
            .await;

            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(bytes.as_ref(), format!("icon-{size}").as_bytes());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn declared_provider_icons_are_servable_and_nothing_else_is() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_icon_provider_capsule(data_dir.path(), "model-provider", "icons");
        fs::write(
            data_dir.path().join("capsules/model-provider/rootfs.ext4"),
            "rootfs",
        )
        .unwrap();

        for size in [32_u32, 64, 128, 256] {
            let response = serve_browser_capsule_path(
                data_dir.path(),
                &test_request_headers(),
                "model-provider",
                Some(&format!("icons/icon-{size}.png")),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(bytes.as_ref(), format!("icon-{size}").as_bytes());
        }

        let rootfs = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "model-provider",
            Some("rootfs.ext4"),
        )
        .await;
        assert_eq!(rootfs.status(), StatusCode::NOT_FOUND);

        let manifest = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "model-provider",
            Some("capsule.json"),
        )
        .await;
        assert_eq!(manifest.status(), StatusCode::NOT_FOUND);

        let document = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "model-provider",
            None,
        )
        .await;
        assert_eq!(document.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn content_capsule_rejects_missing_or_undeclared_icon_assets() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "gba-emulator", "Viewer", "viewer");
        write_test_icon_content_capsule(
            data_dir.path(),
            "gba-ucity",
            "gba-emulator",
            "game.gba",
            "icons",
        );

        fs::remove_file(data_dir.path().join("capsules/gba-ucity/icons/icon-64.png")).unwrap();

        let missing_size = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("icons/icon-64.png"),
        )
        .await;
        assert_eq!(missing_size.status(), StatusCode::NOT_FOUND);

        let stray_asset = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("icons/rom.gba"),
        )
        .await;
        assert_eq!(stray_asset.status(), StatusCode::NOT_FOUND);

        let rom = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("game.gba"),
        )
        .await;
        assert_eq!(rom.status(), StatusCode::NOT_FOUND);

        let traversal = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("icons/../game.gba"),
        )
        .await;
        assert_eq!(traversal.status(), StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn declared_content_icons_reject_symlink_file_and_symlink_directory_paths() {
        use std::os::unix::fs::symlink;

        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "gba-emulator", "Viewer", "viewer");
        write_test_icon_content_capsule(
            data_dir.path(),
            "gba-ucity",
            "gba-emulator",
            "game.gba",
            "icons",
        );
        let capsule_dir = data_dir.path().join("capsules/gba-ucity");
        let icons_dir = capsule_dir.join("icons");

        fs::remove_file(icons_dir.join("icon-128.png")).unwrap();
        symlink("../game.gba", icons_dir.join("icon-128.png")).unwrap();
        let rom_link = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("icons/icon-128.png"),
        )
        .await;
        assert_eq!(rom_link.status(), StatusCode::NOT_FOUND);

        fs::remove_file(icons_dir.join("icon-128.png")).unwrap();
        let outside = data_dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("icon-128.png"), "outside-icon").unwrap();
        fs::remove_file(icons_dir.join("icon-32.png")).unwrap();
        fs::remove_file(icons_dir.join("icon-64.png")).unwrap();
        fs::remove_file(icons_dir.join("icon-256.png")).unwrap();
        fs::remove_dir(&icons_dir).unwrap();
        symlink(&outside, capsule_dir.join("icons")).unwrap();
        let escape_dir = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("icons/icon-128.png"),
        )
        .await;
        assert_eq!(escape_dir.status(), StatusCode::NOT_FOUND);

        let icons_dir = capsule_dir.join("icons");
        fs::remove_file(&icons_dir).unwrap();
        fs::remove_file(outside.join("icon-128.png")).unwrap();
        fs::create_dir_all(&icons_dir).unwrap();
        fs::write(icons_dir.join("icon-32.png"), "icon-32").unwrap();
        fs::write(icons_dir.join("icon-64.png"), "icon-64").unwrap();
        fs::write(icons_dir.join("icon-128.png"), "icon-128").unwrap();
        fs::write(icons_dir.join("icon-256.png"), "icon-256").unwrap();
        fs::remove_file(icons_dir.join("icon-256.png")).unwrap();
        fs::write(outside.join("icon-256.png"), "outside-icon-256").unwrap();
        symlink(outside.join("icon-256.png"), icons_dir.join("icon-256.png")).unwrap();
        let escape_file_response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "gba-ucity",
            Some("icons/icon-256.png"),
        )
        .await;
        assert_eq!(escape_file_response.status(), StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn walletconnect_serves_exact_pinned_sdk_without_exposing_capsule_root() {
        use super::super::gateway::{
            WALLETCONNECT_CONFIG_PATH, WALLETCONNECT_CONFIG_SCHEMA, WALLETCONNECT_SDK_PACKAGE,
        };
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(
            data_dir.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            "WalletConnect",
            "app",
        );
        let capsule = data_dir.path().join("capsules/wallet-walletconnect");
        let sdk = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/wallet-walletconnect/vendor/reown-appkit.js"
        ));
        let hash = hex::encode(Sha256::digest(sdk));
        let adapter: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/wallet-walletconnect/vendor/adapter.json"
        )))
        .unwrap();
        assert_eq!(Some(hash.as_str()), adapter["sdk_sha256"].as_str());
        fs::create_dir_all(capsule.join("vendor")).unwrap();
        fs::write(capsule.join("vendor/reown-appkit.js"), sdk).unwrap();
        fs::write(capsule.join("vendor/adapter.json"), "private provenance").unwrap();
        fs::write(capsule.join("vendor/package-lock.json"), "private lock").unwrap();
        fs::write(
            capsule.join("wallet-walletconnect.wasm"),
            "private executable",
        )
        .unwrap();
        let config = data_dir.path().join(WALLETCONNECT_CONFIG_PATH);
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            config,
            serde_json::to_vec(&serde_json::json!({
                "schema": WALLETCONNECT_CONFIG_SCHEMA,
                "project_id": "fixture-project",
                "sdk_package": WALLETCONNECT_SDK_PACKAGE,
                "sdk_version": "2.23.9",
                "sdk_sha256": hash,
            }))
            .unwrap(),
        )
        .unwrap();

        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            Some("vendor/reown-appkit.js"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["access-control-allow-origin"], "null");
        assert_eq!(response.headers()["content-type"], "application/javascript");
        let bytes = axum::body::to_bytes(response.into_body(), sdk.len())
            .await
            .unwrap();
        assert_eq!(hex::encode(Sha256::digest(&bytes)), hash);
        assert_eq!(bytes.as_ref(), sdk);
        for path in [
            "capsule.json",
            "wallet-walletconnect.wasm",
            "vendor/adapter.json",
            "vendor/package-lock.json",
            "vendor/../capsule.json",
            "../wallet/wallet.wasm",
        ] {
            let response = serve_browser_capsule_path(
                data_dir.path(),
                &test_request_headers(),
                WALLET_WALLETCONNECT_CAPSULE_ID,
                Some(path),
            )
            .await;
            assert!(
                matches!(
                    response.status(),
                    StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
                ),
                "capsule path was exposed: {path}"
            );
        }

        write_test_wasm_browser_capsule(data_dir.path(), "other-app", "Other app", "app");
        let other = data_dir.path().join("capsules/other-app/vendor");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("reown-appkit.js"), sdk).unwrap();
        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            "other-app",
            Some("vendor/reown-appkit.js"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        #[cfg(unix)]
        {
            // A directory link must be refused even when its bytes match the pin.
            fs::rename(capsule.join("vendor"), capsule.join("private-vendor")).unwrap();
            std::os::unix::fs::symlink(capsule.join("private-vendor"), capsule.join("vendor"))
                .unwrap();
            let response = serve_browser_capsule_path(
                data_dir.path(),
                &test_request_headers(),
                WALLET_WALLETCONNECT_CAPSULE_ID,
                Some("vendor/reown-appkit.js"),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn walletconnect_browser_capsule_requires_pinned_runtime_config() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(
            data_dir.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            "WalletConnect",
            "app",
        );

        let response = serve_browser_capsule_path(
            data_dir.path(),
            &test_request_headers(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn unconfigured_walletconnect_browser_capsule_is_not_launchable() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(
            data_dir.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            "WalletConnect",
            "app",
        );

        assert!(!list_launchable_browser_capsules(data_dir.path())
            .iter()
            .any(|capsule| capsule.name == WALLET_WALLETCONNECT_CAPSULE_ID));
    }

    #[test]
    fn browser_is_launchable_on_supported_hosts_before_setup() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "browser", "Browser", "app");
        for (platform, listed) in [
            ("linux-amd64", false),
            ("linux-arm64", true),
            ("darwin-arm64", true),
        ] {
            let names: Vec<_> = list_launchable_browser_capsules_for(data_dir.path(), platform)
                .into_iter()
                .map(|capsule| capsule.name)
                .collect();
            assert_eq!(names.contains(&"browser".to_string()), listed, "{platform}");
        }
    }

    #[test]
    fn list_launchable_browser_capsules_prefers_installed_metadata() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(
            data_dir.path(),
            "gba-emulator",
            "Installed browser copy",
            "viewer",
        );

        let capsules = list_launchable_browser_capsules(data_dir.path());
        let gba = capsules
            .into_iter()
            .find(|capsule| capsule.name == "gba-emulator")
            .expect("gba-emulator to be listed");
        assert_eq!(gba.description.as_deref(), Some("Installed browser copy"));
        assert_eq!(gba.role, CapsuleRole::Viewer);
    }

    #[test]
    fn list_launchable_browser_capsules_hides_installed_capsules_missing_from_registry() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "system", "System", "app");
        write_test_browser_capsule(data_dir.path(), "removed-capsule", "Removed Capsule", "app");
        write_test_components_manifest(data_dir.path(), &["system"]);

        let names: Vec<_> = list_launchable_browser_capsules(data_dir.path())
            .into_iter()
            .map(|capsule| capsule.name)
            .collect();
        assert!(names.contains(&"system".to_string()));
        assert!(!names.contains(&"removed-capsule".to_string()));
        assert!(resolve_browser_capsule(data_dir.path(), "removed-capsule").is_err());
    }

    #[test]
    fn targeted_browser_resolution_reloads_registry_metadata_and_entrypoint() {
        let root = tempfile::tempdir().unwrap();
        write_test_browser_capsule(root.path(), "system", "Before", "app");
        let dir = root.path().join("capsules/system");
        assert_eq!(
            resolve_browser_capsule(root.path(), "system")
                .unwrap()
                .manifest
                .description
                .as_deref(),
            Some("Before")
        );

        write_test_browser_capsule(root.path(), "system", "After", "app");
        assert_eq!(
            resolve_browser_capsule(root.path(), "system")
                .unwrap()
                .manifest
                .description
                .as_deref(),
            Some("After")
        );
        write_test_components_manifest(root.path(), &[]);
        assert!(resolve_browser_capsule(root.path(), "system").is_err());
        activate_test_capsule(root.path(), "system");
        assert!(resolve_browser_capsule(root.path(), "system").is_ok());

        let contract = fs::read(dir.join("capsule.json")).unwrap();
        fs::remove_file(dir.join("capsule.json")).unwrap();
        assert!(resolve_browser_capsule(root.path(), "system").is_err());
        fs::write(dir.join("capsule.json"), b"invalid manifest").unwrap();
        assert!(resolve_browser_capsule(root.path(), "system").is_err());
        let mut mismatch: serde_json::Value = serde_json::from_slice(&contract).unwrap();
        mismatch["name"] = "other".into();
        fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(&mismatch).unwrap(),
        )
        .unwrap();
        assert!(resolve_browser_capsule(root.path(), "system").is_err());
        fs::write(dir.join("capsule.json"), contract).unwrap();
        fs::remove_file(dir.join("index.html")).unwrap();
        assert!(resolve_browser_capsule(root.path(), "system").is_err());
    }

    #[test]
    fn targeted_browser_resolution_keeps_platform_install_path_rules() {
        let root = tempfile::tempdir().unwrap();
        write_test_browser_capsule(root.path(), "system", "System", "app");
        let path = root.path().join("components.json");
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let absolute = root.path().join("capsules/system");
        let platform = crate::setup::detect_platform();
        for unsafe_path in [absolute.to_str().unwrap(), "../outside", "missing"] {
            let mut changed = original.clone();
            changed["external"]["system"]["platforms"][platform.as_str()] =
                serde_json::json!({"install_path": unsafe_path});
            fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
            assert!(
                resolve_browser_capsule(root.path(), "system").is_err(),
                "{unsafe_path}"
            );
        }
        fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        assert!(resolve_browser_capsule(root.path(), "system").is_ok());
    }

    #[test]
    fn targeted_viewer_resolution_rechecks_both_current_contracts() {
        let root = tempfile::tempdir().unwrap();
        write_test_browser_capsule(root.path(), "viewer", "Viewer", "viewer");
        write_test_viewer_capsule(root.path(), "content", "viewer", "game.gba", "Content");
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "viewer").is_some());
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "other").is_none());
        let path = root.path().join("capsules/content/capsule.json");
        let original = fs::read(&path).unwrap();
        let mut retargeted: serde_json::Value = serde_json::from_slice(&original).unwrap();
        retargeted["viewer"] = "other".into();
        fs::write(&path, serde_json::to_vec(&retargeted).unwrap()).unwrap();
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "viewer").is_none());
        fs::write(path, original).unwrap();
        write_test_components_manifest(root.path(), &["content"]);
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "viewer").is_none());
        activate_test_capsule(root.path(), "viewer");
        write_test_browser_capsule(root.path(), "viewer", "Wrong role", "app");
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "viewer").is_none());
        write_test_browser_capsule(root.path(), "viewer", "Viewer", "viewer");
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "viewer").is_some());
        fs::remove_file(root.path().join("capsules/content/game.gba")).unwrap();
        assert!(resolve_viewer_bound_capsule(root.path(), "content", "viewer").is_none());
    }

    #[test]
    fn list_viewer_bound_capsules_prefers_installed_capsules() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(
            data_dir.path(),
            "gba-emulator",
            "Installed browser copy",
            "viewer",
        );
        write_test_viewer_capsule(
            data_dir.path(),
            "gba-ucity",
            "gba-emulator",
            "override.gba",
            "Demo ROM - test cartridge",
        );

        let capsules = list_viewer_bound_capsules(data_dir.path(), "gba-emulator");
        let capsule = capsules
            .into_iter()
            .find(|capsule| capsule.name == "gba-ucity")
            .expect("gba-ucity to be listed");
        assert_eq!(capsule.viewer, "gba-emulator");
        assert_eq!(capsule.entrypoint, "override.gba");
        assert_eq!(
            capsule.description.as_deref(),
            Some("Demo ROM - test cartridge")
        );
        assert_eq!(capsule.storage.len(), 1);
    }

    #[test]
    fn launchable_browser_capsules_exclude_provider_and_content_roles() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "viewer-surface", "Viewer", "viewer");
        write_test_browser_capsule(data_dir.path(), "provider-surface", "Provider", "provider");
        write_test_browser_capsule(data_dir.path(), "content-surface", "Content", "content");

        let capsules = list_launchable_browser_capsules(data_dir.path());
        let names: Vec<_> = capsules.into_iter().map(|capsule| capsule.name).collect();
        assert!(names.contains(&"viewer-surface".to_string()));
        assert!(!names.contains(&"provider-surface".to_string()));
        assert!(!names.contains(&"content-surface".to_string()));
    }

    #[test]
    fn bus_v2_shell_and_viewer_are_launchable_with_bound_content() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write_test_bus_v2_component(data, "bus-shell", "shell");
        write_test_bus_v2_component(data, "bus-viewer", "viewer");
        // A leftover browser/index.html on a component is still refused.
        let viewer_dir = data.join("capsules/bus-viewer");
        let legacy = viewer_dir.join("browser");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("index.html"), "<!doctype html>").unwrap();
        assert!(load_browser_capsule(&viewer_dir, "bus-viewer").is_none());
        write_test_bus_v2_component(data, "documents", "viewer");
        write_test_viewer_capsule(data, "bus-content", "bus-viewer", "game.gba", "Bound");
        write_test_viewer_capsule(data, "doc-content", "documents", "note.md", "Doc");

        // Unadmitted Bus v2 shells and viewers stay out of discovery without dev_mode.
        fs::remove_file(data.join("config.toml")).unwrap();
        let hidden = list_launchable_browser_capsules_for(data, "darwin-arm64");
        assert!(["bus-shell", "bus-viewer", "documents"]
            .iter()
            .all(|n| !hidden.iter().any(|c| c.name == *n)));
        assert!(resolve_viewer_bound_capsule(data, "bus-content", "bus-viewer").is_none());

        fs::write(data.join("config.toml"), "dev_mode = true").unwrap();
        #[cfg(not(unix))]
        {
            // Non-Unix refuses source developer mode, so unadmitted Bus v2 components stay hidden.
            let hidden = list_launchable_browser_capsules_for(data, "darwin-arm64");
            assert!(["bus-shell", "bus-viewer", "documents"]
                .iter()
                .all(|n| !hidden.iter().any(|c| c.name == *n)));
            assert!(resolve_viewer_bound_capsule(data, "bus-content", "bus-viewer").is_none());
            assert!(list_viewer_bound_capsules(data, "bus-viewer").is_empty());
        }
        #[cfg(unix)]
        {
            let listed = list_launchable_browser_capsules_for(data, "darwin-arm64");
            assert!(["bus-shell", "bus-viewer", "documents"]
                .iter()
                .all(|n| listed.iter().any(|c| c.name == *n && c.typed_frame)));
            assert!(!is_viewer_capsule(data, "bus-viewer"));
            assert!(resolve_viewer_bound_capsule(data, "bus-content", "bus-viewer").is_some());
            assert!(list_viewer_bound_capsules(data, "bus-viewer")
                .iter()
                .any(|c| c.name == "bus-content"));
            // Documents requires a selected library URI, never bound content.
            assert!(resolve_viewer_bound_capsule(data, "doc-content", "documents").is_none());
            assert!(list_viewer_bound_capsules(data, "documents").is_empty());

            fs::remove_file(data.join("capsules/bus-shell/bus-shell.component.wasm")).unwrap();
            assert!(!list_launchable_browser_capsules_for(data, "darwin-arm64")
                .iter()
                .any(|c| c.name == "bus-shell"));
            fs::remove_file(data.join("capsules/bus-viewer/bus-viewer.component.wasm")).unwrap();
            assert!(resolve_viewer_bound_capsule(data, "bus-content", "bus-viewer").is_none());

            write_test_bus_v2_component(data, "bus-viewer", "viewer");
            let path = data.join("capsules/bus-viewer/capsule.json");
            let mut m: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            m["bus_contract"] = serde_json::json!(elastos_common::ELASTOS_BUS_V1_CONTRACT);
            m["wit_world_sha256"] = serde_json::json!(elastos_common::elastos_bus_v1_wit_sha256());
            fs::write(path, m.to_string()).unwrap();
            assert!(list_viewer_bound_capsules(data, "bus-viewer").is_empty());
        }
    }
}
