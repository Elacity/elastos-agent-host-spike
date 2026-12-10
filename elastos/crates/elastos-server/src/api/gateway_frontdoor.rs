//! Admission at the gateway boundary, before an extractor can read a body.
use super::*;
use axum::http::{header::HOST, Method};
use std::collections::BTreeSet;
use std::sync::Mutex;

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

/// A middleware-issued admission is carried to the handler, so the same
/// request consumes its quota once. Only this module can construct the mark.
#[derive(Clone, Debug)]
pub(super) struct LocalRequestAdmission {
    home: PathBuf,
    bucket: usize,
}

/// One quota per Home and route. Every loopback address is the same machine,
/// so a local process that binds 127.0.0.x cannot take a fresh quota or crowd
/// out 127.0.0.1.
#[derive(Default)]
struct LocalRequestLimiter {
    homes: std::collections::BTreeMap<PathBuf, [std::collections::VecDeque<std::time::Instant>; 2]>,
}

impl LocalRequestLimiter {
    fn admit(&mut self, home: PathBuf, bucket: usize, now: std::time::Instant) -> Result<(), u64> {
        const WINDOW: std::time::Duration = std::time::Duration::from_secs(300);
        self.homes.retain(|_, windows| {
            for starts in windows.iter_mut() {
                while starts
                    .front()
                    .is_some_and(|start| now.saturating_duration_since(*start) >= WINDOW)
                {
                    starts.pop_front();
                }
            }
            windows.iter().any(|starts| !starts.is_empty())
        });
        if !self.homes.contains_key(&home) && self.homes.len() >= 256 {
            return Err(300);
        }
        let starts = &mut self.homes.entry(home).or_default()[bucket];
        if starts.len() >= 4 {
            let wait = WINDOW.saturating_sub(now.saturating_duration_since(starts[0]));
            return Err(wait.as_secs() + u64::from(wait.subsec_nanos() != 0));
        }
        starts.push_back(now);
        Ok(())
    }
}

fn local_request_limiter() -> &'static Mutex<LocalRequestLimiter> {
    static LIMITER: std::sync::OnceLock<Mutex<LocalRequestLimiter>> = std::sync::OnceLock::new();
    LIMITER.get_or_init(|| Mutex::new(LocalRequestLimiter::default()))
}

/// Capacity tests register more requests than one quota window allows. They
/// clear this Home's quota between registrations; the gates still run.
#[cfg(test)]
pub(super) fn forget_local_request_quota_for_test(data_dir: &FsPath) {
    let home = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    local_request_limiter()
        .lock()
        .expect("local request limiter")
        .homes
        .remove(&home);
}

/// Headers a reverse proxy adds. A local request carries none of them: a
/// proxy on 127.0.0.1 would otherwise make a remote client look local.
const PROXY_HEADERS: [&str; 14] = [
    "forwarded",
    "x-forwarded-for",
    "x-real-ip",
    "x-forwarded-host",
    "x-forwarded-proto",
    "via",
    "cf-connecting-ip",
    "true-client-ip",
    "x-client-ip",
    "x-original-forwarded-for",
    "x-cluster-client-ip",
    "x-forwarded-port",
    "x-forwarded-prefix",
    "x-forwarded-server",
];

/// The one Host header names this machine: localhost or a loopback address.
fn loopback_host_header(headers: &HeaderMap) -> bool {
    single_header(headers, HOST.as_str())
        .and_then(|value| value.parse::<axum::http::uri::Authority>().ok())
        .is_some_and(|authority| {
            let host = authority.host();
            let bare = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host);
            bare.eq_ignore_ascii_case("localhost")
                || bare
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.to_canonical().is_loopback())
        })
}

fn local_request_refused(reason: &'static str) -> Box<Response> {
    Box::new((StatusCode::FORBIDDEN, reason).into_response())
}

