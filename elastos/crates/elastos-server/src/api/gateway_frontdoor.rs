//! Admission at the gateway boundary, before an extractor can read a body.
use super::*;
use axum::http::{header::HOST, Method};
use std::collections::BTreeSet;

const ASK_ON_THIS_COMPUTER: &str = "Ask for this on the computer that runs Home.";

#[derive(Clone, Default)]
pub(super) struct GatewayFrontDoor {
    authorities: BTreeSet<String>,
}

impl GatewayFrontDoor {
    pub(super) fn load(data_dir: &FsPath, api_url: &str) -> anyhow::Result<Self> {
        let url = url::Url::parse(api_url)?;
        let mut authorities = BTreeSet::from([canonical_authority(url.authority())?]);
        if matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
            let port = url.port_or_known_default().unwrap_or(80);
            for host in ["localhost", "127.0.0.1", "[::1]"] {
                authorities.insert(canonical_authority(&format!("{host}:{port}"))?);
            }
        }
        let config = match std::fs::read_to_string(data_dir.join("config.toml")) {
            Ok(config) => config.parse::<toml::Table>()?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
            Err(err) => return Err(err.into()),
        };
        if let Some(hosts) = config.get("gateway_allowed_hosts") {
            let hosts = hosts
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("gateway_allowed_hosts must be an array"))?;
            if hosts.len() > 32 {
                anyhow::bail!("gateway_allowed_hosts exceeds 32 names");
            }
            for host in hosts {
                let host = host
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("gateway host must be text"))?;
                authorities.insert(canonical_authority(host)?);
            }
        }
        Ok(Self { authorities })
    }

    fn allows_host(&self, headers: &HeaderMap) -> bool {
        single_header(headers, HOST.as_str())
            .and_then(|value| canonical_authority(value).ok())
            .is_some_and(|host| self.authorities.contains(&host))
    }
}

fn canonical_authority(value: &str) -> anyhow::Result<String> {
    if value.is_empty() || value.trim() != value || value.contains(['/', '@', '?', '#']) {
        anyhow::bail!("invalid gateway authority");
    }
    let authority = value.parse::<axum::http::uri::Authority>()?;
    let host = authority.host().to_ascii_lowercase();
    if host.ends_with('.')
        || host.contains('%')
        || authority.as_str() != authority.host() && authority.port_u16().is_none()
    {
        anyhow::bail!("invalid gateway authority");
    }
    Ok(match authority.port_u16() {
        Some(80) | None => host,
        Some(port) => format!("{host}:{port}"),
    })
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() || value.is_empty() {
        return None;
    }
    Some(value)
}

fn same_gateway_origin(headers: &HeaderMap) -> bool {
    let Some(host) = single_header(headers, "host") else {
        return false;
    };
    let scheme = if request_uses_tls(headers) {
        "https"
    } else {
        "http"
    };
    let Ok(expected) = url::Url::parse(&format!("{scheme}://{host}")) else {
        return false;
    };
    let origin = expected.origin().ascii_serialization();
    if headers.contains_key("origin") {
        return single_header(headers, "origin") == Some(origin.as_str());
    }
    if let Some(referer) = single_header(headers, "referer") {
        return url::Url::parse(referer).is_ok_and(|url| {
            url.origin() == expected.origin()
                && url.username().is_empty()
                && url.password().is_none()
        });
    }
    single_header(headers, "sec-fetch-site") == Some("same-origin")
}

/// These objects are public read-only data. API authority has a separate gate.
fn public_read(path: &str) -> bool {
    matches!(
        path,
        "/healthz"
            | "/install.sh"
            | "/release.json"
            | "/release-head.json"
            | "/.well-known/elastos/site-head.json"
    ) || path.starts_with("/artifacts/")
        || path == "/home"
        || path.starts_with("/home/")
        || path.starts_with("/apps/")
        || !path.starts_with("/api/") && !path.starts_with("/.well-known/")
}

/// A terminal may register a bound mint request, or claim its one grant,
/// before it holds a launch grant. `Origin: null` is a sandboxed frame.
/// A missing Origin, as from a terminal, may register or claim. Any other
/// Origin must name this gateway. The request and claim handlers apply this
/// same rule, so a launch token cannot skip it. Begin, approve, cancel, and
/// the waiting list stay behind the launch gate.
pub(super) fn cli_mint_request_origin_allowed(headers: &HeaderMap) -> bool {
    match single_header(headers, "origin") {
        None => !headers.contains_key("origin"),
        Some("null") => false,
        Some(_) => same_gateway_origin(headers),
    }
}

