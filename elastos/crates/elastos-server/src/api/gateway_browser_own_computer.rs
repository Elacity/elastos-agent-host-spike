//! A page in Browser reaches public sites, not the services that listen on this
//! computer only. The one exception is a Wallet call of the Browser machine
//! itself: one HTTP request to Home's port and one of Browser's Wallet routes,
//! with the live key of the page whose stream it is.
//!
//! Private addresses, and names that lead to one, are refused where the address
//! is known: in the exit.

use super::*;
use anyhow::{ensure, Context};
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_HEAD_BYTES: usize = 16 * 1024;
/// A Wallet call carries at most a 256 KiB transaction instruction as hex text.
const MAX_BODY_BYTES: usize = 640 * 1024;
const REQUEST_LIMIT: Duration = Duration::from_secs(10);

/// Whether the target is the loopback of this computer, in any form.
pub(super) fn is_loopback(target: &str) -> anyhow::Result<bool> {
    let url = url::Url::parse(target)?;
    let host = url.host_str().context("Browser stream needs a host")?;
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") {
        return Ok(true);
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = ip.to_canonical();
        // The unspecified address leads to the loopback as well.
        return Ok(ip.is_loopback() || ip.is_unspecified());
    }
    // Resolvers read "127.1", "2130706433" and "0x7f.1" as addresses. Browser
    // itself always writes an address out in full, so no site is lost.
    let last = host.rsplit('.').next().unwrap_or_default();
    Ok(last.bytes().all(|byte| byte.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .is_some_and(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit())))
}

/// Reads the one Wallet request, and gives back exactly what may be sent on.
/// What the machine writes behind it is never read.
pub(super) async fn read_wallet_request(
    stream: &mut (impl AsyncRead + Unpin),
    target: &str,
    stream_path: &str,
) -> anyhow::Result<Vec<u8>> {
    let port = url::Url::parse(target)?
        .port()
        .filter(|_| target.starts_with("tcp://"))
        .context(REFUSED)?;
    tokio::time::timeout(REQUEST_LIMIT, async {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            ensure!(
                head.len() < MAX_HEAD_BYTES,
                "Browser Wallet request is too large"
            );
            head.push(stream.read_u8().await?);
        }
        let (mut request, length, key) = checked_wallet_head(&head)?;
        ensure!(
            is_browser_page_wallet_key(stream_path, port, &key).await,
            REFUSED
        );
        let start = request.len();
        request.resize(start + length, 0);
        stream.read_exact(&mut request[start..]).await?;
        Ok(request)
    })
    .await
    .context("Browser Wallet request took too long")?
}

const REFUSED: &str = "Browser reaches this computer only for its page's Wallet calls";

