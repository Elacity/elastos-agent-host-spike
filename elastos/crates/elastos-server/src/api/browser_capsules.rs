use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use elastos_common::{CapsuleManifest, CapsuleRole, CapsuleType};
use sha2::{Digest, Sha256};

#[cfg(test)]
use super::capsule_inventory::load_capsule_manifest;
use super::capsule_inventory::{installed_capsules_root, InstalledApps};
use super::gateway::{
    capsule_icon_variants, capsule_is_offered, content_type, is_trusted_home_shell_id,
    request_uses_tls, validate_file_path, GatewayState, HOME_CAPSULE_ID, HOME_CLI_SHELL_ID,
    HOME_ROUTE,
};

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
    /// True only for resident component capsules attached as a Home typed frame.
    pub typed_frame: bool,
    /// Its screen is the larger one, which has windows of its own.
    pub screen: bool,
}

pub(in crate::api) fn has_larger_screen(wit_interfaces: &BTreeMap<String, String>) -> bool {
    wit_interfaces.contains_key("elastos:ui@0.3")
}

pub(in crate::api) fn is_typed_frame_contract(
    runtime_abi: Option<&elastos_common::CapsuleRuntimeAbi>,
    wit_interfaces: &BTreeMap<String, String>,
) -> bool {
    runtime_abi == Some(&elastos_common::CapsuleRuntimeAbi::ElastosComponentV1)
        && (wit_interfaces.contains_key("elastos:ui@0.2") || has_larger_screen(wit_interfaces))
}

/// Home's own views can draw the desktop through home-view instead of UI.
pub(in crate::api) fn has_typed_frame(manifest: &CapsuleManifest) -> bool {
    let shell = manifest.role == CapsuleRole::Shell;
    if shell && !is_trusted_home_shell_id(&manifest.name) {
        return false;
    }
    is_typed_frame_contract(manifest.runtime_abi.as_ref(), &manifest.wit_interfaces)
        || (shell
            && manifest.runtime_abi == Some(elastos_common::CapsuleRuntimeAbi::ElastosComponentV1)
            && manifest
                .wit_interfaces
                .contains_key(elastos_common::HOME_VIEW_PIN))
}

#[derive(Clone, Debug)]
pub(crate) struct ViewerBoundCapsule {
    pub name: String,
    /// Window behavior belongs to the resolved executable viewer.
    pub window_policy: Option<elastos_common::CapsuleWindowPolicy>,
    /// So does its screen: the larger one, which Home draws, or a page.
    pub screen: bool,
    pub description: Option<String>,
    pub viewer: String,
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
    serve_checked_capsule_asset(
        &state.data_dir,
        &headers,
        HOME_CAPSULE_ID,
        Some(&path),
        query.as_deref(),
    )
    .await
}

/// Home's own apps that were web pages in an earlier version. Home shows their
/// screens itself. An old address says so, also while files of the page are left.
const NO_LONGER_A_PAGE: [&str; 9] = [
    "agent-host",
    "archive-manager",
    "documents",
    HOME_CLI_SHELL_ID,
    super::gateway::HOME_GUI_SHELL_ID,
    "people",
    super::gateway::SHARING_APP,
    super::gateway::WALLET_METAMASK_CAPSULE_ID,
    super::gateway::WALLET_UNISAT_CAPSULE_ID,
];

fn no_longer_a_page(app: &str) -> Option<Response> {
    NO_LONGER_A_PAGE.contains(&app).then(|| removed_page(app))
}

fn removed_page(app: &str) -> Response {
    let text = format!("web_projection_removed: {app}");
    (StatusCode::NOT_FOUND, text).into_response()
}

/// For the one page below. The page around it draws a window's buttons over it.
const RELOAD_HOME_STYLE: &str =
    ":root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;\
    place-items:center;font:16px/1.5 system-ui,sans-serif;text-align:center;\
    color:#1d1d1f;background:#f5f5f7}p{margin:0;padding:56px 24px;max-width:26em}\
    @media(prefers-color-scheme:dark){body{color:#f5f5f7;background:#1d1d1f}}";

/// Home's page of an earlier version still has System in a frame after an
/// update, and that frame loads again. Nothing of today stands in a frame. The
/// frame may not load Home's page itself, so it points to the button of that
/// page: "Home was updated. Reload to finish." That page draws the buttons of the
/// window over the frame, so the words stand in the middle. `languages`: those of
/// the browser.
fn reload_home(languages: Option<&str>) -> Response {
    use base64::Engine as _;
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>ElastOS</title><style>{RELOAD_HOME_STYLE}</style>\
         <p data-say=\"server.home_is_newer_than_this_page_reload_it\">\
         Home was updated. Press Reload above, or load Home in your browser again.</p></html>"
    );
    let page = crate::words::page(&page, languages);
    // This very style, and nothing else.
    let hash = Sha256::digest(RELOAD_HOME_STYLE);
    let hash = base64::engine::general_purpose::STANDARD.encode(hash);
    let policy = format!("default-src 'none'; style-src 'sha256-{hash}'");
    let headers = [
        ("content-type", "text/html; charset=utf-8"),
        ("cache-control", "no-store"),
        ("cross-origin-embedder-policy", BROWSER_CAPSULE_COEP),
        (
            "cross-origin-resource-policy",
            BROWSER_CAPSULE_DOCUMENT_CORP,
        ),
        ("content-security-policy", policy.as_str()),
    ];
    (headers, page).into_response()
}