/// Calls that put a question on the owner's screen, or fetch its answer.
fn asks_the_owner(path: &str) -> bool {
    matches!(
        path,
        "/api/home/cli-mint/request"
            | "/api/home/cli-mint/claim"
            | "/api/home/publisher-trust/request"
            | "/api/home/publisher-trust/claim"
    )
}

/// Only a program on the computer that runs Home asks its owner. This is the
/// rule for creating the first owner, and here the Host alone names Home.
fn from_this_computer(headers: &HeaderMap, peer: Option<std::net::SocketAddr>) -> bool {
    let mut headers = headers.clone();
    headers.remove("origin");
    headers.remove("referer");
    // A socket for both address families shows an IPv4 sender in IPv6 form.
    let peer = peer.map(|peer| (peer.ip().to_canonical(), peer.port()).into());
    super::super::auth_gateway::local_first_owner_registration(&headers, peer)
}

/// Only the Home sign-in journey can begin without an existing launch.
fn sign_in_route(path: &str, method: &Method) -> bool {
    matches!(
        (method.as_str(), path),
        ("GET", "/api/auth/passkey/status")
            | (
                "POST",
                "/api/auth/passkey/register/begin"
                    | "/api/auth/passkey/register/complete"
                    | "/api/auth/passkey/authenticate/begin"
                    | "/api/auth/passkey/authenticate/complete"
                    | "/api/auth/passkey/authenticate/cancel"
                    | "/api/auth/wallet/signin/begin"
                    | "/api/auth/wallet/signin/select"
                    | "/api/auth/wallet/signin/complete"
                    | "/api/auth/wallet/cancel"
                    | "/api/auth/owner-recovery/begin"
                    | "/api/auth/owner-recovery/complete"
            )
            | ("GET", "/api/auth/home/lock-status")
    )
}

fn browser_api_path(path: &str) -> bool {
    path == "/api/apps/browser" || path.starts_with("/api/apps/browser/")
}

fn runtime_operator_route(path: &str, method: &Method) -> bool {
    let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["api", "apps", "browser", "pages", page, "input"])
        | ("POST", ["api", "apps", "browser", "pages", page, "operator-requests"]) => {
            !page.is_empty()
        }
        ("GET", ["api", "apps", "browser", "pages", page, "operator-requests", id])
        | (
            "POST",
            ["api", "apps", "browser", "pages", page, "operator-requests", id, "inspect" | "detach"],
        ) => !page.is_empty() && !id.is_empty(),
        _ => false,
    }
}

pub(super) fn public_publisher_bootstrap(
    data_dir: &FsPath,
    path: &str,
    query: Option<&str>,
) -> bool {
    if path != "/.well-known/elastos/carrier-bootstrap.json" {
        return false;
    }
    let publisher = url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
        .any(|(key, value)| key == "role" && value == "publisher");
    publisher
        && std::fs::read_to_string(data_dir.join("config.toml"))
            .ok()
            .and_then(|config| config.parse::<toml::Table>().ok())
            .and_then(|config| {
                config
                    .get("gateway_public_publisher_bootstrap")
                    .and_then(toml::Value::as_bool)
            })
            == Some(true)
}