/// The head as it is sent on, the length of its body, and the key in it.
fn checked_wallet_head(
    head: &[u8],
) -> anyhow::Result<(Vec<u8>, usize, zeroize::Zeroizing<String>)> {
    let text = std::str::from_utf8(head).context(REFUSED)?;
    ensure!(
        !text
            .replace("\r\n", "")
            .bytes()
            .any(|byte| byte.is_ascii_control() && byte != b'\t'),
        REFUSED
    );
    let mut lines = text.trim_end_matches("\r\n").split("\r\n");
    let first = lines.next().context(REFUSED)?;
    let mut parts = first.split(' ');
    let (method, path, version) = (parts.next(), parts.next(), parts.next());
    let path = path.context(REFUSED)?;
    ensure!(
        parts.next().is_none()
            && matches!(method, Some("GET" | "POST"))
            && version == Some("HTTP/1.1")
            && is_browser_wallet_path(path.split('?').next().unwrap_or_default()),
        REFUSED
    );
    let mut sent = format!("{first}\r\n");
    let (mut keys, mut lengths) = (Vec::new(), Vec::new());
    for line in lines {
        let (name, value) = line.split_once(':').context(REFUSED)?;
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            REFUSED
        );
        match name.to_ascii_lowercase().as_str() {
            "transfer-encoding" | "upgrade" | "expect" | "te" | "trailer" => {
                anyhow::bail!(REFUSED)
            }
            // One request per stream: this side always says so.
            "connection" | "keep-alive" => continue,
            "content-length" => {
                let value = value.trim();
                ensure!(value.bytes().all(|b| b.is_ascii_digit()), REFUSED);
                lengths.push(value.parse::<usize>().context(REFUSED)?);
            }
            "x-elastos-home-token" => keys.push(zeroize::Zeroizing::new(value.trim().to_string())),
            _ => {}
        }
        sent.push_str(line);
        sent.push_str("\r\n");
    }
    ensure!(keys.len() == 1 && lengths.len() <= 1, REFUSED);
    let length = lengths.first().copied().unwrap_or(0);
    ensure!(method == Some("POST") || length == 0, REFUSED);
    ensure!(
        length <= MAX_BODY_BYTES,
        "Browser Wallet request is too large"
    );
    sent.push_str("connection: close\r\n\r\n");
    Ok((sent.into_bytes(), length, keys.remove(0)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn every_form_of_the_loopback_is_named() {
        for host in [
            "localhost",
            "LOCALHOST",
            "localhost.",
            "home.localhost",
            "127.0.0.1",
            "127.9.8.7",
            "0.0.0.0",
            "[::1]",
            "[::]",
            "[::ffff:127.0.0.1]",
            "127.1",
            "2130706433",
            "0x7f.1",
        ] {
            for port in [80, 443, 8090, 61180] {
                let target = format!("tcp://{host}:{port}");
                assert!(is_loopback(&target).unwrap(), "{target}");
            }
        }
        for host in [
            "ela.city",
            "example.com.",
            "93.184.216.34",
            "[2606:2800:220:1:248:1893:25c8:1946]",
            "0x.example",
            "localhost.example.com",
            "3.pool.example.org",
        ] {
            assert!(
                !is_loopback(&format!("tls://{host}:443")).unwrap(),
                "{host}"
            );
        }
    }

    /// A page with its key, as an open gives it to its machine.
    pub(in crate::api::gateway::gateway_browser) async fn page(
        home: &FsPath,
        name: &str,
        stream_path: &str,
    ) -> (BrowserLaunchReservation, String) {
        let reservation = reserve_browser_launch(
            home,
            &format!("person:local:{name}"),
            BrowserLaunchLifecycle {
                owner_launch_id: format!("launch:{name}"),
                browser_instance: None,
                url: "https://ela.city/".to_string(),
                exit_id: "local-runtime".to_string(),
                engine_route_provider: "browser-engine".to_string(),
                selected_engine_adapter: None,
                service_selection: None,
                profile_key_hash: None,
                vm_key_hash: None,
            },
        )
        .await
        .unwrap();
        let key = issue_browser_wallet_key(&reservation, "launch-token", stream_path, Some(8090))
            .await
            .unwrap();
        (reservation, key.to_string())
    }

    #[tokio::test]
    async fn one_wallet_request_goes_on_and_nothing_behind_it() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("page.sock").display().to_string();
        let (reservation, key) = page(home.path(), "one", &path).await;
        let sent = format!(
            "POST /api/apps/browser/wallet/read HTTP/1.1\r\nhost: localhost:8090\r\n\
             x-elastos-home-token: {key}\r\nconnection: keep-alive\r\ncontent-length: 2\r\n\r\n{{}}\
             GET /api/apps/browser/summary HTTP/1.1\r\n\r\n"
        );
        let mut stream = sent.as_bytes();
        let passed = read_wallet_request(&mut stream, "tcp://localhost:8090", &path)
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(passed).unwrap(),
            format!(
                "POST /api/apps/browser/wallet/read HTTP/1.1\r\nhost: localhost:8090\r\n\
                 x-elastos-home-token: {key}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}"
            )
        );
        assert!(
            stream.starts_with(b"GET "),
            "the second request was not read"
        );
        release_browser_launch(&reservation).await;
    }

    #[tokio::test]
    async fn everything_else_to_this_computer_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.sock").display().to_string();
        let other_path = dir.path().join("other.sock").display().to_string();
        let (reservation, key) = page(dir.path(), "one", &path).await;
        let (other_reservation, other_key) = page(dir.path(), "other", &other_path).await;
        let good = format!(
            "GET /api/apps/browser/wallet/bridge HTTP/1.1\r\nx-elastos-home-token: {key}\r\n"
        );
        let passes = async |head: String, target: &str, path: &str| {
            let head = format!("{head}\r\n");
            read_wallet_request(&mut head.as_bytes(), target, path)
                .await
                .is_ok()
        };
        let home = "tcp://localhost:8090";
        assert!(passes(good.clone(), home, &path).await);
        let status = good.replace(
            "bridge",
            "approvals/wallet-approval%3Aone?page_url=a%2Fb..c",
        );
        assert!(passes(status, home, &path).await);
        // Not Home's port, not plain HTTP, and not this page's stream or key.
        assert!(!passes(good.clone(), "tcp://localhost:61180", &path).await);
        assert!(!passes(good.clone(), "tls://localhost:8090", &path).await);
        assert!(!passes(good.clone(), home, &other_path).await);
        assert!(!passes(good.replace(&key, &other_key), home, &path).await);
        for bad in [
            good.replace("wallet/bridge", "summary"),
            good.replace("wallet/bridge", "wallet/../summary"),
            good.replace("wallet/bridge", "wallet/%2e%2E/summary"),
            good.replace("wallet/bridge", "wallet/%252e%252e/summary"),
            good.replace("GET ", "DELETE "),
            good.replace("GET /", "GET http://localhost/"),
            good.replace("HTTP/1.1", "HTTP/1.0"),
            good.replace(&key, "a-launch-token"),
            good.replace(&key, &format!("{BROWSER_WALLET_KEY_PREFIX}abc")),
            good.replace(&format!("x-elastos-home-token: {key}\r\n"), ""),
            format!("{good}x-elastos-home-token: {key}\r\n"),
            format!("{good}transfer-encoding: chunked\r\n"),
            format!("{good}upgrade: websocket\r\n"),
            format!("{good}content-length: 1\r\ncontent-length: 2\r\n"),
            format!("{good}content-length: +1\r\n"),
            format!("{good}content-length: 0\r\ncontent-length: 0\r\n"),
            format!("{good}content-length: 99999999\r\n"),
            format!("{good} folded: line\r\n"),
            format!("{good}x: a\nb: c\r\n"),
            format!("{good}x: {}\r\n", "a".repeat(MAX_HEAD_BYTES)),
        ] {
            assert!(!passes(bad.clone(), home, &path).await, "{bad:.200}");
        }
        // The key ends with the page.
        release_browser_launch(&reservation).await;
        assert!(!passes(good, home, &path).await);
        release_browser_launch(&other_reservation).await;
    }
}
