use std::net::IpAddr;

use anyhow::{anyhow, Result};
use url::{Host, Url};

fn scheme_allowed(scheme: &str) -> bool {
    matches!(scheme, "http" | "https")
}

fn host_is_loopback(host: Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(addr) => IpAddr::V4(addr).is_loopback(),
        Host::Ipv6(addr) => IpAddr::V6(addr).is_loopback(),
    }
}

pub fn validate_loopback_http_url(raw: &str) -> Result<Url> {
    let parsed = Url::parse(raw).map_err(|e| anyhow!("invalid HTTP URL '{}': {}", raw, e))?;

    if !scheme_allowed(parsed.scheme()) {
        anyhow::bail!(
            "unsupported HTTP transport scheme '{}' for '{}'; only http:// or https:// are allowed",
            parsed.scheme(),
            raw
        );
    }

    let host = parsed
        .host()
        .ok_or_else(|| anyhow!("HTTP URL '{}' is missing a host", raw))?;
    if !host_is_loopback(host) {
        anyhow::bail!("non-loopback HTTP URL not allowed: {}", raw);
    }

    Ok(parsed)
}

#[derive(Debug, Clone)]
pub struct LoopbackHttpBaseUrl(Url);

impl LoopbackHttpBaseUrl {
    pub fn parse(raw: &str) -> Result<Self> {
        let mut parsed = validate_loopback_http_url(raw)?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            anyhow::bail!(
                "loopback HTTP base URL must not include query or fragment: {}",
                raw
            );
        }
        if !matches!(parsed.path(), "" | "/") {
            anyhow::bail!("loopback HTTP base URL must not include a path: {}", raw);
        }
        parsed.set_path("/");
        Ok(Self(parsed))
    }

    pub fn join(&self, relative: &str) -> Result<Url> {
        // A join argument is a path on this origin. `Url::join` treats a
        // scheme, a `//` prefix, or a host override as a new destination, so
        // those forms never reach the parser. Deleting this check fails
        // `loopback_join_refuses_off_origin_arguments`.
        if relative.bytes().any(|byte| byte.is_ascii_control()) {
            anyhow::bail!("loopback HTTP relative path contains a control character");
        }
        if relative.starts_with(|ch: char| ch.is_whitespace())
            || relative.ends_with(|ch: char| ch.is_whitespace())
        {
            anyhow::bail!("loopback HTTP relative path has leading or trailing whitespace");
        }
        if relative.contains('\\') {
            anyhow::bail!("loopback HTTP relative path contains a backslash");
        }
        if relative.starts_with("//") {
            anyhow::bail!("loopback HTTP relative path must not start with //");
        }
        let before_query = relative.split(['?', '#']).next().unwrap_or(relative);
        if before_query.contains(':') {
            anyhow::bail!("loopback HTTP relative path must not contain a scheme or host");
        }
        let joined = self
            .0
            .join(relative.trim_start_matches('/'))
            .map_err(|e| anyhow!("invalid loopback HTTP relative path '{}': {}", relative, e))?;
        if joined.scheme() != self.0.scheme()
            || joined.host() != self.0.host()
            || joined.port_or_known_default() != self.0.port_or_known_default()
        {
            anyhow::bail!(
                "loopback HTTP join left the validated origin: {}",
                joined.as_str()
            );
        }
        validate_loopback_http_url(joined.as_str())?;
        Ok(joined)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Loopback HTTP client whose origin is fixed at construction.
///
/// Callers name a relative path. The inner `reqwest::Client` never leaves
/// this type, redirects and proxies are refused, and every request URL is
/// produced by `LoopbackHttpBaseUrl::join`. Request construction and
/// submission stay on [`LoopbackHttpRequest`].
pub struct LoopbackHttpClient {
    base: LoopbackHttpBaseUrl,
    client: reqwest::Client,
}

/// A request that can add headers or a JSON body and then send. The inner
/// client stays inside this type.
pub struct LoopbackHttpRequest {
    inner: reqwest::RequestBuilder,
}

impl LoopbackHttpClient {
    pub fn new(api_url: &str) -> Result<Self> {
        let base = LoopbackHttpBaseUrl::parse(api_url)?;
        // Redirects stay off so a 3xx from the loopback origin cannot send
        // the next hop to another host. Deleting `Policy::none` fails
        // `loopback_http_client_does_not_follow_redirects`.
        // Proxies stay off so an environment proxy cannot divert the
        // loopback hop. Deleting `no_proxy` fails
        // `loopback_http_client_ignores_environment_proxy`.
        let client = crate::tls_provider::reqwest_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self { base, client })
    }

    pub fn get(&self, relative: &str) -> Result<LoopbackHttpRequest> {
        Ok(LoopbackHttpRequest {
            inner: self.client.get(self.base.join(relative)?),
        })
    }

    pub fn post(&self, relative: &str) -> Result<LoopbackHttpRequest> {
        Ok(LoopbackHttpRequest {
            inner: self.client.post(self.base.join(relative)?),
        })
    }
}