pub async fn serve_browser_app_root(AxumPath(app): AxumPath<String>) -> Response {
    if let Some(gone) = no_longer_a_page(&app) {
        return gone;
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
    RawQuery(query): RawQuery,
) -> Response {
    // Old bookmarks return to the owning Home. Its launch path issues a fresh
    // Assistant token; an old Home Agent token keeps its original actor scope.
    if app == "home-agent" {
        return Redirect::to(&format!("{HOME_ROUTE}#")).into_response();
    }
    if app == super::gateway::SYSTEM_CAPSULE_ID {
        let framed = headers
            .get("sec-fetch-dest")
            .is_some_and(|dest| dest != "document");
        if framed {
            let languages = headers.get(axum::http::header::ACCEPT_LANGUAGE);
            return reload_home(languages.and_then(|it| it.to_str().ok()));
        }
        let place =
            super::gateway::gateway_home_page::address(query.as_deref().unwrap_or_default());
        return Redirect::to(&place).into_response();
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
    serve_checked_capsule_asset(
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

/// Whether the browser takes gzip, and is reached over a line that is worth it. On this computer
/// itself the bytes cost nothing, so they go out as they are.
fn takes_packed_text(request_headers: &axum::http::HeaderMap) -> bool {
    let takes_gzip = || {
        let accepted = request_headers.get_all(axum::http::header::ACCEPT_ENCODING);
        let accepted = accepted.iter().filter_map(|value| value.to_str().ok());
        let mut names = accepted.flat_map(|value| value.split(',')).map(|name| {
            let (name, weight) = name.split_once(';').unwrap_or((name, "q=1"));
            let weight = weight
                .trim()
                .strip_prefix("q=")
                .and_then(|q| q.parse().ok());
            (name.trim(), weight.unwrap_or(0.0_f32))
        });
        names.any(|(name, weight)| name.eq_ignore_ascii_case("gzip") && weight > 0.0)
    };
    request_uses_tls(request_headers) && takes_gzip()
}

/// A page's files are the same for everyone and hold nothing of a person, so their packed size
/// tells nothing. Never use this for an answer about a person.
async fn pack_page_file(
    request_headers: &axum::http::HeaderMap,
    relative_path: &str,
    bytes: Vec<u8>,
) -> (Vec<u8>, bool) {
    let kind = content_type(relative_path);
    let text = kind.starts_with("text/")
        || ["javascript", "json", "xml", "wasm"]
            .iter()
            .any(|part| kind.contains(part));
    if !text || bytes.len() < 1024 || !takes_packed_text(request_headers) {
        return (bytes, false);
    }
    let packed = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let room = Vec::with_capacity(bytes.len() / 3);
        let mut packer = flate2::write::GzEncoder::new(room, flate2::Compression::default());
        match packer.write_all(&bytes).and_then(|()| packer.finish()) {
            Ok(packed) if packed.len() < bytes.len() => (packed, true),
            _ => (bytes, false),
        }
    });
    packed.await.expect("packing bytes in memory does not fail")
}

/// What a cache on the way has to know of a page file's answer. There is none on this computer.
fn tell_packing(
    headers: &mut axum::http::HeaderMap,
    request_headers: &axum::http::HeaderMap,
    packed: bool,
) {
    if request_uses_tls(request_headers) {
        headers.insert(axum::http::header::VARY, "accept-encoding".parse().unwrap());
    }
    if packed {
        headers.insert(
            axum::http::header::CONTENT_ENCODING,
            "gzip".parse().unwrap(),
        );
    }
}

async fn serve_browser_capsule_path(
    data_dir: &Path,
    request_headers: &axum::http::HeaderMap,
    app: &str,
    requested_path: Option<&str>,
) -> Response {
    serve_checked_capsule_asset(data_dir, request_headers, app, requested_path, None).await
}

/// Every page request comes through here, so each may check its app again after a change.
/// A failed check returns 404 without app bytes. Only the Home document can
/// carry instructions for repairing its folder from a verified local copy.
async fn serve_checked_capsule_asset(
    data_dir: &Path,
    request_headers: &axum::http::HeaderMap,
    app: &str,
    requested_path: Option<&str>,
    raw_query: Option<&str>,
) -> Response {
    let begun = std::time::Instant::now();
    let answer = crate::setup::check_page_until_update_ends(data_dir, || {
        serve_browser_capsule_asset(data_dir, request_headers, app, requested_path, raw_query)
    })
    .await
    .unwrap_or_else(|error| {
        if app == HOME_CAPSULE_ID && matches!(requested_path, None | Some("index.html")) {
            if let Some(advice) = error.downcast_ref::<crate::setup::HomePageRepair>() {
                return (StatusCode::NOT_FOUND, advice.to_string()).into_response();
            }
        }
        StatusCode::NOT_FOUND.into_response()
    });
    if answer.status().is_success() {
        crate::speed::page_file(data_dir, begun.elapsed());
    }
    answer
}

async fn serve_browser_capsule_asset(
    data_dir: &Path,
    request_headers: &axum::http::HeaderMap,
    app: &str,
    requested_path: Option<&str>,
    raw_query: Option<&str>,
) -> anyhow::Result<Response> {
    let picture = |path| resolve_declared_asset_capsule(data_dir, app, path).is_ok();
    if let Some(gone) = no_longer_a_page(app).filter(|_| !requested_path.is_some_and(picture)) {
        return Ok(gone);
    }
    if !super::gateway::capsule_is_offered_async(data_dir, app).await {
        return Ok((
            StatusCode::NOT_FOUND,
            say!("server.browser_capsule_not_found"),
        )
            .into_response());
    }

    let admission = crate::setup::admit_browser_capsule_page(data_dir, app).await?;
    let data_dir = admission.data_dir();
    let guest_page = guest_page(data_dir, app, requested_path);
    let for_guests = guest_page.is_some();
    let resolved = guest_page.map_or_else(|| resolve_browser_capsule(data_dir, app), Ok);
    let capsule = match resolved {
        Ok(capsule) => capsule,
        Err(status) => {
            // A component keeps its declared icons when it replaces an older page.
            if let Some(asset) = requested_path
                .and_then(|path| resolve_declared_asset_capsule(data_dir, app, path).ok())
            {
                asset
            } else if InstalledApps::read(data_dir)
                .and_then(|apps| apps.app(app))
                .is_some_and(|(_, manifest)| manifest.is_component_capsule())
            {
                return Ok(removed_page(app));
            } else {
                return Ok((status, say!("server.browser_capsule_not_found")).into_response());
            }
        }
    };

    let relative_path = requested_path.unwrap_or(&capsule.entrypoint);
    if validate_file_path(relative_path).is_err() {
        return Ok((StatusCode::BAD_REQUEST, "Invalid file path").into_response());
    }

    let installed_root = match tokio::fs::canonicalize(installed_capsules_root(data_dir)).await {
        Ok(path) => path,
        Err(_) => return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response()),
    };
    let capsule_root = match tokio::fs::canonicalize(&capsule.root).await {
        Ok(path) if path.starts_with(&installed_root) => path,
        _ => return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response()),
    };
    if is_declared_content_icon_path(&capsule, app, relative_path)
        && strict_declared_content_icon_path(&capsule_root, relative_path)
            .await
            .is_err()
    {
        return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response());
    }
    // Home's page has parts, and none of them is a page of its own.
    let part = ["settings/", "gui/"]
        .iter()
        .any(|folder| relative_path.starts_with(folder));
    if app == HOME_CAPSULE_ID && part && relative_path.ends_with(".html") {
        return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response());
    }

    // The connector's locked SDK is a sibling of browser/. This one asset has
    // a browser route; the rest of the executable capsule stays private.
    let asset_root = if app == super::gateway::WALLET_WALLETCONNECT_CAPSULE_ID
        && relative_path == "vendor/reown-appkit.js"
        && capsule.root.ends_with("browser")
    {
        let Some(root) = capsule.root.parent() else {
            return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response());
        };
        let root = match tokio::fs::canonicalize(root).await {
            Ok(path) if path.starts_with(&installed_root) => path,
            _ => return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response()),
        };
        if strict_declared_content_icon_path(&root, relative_path)
            .await
            .is_err()
        {
            return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response());
        }
        root
    } else {
        capsule_root.clone()
    };
    let asset_path = match tokio::fs::canonicalize(asset_root.join(relative_path)).await {
        Ok(path) if path.starts_with(&asset_root) => path,
        _ => return Ok((StatusCode::NOT_FOUND, say!("server.file_not_found")).into_response()),
    };
    let bytes = admission.read_asset(asset_path).await?;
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
    let shell = capsule.manifest.role == CapsuleRole::Shell;
    let referrer_policy = if app == HOME_CAPSULE_ID && relative_path == capsule.entrypoint {
        "same-origin"
    } else {
        "no-referrer"
    };
    let cache_control = browser_capsule_cache_control(relative_path, raw_query);
    // Of the bytes that go out: packed and plain ones are two answers with a tag each.
    let (bytes, packed) = pack_page_file(request_headers, relative_path, bytes).await;
    let etag = browser_capsule_versioned_static_asset(relative_path, raw_query)
        .then(|| browser_capsule_etag(&bytes));
    if let Some(etag) = etag.as_deref() {
        if if_none_match_contains(request_headers, etag) {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            let headers = response.headers_mut();
            tell_packing(headers, request_headers, false);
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
                    shell,
                ) {
                    headers.insert("content-security-policy", policy.parse().unwrap());
                }
            }
            return Ok(response);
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
    tell_packing(headers, request_headers, packed);
    if let Some(etag) = etag.as_deref() {
        headers.insert("etag", etag.parse().unwrap());
    }
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
        BROWSER_CAPSULE_OPAQUE_ORIGIN.parse().unwrap(),
    );
    headers.insert("referrer-policy", referrer_policy.parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    if for_guests {
        headers.insert(
            "content-security-policy",
            GUEST_PAGE_POLICY.parse().unwrap(),
        );
    } else if is_document {
        if let Some(policy) = shell_content_security_policy(
            request_headers,
            app,
            relative_path == capsule.entrypoint,
            shell,
        ) {
            headers.insert("content-security-policy", policy.parse().unwrap());
        }
    }
    Ok(response)
}