pub(super) async fn gateway_admission(
    State(state): State<GatewayState>,
    Extension(frontdoor): Extension<GatewayFrontDoor>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    // A Browser machine's key stands for its launch token on Browser's Wallet
    // routes, and is nothing anywhere else.
    if let Some(key) = single_header(request.headers(), "x-elastos-home-token").filter(|value| {
        value.starts_with(gateway_browser::BROWSER_WALLET_KEY_PREFIX)
            && frontdoor.allows_host(request.headers())
    }) {
        let token = if gateway_browser::is_browser_wallet_path(request.uri().path()) {
            gateway_browser::launch_token_for_browser_wallet_key(&state.data_dir, key).await
        } else {
            None
        };
        let Some(token) = token.and_then(|token| HeaderValue::from_str(&token).ok()) else {
            return (
                StatusCode::FORBIDDEN,
                "This key opens Wallet calls of one open Browser page only",
            )
                .into_response();
        };
        request.headers_mut().insert("x-elastos-home-token", token);
    }
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|peer| peer.0);
    let headers = request.headers();
    let path = request.uri().path();
    let method = request.method();
    let refused = || {
        let reason = if matches!(
            path,
            "/api/apps/home/launch"
                | "/api/home/launch/content"
                | "/api/apps/home/launch/open"
                | "/api/apps/home/launch/resident"
        ) {
            "home_page_only"
        } else {
            "Gateway request requires an admitted host and caller"
        };
        (StatusCode::FORBIDDEN, reason).into_response()
    };
    if !frontdoor.allows_host(headers)
        || headers.contains_key("origin") && single_header(headers, "origin").is_none()
    {
        return refused();
    }
    let origin = single_header(headers, "origin");
    if origin.is_some_and(|origin| origin != "null") && !same_gateway_origin(headers) {
        return refused();
    }
    // A browser preflight carries header names, never the launch-token value.
    // Its response advertises the protocol; admission of the request still
    // requires the signed launch before any request body can be read. An
    // app reads this Home's local content store (`/content/<cid>`) with its
    // launch token too, so that read may be preflighted as well.
    if method == Method::OPTIONS {
        let requested_method = single_header(headers, "access-control-request-method");
        let requested_headers =
            single_header(headers, "access-control-request-headers").unwrap_or("");
        let api = path.starts_with("/api/")
            && matches!(
                requested_method,
                Some("GET" | "POST" | "PUT" | "DELETE" | "HEAD")
            );
        let content_read =
            path.starts_with("/content/") && matches!(requested_method, Some("GET" | "HEAD"));
        let attempt_preflight = gateway_walletconnect::attempt_route(
            path,
            &Method::from_bytes(requested_method.unwrap_or("").as_bytes())
                .unwrap_or(Method::OPTIONS),
        ) && requested_headers
            .split(',')
            .any(|h| h.trim().eq_ignore_ascii_case("x-elastos-wallet-attempt"));
        if origin == Some("null")
            && (attempt_preflight
                || requested_headers
                    .split(',')
                    .any(|h| h.trim().eq_ignore_ascii_case("x-elastos-home-token")))
            && (api || content_read)
        {
            let mut response = StatusCode::NO_CONTENT.into_response();
            apply_capsule_cors_headers(response.headers_mut(), &HeaderValue::from_static("null"));
            response.headers_mut().insert(
                "access-control-allow-methods",
                HeaderValue::from_static(if api {
                    "GET, POST, PUT, DELETE, HEAD"
                } else {
                    "GET, HEAD"
                }),
            );
            response.headers_mut().insert(
                "access-control-allow-headers",
                HeaderValue::from_static("content-type,x-elastos-home-token,x-elastos-step-up-token,x-elastos-wallet-attempt,x-elastos-wallet-instance,x-elastos-action-id,last-event-id,x-elastos-upload-offset,x-elastos-recovery-terminal,if-match,if-none-match,range"),
            );
            return response;
        }
        return refused();
    }
    let read = method == Method::GET || method == Method::HEAD;
    if path.starts_with("/api/apps/home/")
        // Launch routes admit Home-page or exported CLI grants below. The
        // wallet gate owns the other Home app routes.
        && !matches!(
            path,
            "/api/apps/home/launch"
                | "/api/apps/home/launch/open"
                | "/api/apps/home/launch/resident"
        )
        && gateway_home_system::require_home_active_shell_wallet_authority(&state.data_dir, headers)
            .is_err()
    {
        return refused();
    }
    let bootstrap =
        read && public_publisher_bootstrap(&state.data_dir, path, request.uri().query());
    let public = bootstrap || read && public_read(path);
    let sign_in = sign_in_route(path, method) && same_gateway_origin(headers);
    let wallet_attempt = origin == Some("null")
        && gateway_walletconnect::attempt_route(path, method)
        && gateway_walletconnect::admit_attempt(&state, headers)
            .await
            .is_ok();
    // An opaque connector cannot send a launch-token header on a WebSocket.
    // Its first bounded frame redeems capsule-scoped, single-use admission.
    let walletconnect_transport = method == Method::GET
        && path == "/api/apps/wallet-walletconnect/relay"
        && origin == Some("null");
    let runtime_session = runtime_operator_route(path, method)
        && headers.contains_key("authorization")
        && !headers.contains_key("origin")
        && !headers.contains_key("referer")
        && !headers.contains_key("sec-fetch-site");
    if runtime_session {
        if single_header(headers, "authorization").is_none() {
            return refused();
        }
        if let Err(response) =
            gateway_browser::gateway_browser_operator::admit_runtime_session(&state, headers).await
        {
            return response;
        }
    }
    // Home reopens Browser only for a signed Browser launch token that expired
    // or lost its session. Another app's token stays the generic refusal, and
    // so does every other route. A terminal may register a bound mint request,
    // or claim its one grant, without a launch grant. Begin, approve, cancel,
    // and the waiting list stay on the launch gate.
    let mut browser_launch_renewal = None;
    if asks_the_owner(path) && !from_this_computer(headers, peer) {
        return (StatusCode::FORBIDDEN, ASK_ON_THIS_COMPUTER).into_response();
    }
    let cli_mint_request =
        asks_the_owner(path) && method == Method::POST && cli_mint_request_origin_allowed(headers);
    // The wallet attempt and WalletConnect transport routes skip this gate;
    // each checks its own admission, and the launch-token binding they reach
    // refuses an agent principal.
    #[cfg(unix)]
    let home_keys = method == Method::POST
        && matches!(
            path,
            "/api/auth/home/lock"
                | "/api/auth/home/later"
                | "/api/auth/home/unlock"
                | "/api/auth/home/wrap-keys"
                | "/api/auth/home/change-passphrase"
        );
    #[cfg(not(unix))]
    let home_keys = false;
    #[cfg(unix)]
    if home_keys
        && super::super::home_lock_gateway::owner_session(
            &state.data_dir,
            headers,
            !matches!(path, "/api/auth/home/lock" | "/api/auth/home/unlock"),
        )
        .is_err()
    {
        return refused();
    }
    if !public
        && !home_keys
        && !sign_in
        && !wallet_attempt
        && !walletconnect_transport
        && !runtime_session
        && !cli_mint_request
    {
        match gateway_home_token::require_gateway_launch_for(&state.data_dir, headers, path) {
            Ok(()) => {}
            Err(err)
                if matches!(
                    path,
                    "/api/apps/home/launch"
                        | "/api/home/launch/content"
                        | "/api/apps/home/launch/open"
                        | "/api/apps/home/launch/resident"
                ) =>
            {
                let reason = err.to_string();
                return match reason.as_str() {
                    "home_cli_launch_grant_mismatch" => {
                        (StatusCode::FORBIDDEN, "home_cli_launch_grant_mismatch").into_response()
                    }
                    gateway_home_token::GATEWAY_AGENT_REFUSAL => (
                        StatusCode::FORBIDDEN,
                        gateway_home_token::GATEWAY_AGENT_REFUSAL,
                    )
                        .into_response(),
                    _ => refused(),
                };
            }
            Err(_) if browser_api_path(path) => {
                if let Some(err) =
                    gateway_home_token::browser_launch_reopen_error(&state.data_dir, headers)
                {
                    browser_launch_renewal = Some(gateway_provider_error_response("browser", err));
                } else {
                    return refused();
                }
            }
            // A page's read of its kept launch answers a refused token as it
            // answers everything else it does not serve: `not_found`.
            Err(_) if gateway_home_token::launch_read_page(path).is_some() => {
                return (StatusCode::NOT_FOUND, "not_found").into_response();
            }
            Err(_) => return refused(),
        }
    }
    #[cfg(unix)]
    // Signing in with a phone wallet uses its own bounded attempt. A WebSocket
    // cannot send headers, so the relay checks the attempt or the lock itself.
    let opens = sign_in || home_keys || wallet_attempt || walletconnect_transport;
    #[cfg(unix)]
    let page = read
        && page_while_locked(
            request
                .extensions()
                .get::<axum::extract::MatchedPath>()
                .map(|route| route.as_str()),
            path,
        );
    #[cfg(unix)]
    let needs_open_home = !page && !bootstrap && !opens && !open_while_locked(path, method);
    #[cfg(unix)]
    if needs_open_home && is_locked(&state.data_dir).await {
        return locked_response();
    }
    if (sign_in || home_keys) && method == Method::POST {
        let source = super::super::auth_gateway::signin_source(&state.data_dir, headers, peer);
        if let Err(response) =
            super::super::auth_gateway::admit_passkey_begin(&state.data_dir, source, path)
        {
            return *response;
        }
    }
    let private_wallet = path.starts_with("/api/auth/wallet") || wallet_attempt;
    let opaque = origin == Some("null");
    let mut response = if let Some(response) = browser_launch_renewal {
        response
    } else {
        next.run(request).await
    };
    #[cfg(unix)]
    if needs_open_home {
        response = end_with_the_home(&state.data_dir, read, response).await;
    }
    if private_wallet {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if opaque && (public || !sign_in) {
        apply_capsule_cors_headers(response.headers_mut(), &HeaderValue::from_static("null"));
        response.headers_mut().insert(
            "access-control-expose-headers",
            HeaderValue::from_static(
                "etag,content-disposition,x-elastos-request-id,x-elastos-transfer-receipt",
            ),
        );
    }
    response
}