impl LoopbackHttpRequest {
    pub fn header(mut self, key: &str, value: impl AsRef<str>) -> Self {
        self.inner = self.inner.header(key, value.as_ref());
        self
    }

    pub fn json<T: serde::Serialize + ?Sized>(mut self, body: &T) -> Self {
        self.inner = self.inner.json(body);
        self
    }

    pub async fn send(self) -> reqwest::Result<reqwest::Response> {
        self.inner.send().await
    }
}

#[cfg(test)]
mod tests {
    use super::{validate_loopback_http_url, LoopbackHttpBaseUrl, LoopbackHttpClient};

    #[test]
    fn accepts_localhost() {
        assert!(validate_loopback_http_url("http://localhost:3000").is_ok());
    }

    #[test]
    fn accepts_loopback_ipv4() {
        assert!(validate_loopback_http_url("http://127.0.0.1:3000").is_ok());
    }

    #[test]
    fn accepts_loopback_ipv6() {
        assert!(validate_loopback_http_url("http://[::1]:3000").is_ok());
    }

    #[test]
    fn rejects_non_loopback_host() {
        let err = validate_loopback_http_url("https://example.com").unwrap_err();
        assert!(err
            .to_string()
            .contains("non-loopback HTTP URL not allowed"));
    }

    #[test]
    fn rejects_non_http_scheme() {
        let err = validate_loopback_http_url("unix:///tmp/elastos.sock").unwrap_err();
        assert!(err
            .to_string()
            .contains("unsupported HTTP transport scheme"));
    }

    #[test]
    fn base_url_accepts_root_only() {
        let base = LoopbackHttpBaseUrl::parse("http://127.0.0.1:3000").unwrap();
        assert_eq!(base.as_str(), "http://127.0.0.1:3000/");
        assert_eq!(
            base.join("/api/health").unwrap().as_str(),
            "http://127.0.0.1:3000/api/health"
        );
    }

    #[test]
    fn base_url_rejects_path_query_and_fragment() {
        assert!(LoopbackHttpBaseUrl::parse("http://127.0.0.1:3000/api").is_err());
        assert!(LoopbackHttpBaseUrl::parse("http://127.0.0.1:3000/?q=1").is_err());
        assert!(LoopbackHttpBaseUrl::parse("http://127.0.0.1:3000/#frag").is_err());
    }

    /// Failing-first: `loopback_join_refuses_off_origin_arguments`.
    #[test]
    fn loopback_join_refuses_off_origin_arguments() {
        let base = LoopbackHttpBaseUrl::parse("http://127.0.0.1:3000").unwrap();
        for arg in [
            "http://evil.invalid/x",
            "/http://evil.invalid/x",
            "HTTP://evil.invalid/x",
            "//evil.invalid/x",
            "/\t//evil.invalid/x",
            " http://evil.invalid/x",
            "\\\\evil.invalid/x",
            "/\\evil.invalid/x",
            "http://127.0.0.1:4000/x",
            "https://127.0.0.1:3000/x",
        ] {
            assert!(
                base.join(arg).is_err(),
                "join({arg:?}) must refuse an off-origin destination"
            );
        }
    }

    /// Failing-first: `loopback_join_keeps_relative_paths_on_the_origin`.
    #[test]
    fn loopback_join_keeps_relative_paths_on_the_origin() {
        let base = LoopbackHttpBaseUrl::parse("http://127.0.0.1:3000").unwrap();
        for arg in [
            "/api/provider/peer/list_peers",
            "/api/capability/request",
            "",
            "/",
            "/api/capability/request/abc?x=1",
        ] {
            let joined = base
                .join(arg)
                .unwrap_or_else(|err| panic!("join({arg:?}) must stay on loopback: {err}"));
            assert_eq!(joined.scheme(), "http", "{arg:?}");
            assert_eq!(joined.host_str(), Some("127.0.0.1"), "{arg:?}");
            assert_eq!(joined.port_or_known_default(), Some(3000), "{arg:?}");
        }
    }