/// Socket identity owns local request registration. The peer must be
/// loopback, the Host must name loopback, and no proxy header may be present.
/// The table and each Home's two request pools are bounded.
pub(super) fn admit_local_request(
    data_dir: &FsPath,
    peer: Option<std::net::SocketAddr>,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    path: &str,
    carried: Option<&LocalRequestAdmission>,
) -> Result<LocalRequestAdmission, Box<Response>> {
    if !peer.is_some_and(|peer| peer.ip().to_canonical().is_loopback()) {
        return Err(local_request_refused(
            "local request requires a loopback peer",
        ));
    }
    if uri.scheme().is_some() || uri.authority().is_some() {
        return Err(local_request_refused(
            "local request requires an origin-form target",
        ));
    }
    if PROXY_HEADERS.iter().any(|name| headers.contains_key(*name)) {
        return Err(local_request_refused(
            "local request must not come through a proxy",
        ));
    }
    if !loopback_host_header(headers) {
        return Err(local_request_refused(
            "local request requires a loopback host",
        ));
    }
    let bucket = match path {
        "/api/home/cli-mint/request" => 0,
        "/api/home/publisher-trust/request" => 1,
        _ => return Err(local_request_refused("unknown local request")),
    };
    if !cli_mint_request_origin_allowed(headers) {
        return Err(local_request_refused(if bucket == 0 {
            "cli mint request origin is refused"
        } else {
            "publisher request origin refused"
        }));
    }
    let home = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if carried.is_some_and(|mark| mark.home == home && mark.bucket == bucket) {
        return Ok(LocalRequestAdmission { home, bucket });
    }
    let mut limiter = local_request_limiter().lock().map_err(|_| {
        Box::new(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "local request admission is unavailable",
            )
                .into_response(),
        )
    })?;
    limiter
        .admit(home.clone(), bucket, std::time::Instant::now())
        .map_err(|seconds| {
            Box::new(
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", seconds.to_string())],
                    "Too many local requests. Try again later.",
                )
                    .into_response(),
            )
        })?;
    Ok(LocalRequestAdmission { home, bucket })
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

fn walletconnect_transport_route(path: &str, method: &Method, origin: Option<&str>) -> bool {
    method == Method::GET
        && path == "/api/apps/wallet-walletconnect/relay"
        && origin == Some("null")
}