#[cfg(unix)]
fn locked_response() -> Response {
    let body = serde_json::json!({ "code": "home_locked", "error": "Unlock Home first." });
    (StatusCode::LOCKED, Json(body)).into_response()
}

#[cfg(unix)]
async fn is_locked(dir: &FsPath) -> bool {
    if crate::HomeKeyVault::is_unlocked(dir) {
        return false;
    }
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || crate::home_key_custody::apps_locked(&dir))
        .await
        .unwrap_or(true)
}

/// Returns when Home locks. Everything that stays open waits for this: each
/// answer without a known end below, and each WebSocket in its own handler.
pub(super) async fn home_locked(dir: &FsPath) {
    let mut closings = crate::home_key_custody::CLOSINGS.subscribe();
    loop {
        #[cfg(unix)]
        if is_locked(dir).await {
            return;
        }
        #[cfg(not(unix))]
        let _ = dir;
        if closings.changed().await.is_err() {
            return;
        }
    }
}

/// An answer that needed an open Home ends with it. A read that finishes after
/// the lock is refused. Live updates have no last part and simply end. Any
/// other stream breaks off, so nobody takes a part of a file for the whole.
#[cfg(unix)]
async fn end_with_the_home(dir: &FsPath, read: bool, response: Response) -> Response {
    use axum::body::HttpBody as _;
    use futures_lite::StreamExt as _;
    if response.body().size_hint().exact().is_some() {
        let refuse = read && is_locked(dir).await;
        return if refuse { locked_response() } else { response };
    }
    let live = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .is_some_and(|kind| kind.starts_with("text/event-stream"));
    let dir = dir.to_path_buf();
    let locked = Box::pin(async move { home_locked(&dir).await });
    let (parts, body) = response.into_parts();
    let open = Some((body.into_data_stream(), locked));
    let body = futures_lite::stream::unfold(open, move |open| async move {
        let (mut body, mut locked) = open?;
        tokio::select! {
            biased;
            () = &mut locked => {
                (!live).then(|| (Err(std::io::Error::other("Home locked")), None))
            }
            part = body.next() => match part? {
                Ok(part) => Some((Ok(part), Some((body, locked)))),
                Err(error) => Some((Err(std::io::Error::other(error)), None)),
            },
        }
    });
    Response::from_parts(parts, axum::body::Body::from_stream(body))
}