    /// Failing-first: `loopback_http_client_does_not_follow_redirects`.
    /// The target listener accepts while the request is in flight, and the
    /// whole send is bounded at 2 seconds, so deleting `Policy::none` fails
    /// this assertion instead of hanging.
    #[tokio::test]
    async fn loopback_http_client_does_not_follow_redirects() {
        let target = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind redirect target");
        let target_addr = target.local_addr().expect("target addr");
        let target_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits = target_hits.clone();
        let target_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = target.accept().await else {
                    break;
                };
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = vec![0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let response = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes()).await;
            }
        });

        let origin = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind origin");
        let origin_addr = origin.local_addr().expect("origin addr");
        let location = format!("http://{target_addr}/hit");
        let origin_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = origin.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes()).await;
            }
        });

        let client = LoopbackHttpClient::new(&format!("http://{origin_addr}")).expect("client");
        // One timeout bounds the whole request. A followed redirect must
        // not wait on the target after this 2 second deadline.
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.get("/redirect").expect("relative get").send(),
        )
        .await
        .expect("redirect request hung")
        .expect("send");
        assert_eq!(response.status().as_u16(), 302);
        assert_eq!(
            target_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "redirect target must receive zero hits"
        );
        origin_task.abort();
        target_task.abort();
    }

    /// Failing-first: `loopback_http_client_ignores_environment_proxy`.
    /// The inner deadline is the 2 second request timeout. This test holds
    /// `PROXY_ENV` for the whole run so another test cannot observe the
    /// planted proxy variables.
    #[tokio::test]
    async fn loopback_http_client_ignores_environment_proxy() {
        static PROXY_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        // One lock covers the planted proxy environment for the whole
        // request. The inner deadline is the 2 second request timeout.
        let _guard = PROXY_ENV.lock().await;
        let saved = [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ]
        .map(|key| (key, std::env::var(key).ok()));
        struct RestoreEnv([(&'static str, Option<String>); 8]);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                for (key, value) in &self.0 {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let _restore = RestoreEnv(saved);

        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind proxy");
        let proxy_addr = proxy.local_addr().expect("proxy addr");
        let proxy_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits = proxy_hits.clone();
        let proxy_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = proxy.accept().await else {
                    break;
                };
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = vec![0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let response = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes()).await;
            }
        });

        let origin = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind origin");
        let origin_addr = origin.local_addr().expect("origin addr");
        let origin_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let origin_count = origin_hits.clone();
        let origin_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = origin.accept().await else {
                    break;
                };
                origin_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = vec![0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let response =
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes()).await;
            }
        });

        let proxy_url = format!("http://{proxy_addr}");
        for key in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            std::env::set_var(key, &proxy_url);
        }
        std::env::remove_var("NO_PROXY");
        std::env::remove_var("no_proxy");

        let client = LoopbackHttpClient::new(&format!("http://{origin_addr}")).expect("client");
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.get("/health").expect("relative get").send(),
        )
        .await
        .expect("proxied request hung")
        .expect("send");
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            origin_hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "loopback origin must receive the request"
        );
        assert_eq!(
            proxy_hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "environment proxy must receive zero hits"
        );

        origin_task.abort();
        proxy_task.abort();
    }

    /// Failing-first: `loopback_http_request_sends_without_exposing_the_client`.
    #[tokio::test]
    async fn loopback_http_request_sends_without_exposing_the_client() {
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind origin");
        let origin_addr = origin.local_addr().expect("origin addr");
        let origin_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = origin.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let response =
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, response.as_bytes()).await;
            }
        });
        let client = LoopbackHttpClient::new(&format!("http://{origin_addr}")).expect("client");
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client
                .get("/health")
                .expect("relative get")
                .header("X-Test", "1")
                .send(),
        )
        .await
        .expect("request hung")
        .expect("send");
        assert_eq!(response.status().as_u16(), 200);
        origin_task.abort();
    }
}