pub(super) async fn gateway_admission(
    State(state): State<GatewayState>,
    Extension(frontdoor): Extension<GatewayFrontDoor>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let headers = request.headers();
    let path = request.uri().path();
    let method = request.method();
    let refused = || {
        let reason = if matches!(path, "/api/apps/home/launch" | "/api/home/launch/content") {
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
        && path != "/api/apps/home/launch"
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
    let walletconnect_transport = walletconnect_transport_route(path, method, origin);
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
    if !public
        && !sign_in
        && !wallet_attempt
        && !ticket
        && !walletconnect_transport
        && !runtime_session
        && !cli_mint_request
    {
        match gateway_home_token::require_gateway_launch_for(&state.data_dir, headers, path) {
            Ok(()) => {}
            Err(err) if matches!(path, "/api/apps/home/launch" | "/api/home/launch/content") => {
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
    if sign_in && method == Method::POST {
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
    if method == Method::POST
        && matches!(
            path,
            "/api/home/cli-mint/request" | "/api/home/publisher-trust/request"
        )
    {
        let peer = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let admitted =
            match admit_local_request(&state.data_dir, peer, headers, request.uri(), path, None) {
                Ok(admitted) => admitted,
                Err(response) => return *response,
            };
        request.extensions_mut().insert(admitted);
    }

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

#[cfg(test)]
mod local_request_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn local_request_pools_are_bounded_separate_and_expire() {
        let mut limiter = LocalRequestLimiter::default();
        let now = Instant::now();
        for bucket in 0..2 {
            for _ in 0..4 {
                assert!(limiter.admit(PathBuf::from("home-a"), bucket, now).is_ok());
            }
            assert_eq!(
                limiter.admit(PathBuf::from("home-a"), bucket, now),
                Err(300)
            );
        }
        for home in 1..256 {
            assert!(limiter
                .admit(PathBuf::from(format!("home-{home}")), 0, now)
                .is_ok());
        }
        assert_eq!(limiter.homes.len(), 256);
        assert_eq!(limiter.admit(PathBuf::from("home-x"), 0, now), Err(300));
        assert!(limiter
            .admit(PathBuf::from("home-x"), 0, now + Duration::from_secs(300))
            .is_ok());
        assert_eq!(limiter.homes.len(), 1);
    }

    fn local_headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        headers
    }

    /// Every loopback address draws on one quota per Home and route, so
    /// rotating 127.0.0.x neither adds requests nor locks out 127.0.0.1 for
    /// the other route.
    #[test]
    fn loopback_addresses_share_one_quota_per_home() {
        let dir = tempfile::tempdir().unwrap();
        let headers = local_headers(&[("host", "127.0.0.1:61180")]);
        let path = "/api/home/publisher-trust/request";
        for address in 1..=4u32 {
            let peer =
                std::net::SocketAddr::from((std::net::Ipv4Addr::from(0x7f00_0000 + address), 1234));
            assert!(admit_local_request(
                dir.path(),
                Some(peer),
                &headers,
                &path.parse().unwrap(),
                path,
                None
            )
            .is_ok());
        }
        for peer in ["127.0.0.9:1234", "127.0.0.1:1234", "[::1]:1234"] {
            let refused = admit_local_request(
                dir.path(),
                Some(peer.parse().unwrap()),
                &headers,
                &path.parse().unwrap(),
                path,
                None,
            )
            .unwrap_err();
            assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS, "{peer}");
        }
        assert!(admit_local_request(
            dir.path(),
            Some("127.0.0.1:1234".parse().unwrap()),
            &headers,
            &"/api/home/cli-mint/request".parse().unwrap(),
            "/api/home/cli-mint/request",
            None
        )
        .is_ok());
    }

    /// A reverse proxy on 127.0.0.1 makes the socket peer loopback. Its
    /// headers or a public Host still refuse the request, before any quota.
    #[test]
    fn a_proxied_or_public_host_request_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let peer = Some("127.0.0.1:1234".parse().unwrap());
        let path = "/api/home/cli-mint/request";
        for header in PROXY_HEADERS {
            for value in ["127.0.0.1", "203.0.113.10", "for=127.0.0.1", "http"] {
                let headers = local_headers(&[("host", "127.0.0.1:61180"), (header, value)]);
                let refused = admit_local_request(
                    dir.path(),
                    peer,
                    &headers,
                    &path.parse().unwrap(),
                    path,
                    None,
                )
                .unwrap_err();
                assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{header}: {value}");
            }
        }
        for host in [
            None,
            Some("home.example"),
            Some("home.example:443"),
            Some("203.0.113.10:61180"),
            Some("localhost.example"),
        ] {
            let headers = match host {
                Some(host) => local_headers(&[("host", host)]),
                None => HeaderMap::new(),
            };
            let refused = admit_local_request(
                dir.path(),
                peer,
                &headers,
                &path.parse().unwrap(),
                path,
                None,
            )
            .unwrap_err();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{host:?}");
        }
        let mut twice = local_headers(&[("host", "127.0.0.1:61180")]);
        twice.append(HOST, "localhost:61180".parse().unwrap());
        let refused =
            admit_local_request(dir.path(), peer, &twice, &path.parse().unwrap(), path, None)
                .unwrap_err();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        // Four admissions: the refusals above took no quota.
        for host in ["localhost:61180", "LOCALHOST", "[::1]:61180", "127.9.9.9:1"] {
            let headers = local_headers(&[("host", host)]);
            assert!(
                admit_local_request(
                    dir.path(),
                    peer,
                    &headers,
                    &path.parse().unwrap(),
                    path,
                    None
                )
                .is_ok(),
                "{host}"
            );
        }
    }
}