/// The pages a locked Home still serves, by route: its own pages, which hold no
/// data, what this Home published for everybody, and content by its address,
/// which checks the lock itself. A new route is closed until it is named here.
#[cfg(unix)]
fn page_while_locked(route: Option<&str>, path: &str) -> bool {
    // The owner's public site also gets every address that no route names.
    if path.starts_with("/api/") {
        return false;
    }
    matches!(
        route,
        Some(
            super::HOME_ROUTE
                | "/home"
                | "/home/*path"
                | "/apps/home"
                | "/apps/home/"
                | "/apps/:app"
                | "/apps/:app/"
                | "/apps/:app/*path"
                | "/"
                | "/*path"
                | "/healthz"
                | "/install.sh"
                | "/release.json"
                | "/release-head.json"
                | "/artifacts/*path"
                | "/.well-known/elastos/site-head.json"
                | "/s/:cid"
                | "/s/:cid/"
                | "/s/:cid/*path"
                | "/content/:cid"
                | "/content/:cid/*path"
                | "/ipfs/:cid"
                | "/ipfs/:cid/"
                | "/ipfs/:cid/*path"
        )
    )
}

/// What a locked Home answers besides those pages and the exact sign-in and
/// Home key routes: the session itself, and approving a command from this computer.
/// Everything else is closed, so a new route is closed until it is named here.
#[cfg(unix)]
fn open_while_locked(path: &str, method: &Method) -> bool {
    let session = method == Method::POST
        && matches!(
            path,
            "/api/auth/sessions/refresh" | "/api/auth/sessions/sign-out"
        );
    session || path.starts_with("/api/home/cli-mint/")
}

