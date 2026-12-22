//! Admission at the gateway boundary, before an extractor can read a body.
use super::*;
use axum::http::{header::HOST, Method};
use std::collections::BTreeSet;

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

fn cli_mint_request(path: &str, method: &Method, headers: &HeaderMap) -> bool {
    method == Method::POST
        && matches!(
            path,
            "/api/home/cli-mint/request"
                | "/api/home/cli-mint/claim"
                | "/api/home/publisher-trust/request"
                | "/api/home/publisher-trust/claim"
        )
        && cli_mint_request_origin_allowed(headers)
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
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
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
    let public = read
        && (public_read(path)
            || public_publisher_bootstrap(&state.data_dir, path, request.uri().query()));
    let sign_in = sign_in_route(path, method) && same_gateway_origin(headers);
    let wallet_attempt = origin == Some("null")
        && gateway_walletconnect::attempt_route(path, method)
        && gateway_walletconnect::admit_attempt(&state, headers)
            .await
            .is_ok();
    let ticket =
        read && gateway_home_terminal::admitted_terminal_ticket(path, request.uri().query()).await;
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
    let cli_mint_request = cli_mint_request(path, method, headers);
    // The wallet attempt and WalletConnect transport routes skip this gate;
    // each checks its own admission, and the launch-token binding they reach
    // refuses an agent principal.
    #[cfg(unix)]
    let home_keys = method == Method::POST
        && matches!(
            path,
            "/api/auth/home/lock" | "/api/auth/home/unlock" | "/api/auth/home/wrap-keys"
        );
    #[cfg(not(unix))]
    let home_keys = false;
    #[cfg(unix)]
    if home_keys
        && super::super::home_lock_gateway::owner_session(
            &state.data_dir,
            headers,
            path == "/api/auth/home/wrap-keys",
        )
        .is_err()
    {
        return refused();
    }
    if !public
        && !home_keys
        && !sign_in
        && !wallet_attempt
        && !ticket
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
    if !public && !sign_in && !home_keys && !open_while_locked(path) {
        let dir = state.data_dir.clone();
        let open = crate::HomeKeyVault::is_unlocked(&dir)
            || !tokio::task::spawn_blocking(move || crate::home_key_custody::apps_locked(&dir))
                .await
                .unwrap_or(true);
        if !open {
            return (
                StatusCode::LOCKED,
                Json(serde_json::json!({
                    "code":"home_locked", "error":"Unlock Home first."
                })),
            )
                .into_response();
        }
    }
    if (sign_in || home_keys) && method == Method::POST {
        let peer = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        if let Err(response) =
            super::super::auth_gateway::admit_passkey_begin(&state.data_dir, peer, path)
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

/// The only API routes a locked Home still answers: signing in, unlocking,
/// approving a command from this computer, public package facts, and Wallet,
/// whose provider holds its own lock. A new route is closed until named here.
#[cfg(unix)]
fn open_while_locked(path: &str) -> bool {
    let Some(route) = path.strip_prefix("/api/") else {
        return true;
    };
    let connector = route
        .strip_prefix("apps/")
        .and_then(|app| app.split_once('/'))
        .is_some_and(|(app, rest)| app.starts_with("wallet") || rest.starts_with("wallet/"));
    connector
        || [
            "auth/",
            "home/cli-mint/",
            "capsules/",
            "carrier/bootstrap",
            "esp/initialize",
            "wallet/",
        ]
        .iter()
        .any(|open| route.starts_with(open))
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