/// The one page of Chat: for people without a Home, who come with the link to
/// the room of this Home. Chat itself has no page, so its address leads here.
fn guest_page(data_dir: &Path, app: &str, requested: Option<&str>) -> Option<BrowserCapsule> {
    const FOLDER: &str = "guest/";
    if app != crate::collaboration_product::CHAT_ROOM_CAPSULE {
        return None;
    }
    let (root, manifest) = InstalledApps::read(data_dir)?.app(app)?;
    let theirs = match requested {
        Some(path) => path.starts_with(FOLDER),
        None => manifest.is_component_capsule(),
    };
    theirs.then(|| BrowserCapsule {
        root,
        entrypoint: format!("{FOLDER}index.html"),
        manifest,
    })
}

/// The policy of the page for guests. It is Home's own document, like the
/// sign-in: it runs only its own script, shows only pictures that it was given
/// and stands in no other page.
const GUEST_PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    font-src 'self'; img-src 'self' blob:; media-src blob:; connect-src 'self'; \
    form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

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
    let read =
        super::viewer_gateway::kept_launch_from_runtime(&state.data_dir, &id, None, "page", &path);
    let Some(bytes) = read.await else {
        return not_found();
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
    let (bytes, packed) = pack_page_file(&request_headers, &path, bytes).await;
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
    tell_packing(headers, &request_headers, packed);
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
    if app == crate::file_viewer::FILE_VIEWER_APP {
        return Some(crate::file_viewer::page_rules(&home_source, entrypoint));
    }
    let in_tab = super::gateway::gateway_home_tab::is_tab_app(app);
    let is_home_host = app == super::gateway::HOME_CAPSULE_ID && entrypoint;
    // App documents are framed by the sandboxed shell. frame-ancestors checks
    // every ancestor and an opaque origin never matches, so apps cannot carry it.
    // An app with a tab of its own is in no frame at all.
    let frame_ancestors = if is_home_host || in_tab {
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
            "",
            "worker-src 'none'; media-src 'none'".to_string(),
        )),
        // The Player attaches its MediaSource with `srcObject` where the
        // engine accepts one (WebKit); Chromium accepts only a `blob:` URL
        // for it, so `blob:` stays here and nowhere wider.
        "elacity-player" => Some(("", "", format!("media-src {home_source} blob:"))),
        "elacity-reader" => Some((
            " 'sha256-TjveGTlxVFTGeJb7FRPimOCdzEDxa2eVlMln+FIWZoM='",
            " blob:",
            "worker-src 'none'; media-src 'none'".to_string(),
        )),
        "creator" => Some(("", " blob:", format!("media-src {home_source}"))),
        "custody" => Some(("", "", format!("media-src {home_source}"))),
        _ => None,
    };
    if let Some((script_extra, img_extra, media)) = viewer_limits {
        // The browser asks before it closes a tab with a draft in it.
        let modals = match app {
            "creator" | "custody" => " allow-modals",
            _ => "",
        };
        return Some(format!(
            "sandbox allow-scripts allow-forms{modals} allow-downloads; default-src {home_source}; script-src 'self'{script_extra} {home_source}; style-src {home_source}; img-src {home_source} data:{img_extra}; connect-src {home_source}; {media}; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'{frame_ancestors}"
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
    // Home draws everything itself: its page has no frame, and none can be put in.
    let frame_source = if is_home_host {
        "'none'"
    } else {
        home_source.as_str()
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
        format!("'self' 'wasm-unsafe-eval' {home_source}")
    };
    Some(format!(
        "{sandbox}default-src {default_source}; script-src {script_source}; style-src {style_source}; img-src {default_source} blob: data:; connect-src {connect_source}; frame-src {frame_source}; object-src 'none'; base-uri 'none'; form-action {default_source}{frame_ancestors}"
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
    let Some(apps) = InstalledApps::read(data_dir) else {
        return Vec::new();
    };
    launchable_browser_capsules(data_dir, &apps, platform)
}

/// The same answer for one app, without a look at any other.
pub(super) fn launchable_browser_capsule_for(
    data_dir: &Path,
    name: &str,
    platform: &str,
) -> Option<LaunchableBrowserCapsule> {
    let apps = InstalledApps::read(data_dir)?;
    launchable_browser_capsule(data_dir, apps.app(name)?, platform)
}

fn launchable_browser_capsules(
    data_dir: &Path,
    apps: &InstalledApps,
    platform: &str,
) -> Vec<LaunchableBrowserCapsule> {
    let root = installed_capsules_root(data_dir);
    apps.manifests()
        .into_iter()
        .filter_map(|manifest| {
            let app = (root.join(&manifest.name), manifest);
            launchable_browser_capsule(data_dir, app, platform)
        })
        .collect()
}

/// The sealed Browser can use a remote engine on an x86-64 Linux Home.
pub(in crate::api) fn browser_app_available(manifest: &CapsuleManifest, platform: &str) -> bool {
    crate::setup::browser_available(platform)
        || (platform == "linux-amd64"
            && manifest.is_component_capsule()
            && has_larger_screen(&manifest.wit_interfaces))
}

fn launchable_entry(
    data_dir: &Path,
    dir: &Path,
    manifest: &CapsuleManifest,
    platform: &str,
) -> Option<()> {
    if manifest.name == super::gateway::SHARING_APP {
        return None;
    }
    if !manifest.role.is_shell_launchable() || !capsule_is_offered(data_dir, &manifest.name) {
        return None;
    }
    // An agent runs as itself. System starts it, and no person opens it.
    if manifest.agent.is_some() {
        return None;
    }
    if manifest.name == "browser" && !browser_app_available(manifest, platform) {
        return None;
    }
    // Only the component can open, even if a previous installation left a page.
    if NO_LONGER_A_PAGE.contains(&manifest.name.as_str()) && !has_typed_frame(manifest) {
        return None;
    }
    if page_entry(dir, manifest).is_none()
        && (!has_typed_frame(manifest) || !dir.join(&manifest.entrypoint).is_file())
    {
        return None;
    }
    Some(())
}

fn launchable_browser_capsule(
    data_dir: &Path,
    (dir, manifest): (PathBuf, CapsuleManifest),
    platform: &str,
) -> Option<LaunchableBrowserCapsule> {
    launchable_entry(data_dir, &dir, &manifest, platform)?;
    let typed_frame = has_typed_frame(&manifest);
    Some(LaunchableBrowserCapsule {
        typed_frame,
        name: manifest.name,
        window_policy: manifest.window_policy,
        description: manifest.description,
        role: manifest.role,
        entrypoint: manifest.entrypoint,
        icon: manifest.icon,
        screen: typed_frame && has_larger_screen(&manifest.wit_interfaces),
    })
}

/// The installed app that opens content: a page, or a sealed app that Home
/// shows a screen of.
fn installed_viewer((dir, manifest): (PathBuf, CapsuleManifest)) -> Option<CapsuleManifest> {
    if page_entry(&dir, &manifest).is_none() {
        let sealed = manifest.is_component_capsule()
            && has_larger_screen(&manifest.wit_interfaces)
            && dir.join(&manifest.entrypoint).is_file();
        if !sealed {
            return None;
        }
    }
    (manifest.role == CapsuleRole::Viewer).then_some(manifest)
}

pub(crate) fn list_viewer_bound_capsules(data_dir: &Path, viewer: &str) -> Vec<ViewerBoundCapsule> {
    let Some(apps) = InstalledApps::read(data_dir) else {
        return Vec::new();
    };
    let manifests = apps.manifests();
    viewer_bound_capsules(data_dir, &apps, &manifests, viewer)
}

fn viewer_bound_capsules(
    data_dir: &Path,
    apps: &InstalledApps,
    manifests: &[CapsuleManifest],
    viewer: &str,
) -> Vec<ViewerBoundCapsule> {
    let Some(viewer_manifest) = apps.app(viewer).and_then(installed_viewer) else {
        return Vec::new();
    };
    let screen = has_larger_screen(&viewer_manifest.wit_interfaces);
    let root = installed_capsules_root(data_dir);
    manifests
        .iter()
        .filter(|manifest| {
            manifest.role == CapsuleRole::Content
                && manifest.capsule_type == CapsuleType::Data
                && manifest.viewer.as_deref() == Some(viewer)
                && root
                    .join(&manifest.name)
                    .join(&manifest.entrypoint)
                    .is_file()
        })
        .cloned()
        .map(|manifest| ViewerBoundCapsule {
            name: manifest.name,
            window_policy: viewer_manifest.window_policy,
            screen,
            description: manifest.description,
            viewer: viewer.to_string(),
            entrypoint: manifest.entrypoint,
            storage: manifest.permissions.storage,
            icon: manifest.icon,
        })
        .collect()
}

pub(crate) fn list_all_viewer_bound_capsules(data_dir: &Path) -> Vec<ViewerBoundCapsule> {
    let Some(apps) = InstalledApps::read(data_dir) else {
        return Vec::new();
    };
    let manifests = apps.manifests();
    // By viewer, then by name.
    launchable_browser_capsules(data_dir, &apps, &crate::setup::detect_platform())
        .into_iter()
        .filter(|capsule| capsule.role == CapsuleRole::Viewer)
        .flat_map(|viewer| viewer_bound_capsules(data_dir, &apps, &manifests, &viewer.name))
        .collect()
}

/// The entry of [`list_all_viewer_bound_capsules`] for one piece of content.
pub(super) fn viewer_bound_capsule_for(data_dir: &Path, name: &str) -> Option<ViewerBoundCapsule> {
    let apps = InstalledApps::read(data_dir)?;
    let content = apps.app(name)?;
    let viewer = apps.app(content.1.viewer.as_deref()?)?;
    launchable_entry(
        data_dir,
        &viewer.0,
        &viewer.1,
        &crate::setup::detect_platform(),
    )?;
    content_with_viewer(content, installed_viewer(viewer)?)
}

pub(crate) fn resolve_viewer_bound_capsule(
    data_dir: &Path,
    name: &str,
    viewer: &str,
) -> Option<ViewerBoundCapsule> {
    let apps = InstalledApps::read(data_dir)?;
    content_with_viewer(apps.app(name)?, installed_viewer(apps.app(viewer)?)?)
}

fn content_with_viewer(
    (candidate, manifest): (PathBuf, CapsuleManifest),
    viewer_manifest: CapsuleManifest,
) -> Option<ViewerBoundCapsule> {
    let viewer = viewer_manifest.name.as_str();
    if manifest.role == CapsuleRole::Content
        && manifest.capsule_type == CapsuleType::Data
        && manifest.viewer.as_deref() == Some(viewer)
        && candidate.join(&manifest.entrypoint).is_file()
    {
        return Some(ViewerBoundCapsule {
            name: manifest.name,
            window_policy: viewer_manifest.window_policy,
            screen: has_larger_screen(&viewer_manifest.wit_interfaces),
            description: manifest.description,
            viewer: viewer.to_string(),
            entrypoint: manifest.entrypoint,
            storage: manifest.permissions.storage,
            icon: manifest.icon,
        });
    }

    None
}

pub(crate) fn is_viewer_capsule(data_dir: &Path, viewer: &str) -> bool {
    viewer != HOME_CAPSULE_ID && is_launchable_viewer_capsule(data_dir, viewer)
}

fn resolve_browser_capsule(data_dir: &Path, app: &str) -> Result<BrowserCapsule, StatusCode> {
    let (dir, manifest) = InstalledApps::read(data_dir)
        .and_then(|apps| apps.app(app))
        .ok_or(StatusCode::NOT_FOUND)?;
    browser_capsule(&dir, manifest).ok_or(StatusCode::NOT_FOUND)
}

fn resolve_declared_asset_capsule(
    data_dir: &Path,
    app: &str,
    requested_path: &str,
) -> Result<BrowserCapsule, StatusCode> {
    let (candidate, manifest) = InstalledApps::read(data_dir)
        .and_then(|apps| apps.app(app))
        .ok_or(StatusCode::NOT_FOUND)?;
    let requested_relative = requested_path.trim();
    if !declared_content_icon_paths(&manifest)
        .into_iter()
        .any(|relative| relative == requested_relative)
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

fn is_launchable_viewer_capsule(data_dir: &Path, viewer: &str) -> bool {
    matches!(
        resolve_browser_capsule(data_dir, viewer),
        Ok(capsule) if capsule.manifest.role == CapsuleRole::Viewer
    )
}

#[cfg(test)]
fn load_browser_capsule(dir: &Path, expected_name: &str) -> Option<BrowserCapsule> {
    browser_capsule(dir, load_capsule_manifest(dir, expected_name)?)
}

fn browser_capsule(dir: &Path, manifest: CapsuleManifest) -> Option<BrowserCapsule> {
    let (root, entrypoint) = page_entry(dir, &manifest)?;
    Some(BrowserCapsule {
        root,
        entrypoint,
        manifest,
    })
}

// The inventory already read and validated this manifest for this lookup.
fn page_entry(dir: &Path, manifest: &CapsuleManifest) -> Option<(PathBuf, String)> {
    // A name-only document lookup has no proof of the pinned closure.
    if manifest.has_pinned_requirements() {
        return None;
    }

    if manifest.capsule_type == CapsuleType::Data
        && manifest.entrypoint.ends_with(".html")
        && dir.join(&manifest.entrypoint).is_file()
    {
        return Some((dir.to_path_buf(), manifest.entrypoint.clone()));
    }

    if manifest.is_component_capsule() {
        return None;
    }

    let browser_root = dir.join("browser");
    let browser_entrypoint = browser_root.join("index.html");
    if browser_entrypoint.is_file() {
        return Some((browser_root, "index.html".to_string()));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installed_services_component_cannot_launch() {
        let home = tempfile::tempdir().unwrap();
        let name = crate::api::gateway::SHARING_APP;
        activate_test_capsule(home.path(), name);
        let dir = home.path().join("capsules").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capsule.json"),
            include_str!("../../../../../capsules/services/capsule.json"),
        )
        .unwrap();
        let manifest = load_capsule_manifest(&dir, name).unwrap();
        assert!(has_typed_frame(&manifest));
        fs::write(dir.join(&manifest.entrypoint), b"\0asm").unwrap();
        let platform = crate::setup::detect_platform();
        assert!(launchable_browser_capsule(home.path(), (dir, manifest), &platform).is_none());
    }

    #[test]
    fn old_archive_and_agent_pages_are_neither_offered_nor_served() {
        let home = tempfile::tempdir().unwrap();
        for (name, role) in [
            ("archive-manager", "viewer"),
            ("agent-host", "app"),
            ("people", "app"),
            (crate::api::gateway::SHARING_APP, "app"),
        ] {
            write_test_wasm_browser_capsule(home.path(), name, name, role);
            let apps = InstalledApps::read(home.path()).unwrap();
            let (dir, manifest) = apps.app(name).unwrap();
            assert!(manifest.agent.is_none());
            assert!(dir.join("browser/index.html").is_file());
            let platform = crate::setup::detect_platform();
            assert!(launchable_browser_capsule(home.path(), (dir, manifest), &platform).is_none());
            assert_eq!(
                no_longer_a_page(name).unwrap().status(),
                StatusCode::NOT_FOUND
            );
        }
    }

    /// The emulator was a page. One of an earlier version still opens, and the
    /// address of a sealed one says that it is none any more.
    #[tokio::test]
    async fn the_old_address_of_a_sealed_app_says_so_and_an_old_page_still_opens() {
        let home = tempfile::tempdir().unwrap();
        let ask = |path| {
            let none = axum::http::HeaderMap::new();
            let home = home.path();
            async move {
                let answer = serve_browser_capsule_path(home, &none, "gba-emulator", path).await;
                let status = answer.status();
                let body = axum::body::to_bytes(answer.into_body(), 1024).await;
                (status, String::from_utf8(body.unwrap().to_vec()).unwrap())
            }
        };
        write_test_wasm_browser_capsule(home.path(), "gba-emulator", "Games", "viewer");
        assert_eq!(ask(None).await.0, StatusCode::OK);
        let installed = home.path().join("capsules/gba-emulator");
        fs::remove_dir_all(installed.join("browser")).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../capsules/gba-emulator/capsule.json");
        fs::copy(source, installed.join("capsule.json")).unwrap();
        for path in [None, Some("index.html"), Some("mgba.js")] {
            let gone = "web_projection_removed: gba-emulator".to_string();
            assert_eq!(ask(path).await, (StatusCode::NOT_FOUND, gone), "{path:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn app4_sealed_wallet_retires_pages_but_keeps_its_icon() {
        let home = tempfile::tempdir().unwrap();
        activate_test_capsule(home.path(), "wallet");
        let dir = home.path().join("capsules/wallet");
        fs::create_dir_all(dir.join("icons")).unwrap();
        fs::write(
            dir.join("capsule.json"),
            include_str!("../../../../../capsules/_next/wallet/capsule.json"),
        )
        .unwrap();
        fs::write(dir.join("wallet.component.wasm"), b"\0asm").unwrap();
        fs::write(dir.join("icons/icon-32.png"), b"icon").unwrap();
        let gone = "web_projection_removed: wallet";
        let headers = test_request_headers();
        for (path, status, expected) in [
            (None, StatusCode::NOT_FOUND, gone),
            (Some("index.html"), StatusCode::NOT_FOUND, gone),
            (Some("browser/index.html"), StatusCode::NOT_FOUND, gone),
            (Some("icons/icon-32.png"), StatusCode::OK, "icon"),
        ] {
            let response = serve_browser_capsule_path(home.path(), &headers, "wallet", path).await;
            assert_eq!(response.status(), status, "{path:?}");
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(body, expected, "{path:?}");
        }
    }

    #[tokio::test]
    async fn component_capsule_web_path_is_named_404() {
        let dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(dir.path(), "home-cli", "Home CLI", "shell");
        for app in NO_LONGER_A_PAGE {
            // The page of an earlier version can still lie there.
            let old = dir.path().join("capsules").join(app).join("browser");
            fs::create_dir_all(&old).unwrap();
            fs::write(old.join("index.html"), "an old page").unwrap();
            let script = format!("{app}.js");
            for path in [
                None,
                Some("index.html"),
                Some("browser/index.html"),
                Some(script.as_str()),
            ] {
                let response = serve_browser_capsule_path(
                    dir.path(),
                    &axum::http::HeaderMap::new(),
                    app,
                    path,
                )
                .await;
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                assert_eq!(
                    axum::body::to_bytes(response.into_body(), 1024)
                        .await
                        .unwrap(),
                    format!("web_projection_removed: {app}")
                );
            }
            let root = serve_browser_app_root(AxumPath(app.to_string())).await;
            assert_eq!(root.status(), StatusCode::NOT_FOUND);
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../capsules")
                .join(app);
            assert!(!source.join("browser").exists());
            // The older desktop and the windows of browser wallets are gone altogether.
            if app == super::super::gateway::HOME_GUI_SHELL_ID
                || super::super::gateway::is_wallet_connector_capsule_id(app)
            {
                assert!(!source.exists());
                continue;
            }
            let manifest = load_capsule_manifest(&source, app).unwrap();
            assert!(manifest.is_component_capsule());
            assert!(load_browser_capsule(&source, app).is_none());
            // Agent Host has no launcher icon.
            let icons = if app == "agent-host" { 0 } else { 4 };
            assert_eq!(declared_content_icon_paths(&manifest).len(), icons);
        }
    }

    #[tokio::test]
    async fn wallets_of_the_browser_have_no_page_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        for app in ["wallet-metamask", "wallet-unisat"] {
            write_test_wasm_browser_capsule(dir.path(), app, "Wallet", "app");
            let response =
                serve_browser_capsule_path(dir.path(), &axum::http::HeaderMap::new(), app, None)
                    .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{app}");
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap(),
                format!("web_projection_removed: {app}")
            );
            let root = serve_browser_app_root(AxumPath(app.to_string())).await;
            assert_eq!(root.status(), StatusCode::NOT_FOUND, "{app}");
        }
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
        let first = serve_checked_capsule_asset(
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
        let again = serve_checked_capsule_asset(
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
        let changed = serve_checked_capsule_asset(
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

    /// A page of 1.7 MB of text took a phone on a poor line 9 s of loading. The same files go out
    /// packed there, and as they are on this computer itself.
    #[cfg(unix)]
    #[tokio::test]
    async fn page_text_is_packed_for_a_browser_that_is_not_on_this_computer() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_browser_capsule(data_dir.path(), "test-browser", "Browser test", "app");
        let folder = data_dir.path().join("capsules/test-browser");
        let text = "export const words = 'the same words again and again';\n".repeat(200);
        fs::write(folder.join("browser.js"), &text).unwrap();
        fs::write(folder.join("small.js"), "export {};\n").unwrap();
        fs::write(folder.join("picture.png"), &text).unwrap();
        let get = |host: &'static str, encodings: Option<&'static str>, file: &'static str| {
            let data_dir = data_dir.path().to_owned();
            async move {
                let mut headers = axum::http::HeaderMap::new();
                headers.insert("host", host.parse().unwrap());
                if let Some(encodings) = encodings {
                    headers.insert("accept-encoding", encodings.parse().unwrap());
                }
                let query = Some("v=browser-20260907c");
                let answer = serve_checked_capsule_asset(
                    &data_dir,
                    &headers,
                    "test-browser",
                    Some(file),
                    query,
                )
                .await;
                assert_eq!(answer.status(), StatusCode::OK);
                let names_it = answer.headers().contains_key("vary");
                assert_eq!(names_it, host == "home.example");
                let packed = answer.headers().get("content-encoding").cloned();
                let etag = answer.headers().get("etag").cloned();
                let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
                    .await
                    .unwrap();
                (packed, body, etag)
            }
        };
        let away = "home.example";
        let (packed, body, tag) = get(away, Some("gzip, deflate, br"), "browser.js").await;
        assert_eq!(packed.unwrap(), "gzip");
        assert!(body.len() * 10 < text.len());
        let mut opened = String::new();
        let mut reader = flate2::read::GzDecoder::new(body.as_ref());
        std::io::Read::read_to_string(&mut reader, &mut opened).unwrap();
        assert_eq!(opened, text);
        for (host, encodings, file) in [
            ("localhost:8090", Some("gzip, deflate, br"), "browser.js"),
            (away, None, "browser.js"),
            (away, Some("br, gzip;q=0"), "browser.js"),
            (away, Some("gzip"), "small.js"),
            (away, Some("gzip"), "picture.png"),
        ] {
            let (packed, body, other) = get(host, encodings, file).await;
            assert!(packed.is_none(), "{host} {encodings:?} {file}");
            assert_eq!(body, fs::read(folder.join(file)).unwrap());
            assert_ne!(other, tag);
        }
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
        let first = serve_checked_capsule_asset(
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
        let cached = serve_checked_capsule_asset(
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
        write_test_components_manifest(
            data_dir.path(),
            &["browser", "gba-emulator", "gba-nonogram"],
        );

        assert!(resolve_browser_capsule(data_dir.path(), "browser").is_err());
        assert!(resolve_browser_capsule(data_dir.path(), "gba-emulator").is_err());
        assert!(
            resolve_viewer_bound_capsule(data_dir.path(), "gba-nonogram", "gba-emulator").is_none()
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

    /// Home starts Runtime as soon as its page asks for the desktop. Publish the
    /// coordinates between the two checks of the same script request.
    #[cfg(unix)]
    #[tokio::test]
    async fn installed_home_serves_the_desktop_while_runtime_publishes_coordinates() {
        use std::os::unix::fs::PermissionsExt;

        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home");
        let archive = crate::setup::tests::pack_tree(&source, "pkg");
        let (home, _) =
            crate::setup::release_closure_tests::install_browser_admission_fixture("home", archive);
        let data = &home.data;
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        crate::setup::wait_until_browser_stamps_are_stable(data);
        let headers = test_request_headers();
        let script = "gui/desk/here.js";
        let served = serve_checked_capsule_asset(data, &headers, "home", Some(script), None).await;
        assert_eq!(served.status(), StatusCode::OK);
        let path = data.join("capsules/home/browser").join(script);
        let expected = fs::read(source.join("browser").join(script)).unwrap();
        let admission = crate::setup::admit_browser_capsule_folder(data, "home")
            .await
            .unwrap();
        fs::write(crate::runtime_control::home_runtime_coord_path(data), b"{}").unwrap();
        let bytes = admission
            .read_asset(path.clone())
            .await
            .expect("GET /apps/home/gui/desk/here.js must survive Runtime startup");
        assert_eq!(bytes, expected);

        // A change to the root's own permissions still invalidates the read.
        let admission = crate::setup::admit_browser_capsule_folder(data, "home")
            .await
            .unwrap();
        let original = fs::metadata(data).unwrap().permissions();
        fs::set_permissions(data, fs::Permissions::from_mode(0o500)).unwrap();
        let refused = admission.read_asset(path.clone()).await;
        fs::set_permissions(data, original).unwrap();
        assert!(refused.is_err());

        fs::write(path, b"changed").unwrap();
        let response = serve_checked_capsule_asset(
            data,
            &headers,
            "home",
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

    /// The System app opens while Home saves sign-in state, as after a restart,
    /// when the person signs in and their windows reopen. The save happens
    /// inside the check of the page, so no timing decides this test.
    #[cfg(unix)]
    #[tokio::test]
    async fn installed_system_page_opens_while_home_saves_sign_in_state() {
        use tower::ServiceExt;

        // Home draws its own page for System, and this is a part of it.
        let part = "settings/page.js";
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home");
        let archive = crate::setup::tests::pack_tree(&source, "pkg");
        let (home, _) =
            crate::setup::release_closure_tests::install_browser_admission_fixture("home", archive);
        let auth = home.data.join("ElastOS/System/Auth");
        fs::create_dir_all(&auth).unwrap();
        let expected = fs::read(source.join("browser").join(part)).unwrap();
        let router = crate::api::gateway::gateway_router(GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Default::default(),
            cache_dir: home.data.join("cache"),
            data_dir: home.data.clone(),
        });
        let page = || async {
            let request = axum::http::Request::get(format!("/apps/home/{part}"))
                .header("host", "localhost")
                .body(axum::body::Body::empty())
                .unwrap();
            let page = router.clone().oneshot(request).await.unwrap();
            let status = page.status();
            let body = axum::body::to_bytes(page.into_body(), 1 << 20).await;
            (status, body.unwrap())
        };
        // On a coarse clock the save must not share its moment with this folder.
        crate::setup::wait_until_browser_stamps_are_stable(&auth);
        let state = auth.join("auth-state.json");
        let saved = state.clone();
        crate::setup::during_next_browser_check(&home.data, move || {
            // Home saves by writing a temporary file and renaming it.
            fs::write(saved.with_extension("tmp"), b"{}").unwrap();
            fs::rename(saved.with_extension("tmp"), saved).unwrap();
        });
        let checks = || crate::setup::browser_admission_judgments_under(&home.data);
        let before = checks();
        let during = page().await;
        assert!(state.exists(), "no save happened inside the check");
        assert_eq!(checks(), before + 1, "a save made Home check the app again");
        let good = (StatusCode::OK, axum::body::Bytes::from(expected));
        // Without a save the page opens, so a refusal above is about the save.
        assert_eq!(page().await, good);
        assert_eq!(
            during.0,
            StatusCode::OK,
            "a save during the check refused the page"
        );
        assert_eq!(during, good);
    }

    /// Somebody writes to an input inside the first checks of one request. Home checks again from
    /// the start, twice at most, and serves what the last check allowed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_page_request_checks_again_after_a_change_inside_its_check() {
        fn change_during(data: std::path::PathBuf, checks: usize) {
            let home = data.clone();
            crate::setup::during_next_browser_check(&home, move || {
                fs::write(data.join("config.toml"), format!("# change {checks}\n")).unwrap();
                if checks > 1 {
                    change_during(data, checks - 1);
                }
            });
        }
        for (changed, status) in [
            (1, StatusCode::OK),
            (2, StatusCode::OK),
            (3, StatusCode::NOT_FOUND),
        ] {
            let (home, _) = signed_browser_fixture(serde_json::json!([]));
            let serve = || async {
                let headers = test_request_headers();
                let page =
                    serve_browser_capsule_path(&home.data, &headers, "browser-fixture", None).await;
                let served = page.status();
                let body = axum::body::to_bytes(page.into_body(), 4096).await.unwrap();
                (served, body.to_vec())
            };
            change_during(home.data.clone(), changed);
            let (log, guard) = crate::setup::release_closure_tests::captured_warnings();
            let (served, body) = serve().await;
            drop(guard);
            assert_eq!(served, status, "{changed} changes");
            let refused = status != StatusCode::OK;
            assert_eq!(body.is_empty(), refused);
            assert_eq!(
                crate::setup::browser_admission_judgments_under(&home.data),
                if refused { 3 } else { changed + 1 },
                "every attempt is a full check, and there are three at most"
            );
            let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
            assert_eq!(log.lines().count(), usize::from(refused), "{log}");
            if refused {
                assert!(
                    log.contains(
                        "the inputs of browser-fixture changed during the check. Reload the page."
                    ),
                    "{log}"
                );
                assert!(
                    log.contains("config.toml") && !log.contains(home.data.to_str().unwrap()),
                    "{log}"
                );
                assert_eq!(serve().await.0, StatusCode::OK);
            }
        }
    }

    /// A write after admission and before the file is read starts the whole check again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_page_request_checks_again_after_a_change_before_its_file_is_read() {
        let (home, _) = signed_browser_fixture(serde_json::json!([]));
        let data = home.data.clone();
        crate::setup::during_next_browser_read(&home.data, move || {
            fs::write(data.join("config.toml"), b"# after admission\n").unwrap();
        });
        let before = crate::setup::browser_admission_judgments_under(&home.data);
        let page = serve_browser_capsule_path(
            &home.data,
            &test_request_headers(),
            "browser-fixture",
            None,
        )
        .await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(page.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            b"<!doctype html>".as_slice()
        );
        assert_eq!(
            crate::setup::browser_admission_judgments_under(&home.data),
            before + 2,
            "a change after admission starts the whole check again"
        );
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

    #[cfg(unix)]
    const REPAIR_ADVICE: &str = "The files for this page have changed. Stop Home and start it again to repair the page offline. Your files stay in place.";

    #[cfg(unix)]
    #[tokio::test]
    async fn home_explains_offline_repair_only_with_a_verified_archive() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home");
        let (home, row) = crate::setup::release_closure_tests::install_browser_admission_fixture(
            "home",
            crate::setup::tests::pack_tree(&source, "pkg"),
        );
        let data = &home.data;
        let archive = crate::release_closure::archive_path(data, &row).unwrap();
        let signed = fs::read(&archive).unwrap();
        let stray = data.join("capsules/home/.DS_Store");
        let headers = test_request_headers();
        let read = |asset: Option<&'static str>| {
            let headers = &headers;
            async move {
                let page = serve_browser_capsule_path(data, headers, "home", asset).await;
                let status = page.status();
                let bytes = axum::body::to_bytes(page.into_body(), 1 << 20)
                    .await
                    .unwrap();
                (status, bytes.to_vec())
            }
        };
        let original = (
            StatusCode::OK,
            fs::read(source.join("browser/index.html")).unwrap(),
        );
        let empty = (StatusCode::NOT_FOUND, Vec::new());
        let advice = (StatusCode::NOT_FOUND, REPAIR_ADVICE.as_bytes().to_vec());
        assert_eq!(read(None).await, original);
        fs::write(&stray, b"Finder").unwrap();
        assert_eq!(read(None).await, advice);
        assert_eq!(read(Some("app.js")).await, empty);
        let mut damaged = signed.clone();
        damaged[0] ^= 1;
        fs::write(&archive, damaged).unwrap();
        assert_eq!(read(None).await, empty);
        fs::remove_file(&archive).unwrap();
        assert_eq!(read(None).await, empty);
        fs::write(&archive, signed).unwrap();
        assert_eq!(read(None).await, advice);
        fs::remove_file(stray).unwrap();
        assert_eq!(read(None).await, original);
        fs::remove_file(archive).unwrap();
        assert_eq!(read(None).await, empty);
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
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            REPAIR_ADVICE.as_bytes()
        );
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

    fn pin_browser_dependency(dir: &Path) {
        let path = dir.join("capsule.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["requires"] = serde_json::json!([{
            "name": "viewer", "kind": "capsule",
            "cid": "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"
        }]);
        fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    }

    #[test]
    fn browser_lookup_excludes_pinned_apps_and_viewers_without_closure_proof() {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        for (name, role) in [("test-app", "app"), ("test-viewer", "viewer")] {
            write_test_wasm_browser_capsule(data, name, name, role);
            let dir = data.join("capsules").join(name);
            let listed = || {
                list_launchable_browser_capsules_for(data, &crate::setup::detect_platform())
                    .iter()
                    .any(|capsule| capsule.name == name)
            };
            assert!(load_browser_capsule(&dir, name).is_some(), "{name}");
            assert!(listed(), "{name}");
            assert_eq!(is_viewer_capsule(data, name), role == "viewer", "{name}");

            pin_browser_dependency(&dir);
            assert!(load_capsule_manifest(&dir, name)
                .unwrap()
                .has_pinned_requirements());
            assert!(load_browser_capsule(&dir, name).is_none(), "{name}");
            assert!(!listed(), "{name}");
            assert!(!is_viewer_capsule(data, name), "{name}");
        }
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

            pin_browser_dependency(&data_dir.path().join("capsules").join(name));
            let response = served().await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{name}");
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            // Admission refuses the pin before the route names the capsule.
            // The body stays empty, the same as any other admission refusal.
            assert!(body.is_empty(), "{name}");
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
        write_test_wasm_browser_capsule(data_dir.path(), "test-view", "Test view", "shell");

        {
            let shell = "test-view";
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
    async fn shell_tls_document_allows_only_its_same_origin_socket() {
        let data_dir = tempfile::tempdir().unwrap();
        write_test_wasm_browser_capsule(data_dir.path(), "test-view", "Test view", "shell");
        let mut headers = test_request_headers();
        headers.insert("host", "home.example.test".parse().unwrap());
        headers.insert("origin", "https://home.example.test".parse().unwrap());

        let response =
            serve_browser_capsule_path(data_dir.path(), &headers, "test-view", None).await;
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
                "test-view",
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
        for (app, script_extra, img_extra, media, ancestors) in [
            (
                "gba-emulator",
                " 'wasm-unsafe-eval'",
                "",
                "worker-src 'none'; media-src 'none'",
                "",
            ),
            (
                "elacity-player",
                "",
                "",
                "media-src HOME blob:",
                "; frame-ancestors 'none'",
            ),
            (
                "elacity-reader",
                " 'sha256-TjveGTlxVFTGeJb7FRPimOCdzEDxa2eVlMln+FIWZoM='",
                " blob:",
                "worker-src 'none'; media-src 'none'",
                "; frame-ancestors 'none'",
            ),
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
                let expected = format!("sandbox allow-scripts allow-forms allow-downloads; default-src {origin}; script-src 'self'{script_extra} {origin}; style-src {origin}; img-src {origin} data:{img_extra}; connect-src {origin}; {media}; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'{ancestors}");
                for path in [None, Some("index.html"), Some("details.html")] {
                    let response =
                        serve_browser_capsule_path(data_dir.path(), &headers, app, path).await;
                    assert_eq!(response.status(), StatusCode::OK, "{app}: {path:?}");
                    assert_eq!(response.headers()["content-security-policy"], expected);
                }
            }
        }
    }

    /// The page tests open the five pages under the rules of this list, and a
    /// page has none of its own: Safari never matches 'self' there.
    #[test]
    fn the_five_pages_in_a_tab_have_the_rules_that_their_tests_use() {
        let list = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../scripts/fixtures/tab-rules.json"
        ));
        let list: BTreeMap<String, String> = serde_json::from_str(list).unwrap();
        assert_eq!(list.len(), 5);
        for (app, rules) in list {
            assert!(super::super::gateway::gateway_home_tab::is_tab_app(&app));
            let served =
                shell_content_security_policy(&test_request_headers(), &app, true, false).unwrap();
            assert_eq!(
                served,
                rules.replace("HOME", "http://localhost:61180"),
                "{app}"
            );
        }
    }

    #[test]
    fn reader_policy_hash_matches_the_inline_import_map() {
        use base64::Engine as _;

        let index = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/elacity-reader/browser/index.html"
        ));
        let script = index
            .split_once("<script type=\"importmap\">")
            .and_then(|(_, tail)| tail.split_once("</script>"))
            .map(|(script, _)| script)
            .expect("reader index has one inline import map");
        let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script));
        assert_eq!(hash, "TjveGTlxVFTGeJb7FRPimOCdzEDxa2eVlMln+FIWZoM=");
        let csp =
            shell_content_security_policy(&test_request_headers(), "elacity-reader", true, false)
                .unwrap();
        assert!(csp.contains(&format!("'sha256-{hash}'")));
        assert!(csp.contains("img-src http://localhost:61180 data: blob:"));
        assert!(csp.contains("worker-src 'none'; media-src 'none'"));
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

    /// Agent Host is installed with Home and is not among the apps to open. The
    /// same app without its agent part is.
    #[test]
    fn the_app_of_an_agent_is_not_among_the_apps_to_open() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("capsules/agent-host");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("agent-host.component.wasm"), b"\0asm").unwrap();
        let rows = include_str!("../../../../../components.json");
        fs::write(home.path().join("components.json"), rows).unwrap();
        let shipped = include_str!("../../../../../capsules/agent-host/capsule.json");
        let mut manifest: serde_json::Value = serde_json::from_str(shipped).unwrap();
        let mut offered = || {
            fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
            manifest.as_object_mut().unwrap().remove("agent");
            assert!(load_capsule_manifest(&folder, "agent-host").is_some());
            let apps = list_launchable_browser_capsules(home.path());
            apps.iter().any(|app| app.name == "agent-host")
        };
        assert!(!offered(), "with its agent part");
        assert!(offered(), "without it");
    }

    #[test]
    fn sealed_home_desk_opens_as_a_home_view_only() {
        let root = tempfile::tempdir().unwrap();
        activate_test_capsule(root.path(), "home-desk");
        let dir = root.path().join("capsules/home-desk");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capsule.json"),
            include_str!("../../../../../capsules/home-desk/capsule.json"),
        )
        .unwrap();
        fs::write(dir.join("home-desk.component.wasm"), b"\0asm").unwrap();
        let mut manifest = load_capsule_manifest(&dir, "home-desk").unwrap();
        assert!(!is_typed_frame_contract(
            manifest.runtime_abi.as_ref(),
            &manifest.wit_interfaces,
        ));
        let desk = launchable_browser_capsule_for(root.path(), "home-desk", "linux-amd64").unwrap();
        assert!(desk.typed_frame);
        assert!(!desk.screen);
        let abi = manifest.runtime_abi.take();
        assert!(!has_typed_frame(&manifest));
        manifest.runtime_abi = abi;
        manifest.name = "other-shell".into();
        assert!(!has_typed_frame(&manifest));
        manifest.name = "home-desk".into();
        manifest.role = CapsuleRole::App;
        assert!(!has_typed_frame(&manifest));
    }

    #[test]
    fn only_a_screen_package_offers_a_frame() {
        let abi = elastos_common::CapsuleRuntimeAbi::ElastosComponentV1;
        let core = "elastos:core@0.1";
        for names in [vec![core], vec![core, "elastos:modules@0.1"]] {
            let pins = elastos_common::named_interfaces(&names);
            assert!(!is_typed_frame_contract(Some(&abi), &pins));
        }
        for ui in ["elastos:ui@0.2", "elastos:ui@0.3"] {
            let pins = elastos_common::named_interfaces(&[core, ui]);
            assert!(is_typed_frame_contract(Some(&abi), &pins));
            assert!(!is_typed_frame_contract(None, &pins));
        }
    }

    /// The helper has no screen. Even one with a screen runs only as an agent
    /// until its agent part is removed.
    #[test]
    fn an_app_for_agents_is_not_launchable() {
        let data_dir = tempfile::tempdir().unwrap();
        let shipped = include_str!("../../../../../capsules/helper/capsule.json");
        activate_test_capsule(data_dir.path(), "helper");
        let dir = data_dir.path().join("capsules/helper");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("helper.component.wasm"), b"\0asm").unwrap();
        let manifest: serde_json::Value = serde_json::from_str(shipped).unwrap();
        for (agent, screen, listed) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (false, true, true),
        ] {
            let mut manifest = manifest.clone();
            if !agent {
                manifest.as_object_mut().unwrap().remove("agent").unwrap();
            }
            if screen {
                manifest["wit_interfaces"] = serde_json::json!(elastos_common::app_interfaces());
            }
            fs::write(dir.join("capsule.json"), manifest.to_string()).unwrap();
            assert!(load_capsule_manifest(&dir, "helper").is_some(), "{agent}");
            let found = list_launchable_browser_capsules(data_dir.path());
            let found = found.iter().any(|capsule| capsule.name == "helper");
            assert_eq!(found, listed, "{agent}");
        }
    }

    #[test]
    fn sealed_browser_can_use_a_remote_engine_on_linux_amd64() {
        let root = tempfile::tempdir().unwrap();
        activate_test_capsule(root.path(), "browser");
        let dir = root.path().join("capsules/browser");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capsule.json"),
            include_str!("../../../../../capsules/browser/sealed/capsule.json"),
        )
        .unwrap();
        fs::write(dir.join("browser.component.wasm"), b"\0asm").unwrap();
        assert!(!crate::setup::browser_available("linux-amd64"));
        let app = launchable_browser_capsule_for(root.path(), "browser", "linux-amd64").unwrap();
        assert!(app.screen);
        assert!(launchable_browser_capsule_for(root.path(), "browser", "darwin-amd64").is_none());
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
    fn page_and_launch_each_read_the_current_manifest_once() {
        use crate::api::capsule_inventory::MANIFEST_READS;
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let platform = crate::setup::detect_platform();
        for title in ["First", "Changed"] {
            write_test_browser_capsule(data, "notes", title, "app");
            let before = MANIFEST_READS.get();
            let page = resolve_browser_capsule(data, "notes").unwrap();
            assert_eq!(page.manifest.description.as_deref(), Some(title));
            assert_eq!(MANIFEST_READS.get() - before, 1);
            let before = MANIFEST_READS.get();
            let app = launchable_browser_capsule_for(data, "notes", &platform).unwrap();
            assert_eq!(app.description.as_deref(), Some(title));
            assert_eq!(MANIFEST_READS.get() - before, 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn one_content_lookup_reads_one_inventory_and_both_manifests_once() {
        use crate::api::capsule_inventory::{readings, MANIFEST_READS};
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        write_test_browser_capsule(data, "viewer", "Viewer", "viewer");
        write_test_viewer_capsule(data, "content", "viewer", "game.gba", "Content");
        let inventories = readings(data);
        let before = MANIFEST_READS.get();
        let content = viewer_bound_capsule_for(data, "content").unwrap();
        assert_eq!(content.viewer, "viewer");
        assert_eq!(readings(data) - inventories, 1);
        assert_eq!(MANIFEST_READS.get() - before, 2);
        write_test_browser_capsule(data, "viewer", "Changed", "app");
        assert!(viewer_bound_capsule_for(data, "content").is_none());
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
}