/// Home-page provenance or an exported CLI grant, followed by human owner authority.
pub(in crate::api) fn home_resident_owner_context(
    data_dir: &FsPath,
    headers: &HeaderMap,
) -> anyhow::Result<HomeLaunchTokenContext> {
    let context = gateway_home_token::require_home_page_or_cli_launch_context(data_dir, headers)?;
    if headers.contains_key("origin")
        || headers.contains_key("referer")
        || headers.contains_key("sec-fetch-site")
    {
        gateway_home_cli_mint::home_admin_context(data_dir, headers)?;
    } else {
        gateway_home_token::require_resident_owner(data_dir, &context)?;
    }
    Ok(context)
}

/// Live updates simply end with the lock. A download breaks off, so nobody
/// takes the part that arrived for the whole file.
#[cfg(all(test, unix))]
#[tokio::test]
async fn a_lock_ends_live_updates_and_breaks_off_a_download() {
    use futures_lite::{stream, StreamExt as _};
    for (kind, live) in [
        ("text/event-stream; charset=utf-8", true),
        ("application/octet-stream", false),
    ] {
        let home = tempfile::tempdir().unwrap();
        crate::auth::archive_custody::unlock_fixture(home.path());
        let first = stream::once(Ok::<_, std::io::Error>("first part"));
        let answer = Response::builder()
            .header(axum::http::header::CONTENT_TYPE, kind)
            .body(axum::body::Body::from_stream(
                first.chain(stream::pending()),
            ))
            .unwrap();
        let mut parts = end_with_the_home(home.path(), true, answer)
            .await
            .into_body()
            .into_data_stream();
        assert_eq!(parts.next().await.unwrap().unwrap(), "first part", "{kind}");
        crate::HomeKeyVault::lock(home.path());
        let end = tokio::time::timeout(std::time::Duration::from_secs(10), parts.next())
            .await
            .unwrap_or_else(|_| panic!("{kind} stayed open after the lock"));
        if live {
            assert!(end.is_none(), "{kind} did not end cleanly: {end:?}");
        } else {
            let error = end.expect("a download must not look complete").unwrap_err();
            assert_eq!(error.to_string(), "Home locked", "{kind}");
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn a_locked_home_answers_only_sign_in_and_unlock() {
    let open = |method: Method, path: &str| open_while_locked(path, &method);
    assert!(page_while_locked(Some("/home/*path"), "/home/shell.js"));
    assert!(page_while_locked(Some("/*path"), "/about.html"));
    for (route, path) in [
        (None, "/"),
        (Some("/*path"), "/api/apps/a-later-app/anything"),
        (Some("/launch/:id/page/*path"), "/launch/1/page/index.html"),
        (
            Some("/.well-known/elastos/carrier-bootstrap.json"),
            "/.well-known/elastos/carrier-bootstrap.json",
        ),
        (Some("/a-later-page"), "/a-later-page"),
    ] {
        assert!(!page_while_locked(route, path), "{path}");
    }
    for (method, path) in [
        (Method::POST, "/api/auth/sessions/refresh"),
        (Method::POST, "/api/auth/sessions/sign-out"),
        (Method::POST, "/api/home/cli-mint/waiting"),
    ] {
        assert!(open(method, path), "{path}");
    }
    for (method, path) in [
        (Method::GET, "/.well-known/elastos/carrier-bootstrap.json"),
        (Method::GET, "/api/auth/passkeys"),
        (Method::POST, "/api/auth/passkey/add/begin"),
        (Method::GET, "/api/auth/recovery/status"),
        (Method::POST, "/api/auth/recovery/full-export"),
        (Method::POST, "/api/auth/recovery/kit-saved"),
        (Method::GET, "/api/auth/wallet-methods"),
        (Method::POST, "/api/capsules/interfaces/invoke"),
        (Method::GET, "/api/apps/wallet/wallet/inventory"),
        (Method::POST, "/api/apps/system/wallet/default"),
        (Method::POST, "/api/apps/browser/wallet/read"),
        (Method::GET, "/api/apps/wallet-walletconnect/storage"),
        (Method::POST, "/api/apps/wallet-walletconnect/internet"),
        (Method::GET, "/api/apps/home/summary"),
        (Method::POST, "/api/provider/object/read"),
        (Method::GET, "/api/apps/a-later-app/anything"),
    ] {
        assert!(!open(method, path), "{path}");
    }
}
