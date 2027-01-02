use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

const MAX_CLIENTS: usize = 256;
const SHORT_WINDOW: Duration = Duration::from_secs(60);
const CHALLENGE_WINDOW: Duration = Duration::from_secs(300);
const MAX_SHORT_BEGINS: usize = 4;
// Registration starts cover the challenge lifetime. Sign-in uses separate rate
// budgets; its stores enforce at most eight live pending items per peer.
const MAX_PENDING_STARTS: usize = 8;

#[derive(Clone, Copy)]
enum CeremonyKind {
    Registration,
    Authentication,
    WalletAuthentication,
    HomeUnlock,
}

impl CeremonyKind {
    fn from_path(path: &str) -> Option<Self> {
        match path {
            "/api/auth/passkey/register/begin"
            | "/api/auth/owner-recovery/begin"
            | "/api/auth/owner-recovery/complete" => Some(Self::Registration),
            "/api/auth/passkey/authenticate/begin" => Some(Self::Authentication),
            "/api/auth/wallet/signin/begin" => Some(Self::WalletAuthentication),
            // Each of these takes a passphrase that somebody may guess.
            "/api/auth/home/unlock"
            | "/api/auth/home/wrap-keys"
            | "/api/auth/home/change-passphrase"
            | "/api/auth/home/key-store/turn-on"
            | "/api/auth/home/key-store/turn-off"
            | "/api/auth/home/open-by-itself" => Some(Self::HomeUnlock),
            _ => None,
        }
    }

    fn limits(self) -> (usize, usize) {
        match self {
            Self::Registration | Self::HomeUnlock => (MAX_SHORT_BEGINS, MAX_PENDING_STARTS),
            Self::Authentication | Self::WalletAuthentication => (32, 64),
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Registration => 0,
            Self::Authentication => 1,
            Self::WalletAuthentication => 2,
            Self::HomeUnlock => 3,
        }
    }
}

#[derive(Default)]
struct BeginLimiter {
    clients: BTreeMap<(PathBuf, Option<IpAddr>), [VecDeque<Instant>; 4]>,
}

impl BeginLimiter {
    fn admit(
        &mut self,
        root: &Path,
        peer: Option<IpAddr>,
        kind: CeremonyKind,
        now: Instant,
    ) -> Result<(), Duration> {
        self.clients.retain(|_, starts| {
            for window in starts.iter_mut() {
                while window
                    .front()
                    .is_some_and(|start| now.saturating_duration_since(*start) >= CHALLENGE_WINDOW)
                {
                    window.pop_front();
                }
            }
            starts.iter().any(|window| !window.is_empty())
        });
        let network = match kind {
            CeremonyKind::HomeUnlock => None,
            _ => elastos_identity::webauthn::signin_peer_network(peer),
        };
        let key = (root.to_path_buf(), network);
        // Verified owners share one slot per Home, independent of peer capacity.
        if !matches!(kind, CeremonyKind::HomeUnlock)
            && !self.clients.contains_key(&key)
            && !key.1.is_some_and(|peer| peer.is_loopback())
            && self.clients.len() >= MAX_CLIENTS
        {
            // An entry leaves the table when its last start expires in every pool.
            let retry = self
                .clients
                .values()
                .filter_map(|starts| starts.iter().flat_map(|window| window.back()).max())
                .map(|last| CHALLENGE_WINDOW.saturating_sub(now.saturating_duration_since(*last)))
                .min()
                .expect("a full caller table has retained starts");
            return Err(retry);
        }
        let window = &mut self.clients.entry(key).or_default()[kind.index()];
        let mut retry = Duration::ZERO;
        let (short_begins, long_begins) = kind.limits();
        if window.len() >= long_begins {
            let start = window[window.len() - long_begins];
            retry = CHALLENGE_WINDOW.saturating_sub(now.saturating_duration_since(start));
        }
        if let Some(start) = window.iter().rev().nth(short_begins - 1) {
            retry = retry.max(SHORT_WINDOW.saturating_sub(now.saturating_duration_since(*start)));
        }
        if !retry.is_zero() {
            return Err(retry);
        }
        window.push_back(now);
        Ok(())
    }
}

fn begin_limit_response(kind: CeremonyKind, retry: Duration) -> Response {
    // A fractional second still needs one complete second before retrying.
    let seconds = retry.as_secs() + u64::from(retry.subsec_nanos() != 0);
    let action = match kind {
        CeremonyKind::Registration => "passkey sign-up",
        CeremonyKind::Authentication => "passkey sign-in",
        CeremonyKind::WalletAuthentication => "wallet sign-in",
        CeremonyKind::HomeUnlock => say!("server.home_unlock"),
    };
    (
        StatusCode::TOO_MANY_REQUESTS,
        [("retry-after", seconds.to_string())],
        format!(
            say!("server.too_many_action_attempts_try_again_in_seconds"),
            action = action,
            seconds = seconds
        ),
    )
        .into_response()
}

/// Gateway calls this after Host/origin validation and before body extraction.
/// Home owns the unlock and wrap quota. Other ceremonies use the socket peer.
pub(in crate::api) fn admit_passkey_begin(
    data_dir: &Path,
    peer: Option<SocketAddr>,
    path: &str,
) -> Result<(), Box<Response>> {
    let Some(kind) = CeremonyKind::from_path(path) else {
        return Ok(());
    };
    static LIMITER: OnceLock<Mutex<BeginLimiter>> = OnceLock::new();
    let Ok(mut limiter) = LIMITER
        .get_or_init(|| Mutex::new(BeginLimiter::default()))
        .lock()
    else {
        return Err(Box::new(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                say!("server.passkey_setup_is_unavailable_try_again_later"),
            )
                .into_response(),
        ));
    };
    match limiter.admit(data_dir, peer.map(|peer| peer.ip()), kind, Instant::now()) {
        Ok(()) => Ok(()),
        Err(retry) => Err(Box::new(begin_limit_response(kind, retry))),
    }
}

/// The caller that the sign-in limits count. Behind the proxy that the operator
/// named in `gateway_trusted_proxy` this is the last address in
/// X-Forwarded-For, the one that proxy added. Any other request counts for its
/// connection, so this computer keeps a limit of its own. Only the limits use
/// this address. It never makes a caller a local one.
pub(in crate::api) fn signin_source(
    data_dir: &Path,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
) -> Option<SocketAddr> {
    let mut source = peer?;
    let proxied = || {
        let last = headers.get_all("x-forwarded-for").iter().next_back()?;
        let ip = super::parse_forwarded_ip(last.to_str().ok()?.rsplit(',').next()?.trim())?;
        let config = crate::config_file::read(data_dir).ok()?;
        let proxy: IpAddr = config
            .get("gateway_trusted_proxy")?
            .as_str()?
            .parse()
            .ok()?;
        let peer = source.ip().to_canonical();
        let named = proxy.to_canonical() == peer || proxy.is_loopback() && peer.is_loopback();
        (named && !ip.to_canonical().is_loopback()).then_some(ip)
    };
    if let Some(ip) = proxied() {
        source.set_ip(ip);
    }
    Some(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_proxy_says_whose_attempt_it_is() {
        let home = tempfile::tempdir().unwrap();
        let source = |peer: &str, forwarded: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in forwarded {
                headers.append("x-forwarded-for", value.parse().unwrap());
            }
            let peer = SocketAddr::new(peer.parse().unwrap(), 4242);
            let source = signin_source(home.path(), &headers, Some(peer)).unwrap();
            source.ip().to_string()
        };
        let visitor = ["203.0.113.8, 198.51.100.7"];
        assert_eq!(source("127.0.0.1", &visitor), "127.0.0.1", "nothing named");
        let name = |proxy: &str| {
            let config = format!("gateway_trusted_proxy = \"{proxy}\"\n");
            std::fs::write(home.path().join("config.toml"), config).unwrap();
        };
        name("127.0.0.1");
        assert_eq!(source("127.0.0.1", &visitor), "198.51.100.7");
        assert_eq!(source("::1", &visitor), "198.51.100.7");
        assert_eq!(
            source("127.0.0.1", &["203.0.113.8", "2001:db8::7"]),
            "2001:db8::7",
            "the last of several headers"
        );
        // No address of a visitor: the attempt counts for its connection.
        for unusable in [&[][..], &["198.51.100.7, unknown"], &["127.0.0.1"]] {
            assert_eq!(source("127.0.0.1", unusable), "127.0.0.1", "{unusable:?}");
        }
        assert_eq!(source("192.0.2.9", &visitor), "192.0.2.9", "another sender");
        name("192.0.2.9");
        assert_eq!(source("192.0.2.9", &visitor), "198.51.100.7");
        assert_eq!(source("127.0.0.1", &visitor), "127.0.0.1");
        name("not an address");
        assert_eq!(source("127.0.0.1", &visitor), "127.0.0.1");
        assert!(signin_source(home.path(), &HeaderMap::new(), None).is_none());
    }

    #[test]
    fn full_signin_table_preserves_the_shared_home_unlock_budget() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home");
        let now = Instant::now();
        for client in 0..MAX_CLIENTS {
            let peer = Some(IpAddr::V4((0xc000_0200 + client as u32).into()));
            limiter
                .admit(root, peer, CeremonyKind::Authentication, now)
                .unwrap();
        }
        let remote = Some([198, 51, 100, 1].into());
        let local = Some([127, 0, 0, 1].into());
        assert_eq!(
            limiter.admit(root, remote, CeremonyKind::Authentication, now),
            Err(CHALLENGE_WINDOW)
        );
        let unlock = CeremonyKind::from_path("/api/auth/home/unlock").unwrap();
        let wrap = CeremonyKind::from_path("/api/auth/home/wrap-keys").unwrap();
        limiter.admit(root, local, unlock, now).unwrap();
        for _ in 1..MAX_SHORT_BEGINS {
            limiter.admit(root, remote, wrap, now).unwrap();
        }
        assert_eq!(limiter.admit(root, local, wrap, now), Err(SHORT_WINDOW));
        assert_eq!(limiter.admit(root, remote, unlock, now), Err(SHORT_WINDOW));
    }

    #[test]
    fn unlock_and_wrap_share_one_budget_per_home_across_peers() {
        let mut limiter = BeginLimiter::default();
        let now = Instant::now();
        let root = Path::new("home");
        let unlock = CeremonyKind::from_path("/api/auth/home/unlock").unwrap();
        let wrap = CeremonyKind::from_path("/api/auth/home/wrap-keys").unwrap();
        for host in 1..=4 {
            limiter
                .admit(root, Some([192, 0, 2, host].into()), unlock, now)
                .unwrap();
        }
        let peer = Some([198, 51, 100, 1].into());
        assert_eq!(limiter.admit(root, peer, wrap, now), Err(SHORT_WINDOW));
        assert_eq!(limiter.admit(root, None, unlock, now), Err(SHORT_WINDOW));
        limiter
            .admit(Path::new("other"), peer, unlock, now)
            .unwrap();
        limiter
            .admit(root, peer, unlock, now + SHORT_WINDOW)
            .unwrap();
    }

    #[test]
    fn ten_wallet_retries_leave_passkey_recovery_available() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("round7");
        let now = Instant::now();
        let wallet = CeremonyKind::from_path("/api/auth/wallet/signin/begin").unwrap();
        let passkey = CeremonyKind::from_path("/api/auth/passkey/authenticate/begin").unwrap();
        for cycle in 0..10 {
            assert!(
                limiter.admit(root, None, wallet, now).is_ok(),
                "wallet retry {cycle}"
            );
        }
        for cycle in 0..10 {
            assert!(
                limiter.admit(root, None, passkey, now).is_ok(),
                "passkey retry {cycle}"
            );
        }
    }

    #[test]
    fn exhausted_wallet_budget_keeps_a_separate_passkey_budget() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("round7");
        let now = Instant::now();
        let wallet = CeremonyKind::from_path("/api/auth/wallet/signin/begin").unwrap();
        let passkey = CeremonyKind::from_path("/api/auth/passkey/authenticate/begin").unwrap();
        let mut admitted = 0;
        while limiter.admit(root, None, wallet, now).is_ok() {
            admitted += 1;
            assert!(admitted <= 64, "wallet starts remain bounded");
        }
        assert!(
            limiter.admit(root, None, passkey, now).is_ok(),
            "wallet abuse leaves passkey recovery available"
        );
    }

    #[test]
    fn signin_budgets_remain_bounded_over_both_windows() {
        for path in [
            "/api/auth/wallet/signin/begin",
            "/api/auth/passkey/authenticate/begin",
        ] {
            let kind = CeremonyKind::from_path(path).unwrap();
            let mut limiter = BeginLimiter::default();
            let root = Path::new("round7");
            let now = Instant::now();
            for offset in [Duration::ZERO, SHORT_WINDOW] {
                for _ in 0..32 {
                    assert!(limiter.admit(root, None, kind, now + offset).is_ok());
                }
                assert!(limiter.admit(root, None, kind, now + offset).is_err());
            }
            assert_eq!(
                limiter.admit(root, None, kind, now + SHORT_WINDOW * 2),
                Err(Duration::from_secs(180))
            );
            assert!(limiter
                .admit(root, None, kind, now + CHALLENGE_WINDOW)
                .is_ok());
        }
    }

    #[test]
    fn begin_quota_is_separate_for_each_peer_kind_and_home() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home-a");
        let attacker = Some("192.0.2.1".parse().unwrap());
        let guest = Some("192.0.2.2".parse().unwrap());
        let now = Instant::now();
        for _ in 0..32 {
            assert!(limiter
                .admit(root, attacker, CeremonyKind::WalletAuthentication, now)
                .is_ok());
            assert!(limiter
                .admit(root, attacker, CeremonyKind::Authentication, now)
                .is_ok());
        }
        assert_eq!(
            limiter.admit(root, attacker, CeremonyKind::WalletAuthentication, now),
            Err(SHORT_WINDOW)
        );
        assert!(limiter
            .admit(root, attacker, CeremonyKind::Authentication, now)
            .is_err());
        assert!(limiter
            .admit(root, guest, CeremonyKind::Registration, now)
            .is_ok());
        assert!(limiter
            .admit(root, guest, CeremonyKind::Authentication, now)
            .is_ok());
        assert!(limiter
            .admit(
                Path::new("home-b"),
                attacker,
                CeremonyKind::Registration,
                now
            )
            .is_ok());
        // IPv4-mapped IPv6 shares the IPv4 quota.
        assert!(limiter
            .admit(
                root,
                Some("::ffff:192.0.2.1".parse().unwrap()),
                CeremonyKind::WalletAuthentication,
                now
            )
            .is_err());
    }

    #[test]
    fn pending_start_budget_recovers_only_after_challenge_expiry() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home");
        let now = Instant::now();
        for step in [Duration::ZERO, SHORT_WINDOW] {
            for _ in 0..MAX_SHORT_BEGINS {
                assert!(limiter
                    .admit(root, None, CeremonyKind::Registration, now + step)
                    .is_ok());
            }
        }
        assert_eq!(
            limiter.admit(
                root,
                None,
                CeremonyKind::Registration,
                now + SHORT_WINDOW * 2
            ),
            Err(Duration::from_secs(180))
        );
        assert_eq!(
            limiter.admit(
                root,
                None,
                CeremonyKind::Registration,
                now + CHALLENGE_WINDOW - Duration::from_millis(500)
            ),
            Err(Duration::from_millis(500))
        );
        assert!(limiter
            .admit(
                root,
                None,
                CeremonyKind::Registration,
                now + CHALLENGE_WINDOW
            )
            .is_ok());
        assert_eq!(limiter.clients.len(), 1);
    }

    #[test]
    fn caller_table_is_bounded_and_keeps_existing_guest_quota() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home");
        let now = Instant::now();
        for client in 0..MAX_CLIENTS {
            let peer = Some(IpAddr::V4(std::net::Ipv4Addr::from(
                0xc000_0200u32 + client as u32,
            )));
            assert!(limiter
                .admit(root, peer, CeremonyKind::Registration, now)
                .is_ok());
        }
        assert_eq!(
            limiter.admit(
                root,
                Some("198.51.100.1".parse().unwrap()),
                CeremonyKind::Registration,
                now
            ),
            Err(CHALLENGE_WINDOW)
        );
        assert_eq!(limiter.clients.len(), MAX_CLIENTS);
        assert!(limiter
            .admit(
                root,
                Some("192.0.2.0".parse().unwrap()),
                CeremonyKind::Authentication,
                now
            )
            .is_ok());
        // Renew each entry's other pool: the older registration start alone
        // cannot predict when a caller-table slot becomes available.
        for client in 0..MAX_CLIENTS {
            let peer = Some(IpAddr::V4(std::net::Ipv4Addr::from(
                0xc000_0200u32 + client as u32,
            )));
            assert!(limiter
                .admit(root, peer, CeremonyKind::Authentication, now + SHORT_WINDOW,)
                .is_ok());
        }
        assert_eq!(
            limiter.admit(
                root,
                Some("198.51.100.1".parse().unwrap()),
                CeremonyKind::Registration,
                now + CHALLENGE_WINDOW,
            ),
            Err(SHORT_WINDOW)
        );
        assert!(limiter
            .admit(
                root,
                Some("198.51.100.1".parse().unwrap()),
                CeremonyKind::Registration,
                now + CHALLENGE_WINDOW + SHORT_WINDOW
            )
            .is_ok());
        assert_eq!(limiter.clients.len(), 1);
    }

    #[test]
    fn retry_waits_until_both_rate_windows_allow_a_start() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home");
        let now = Instant::now();
        for offset in [0, 10, 20, 30, 60, 70, 80, 90] {
            assert!(limiter
                .admit(
                    root,
                    None,
                    CeremonyKind::Registration,
                    now + Duration::from_secs(offset),
                )
                .is_ok());
        }
        // The one-minute window opens at 120 s, but the eighth-start pool
        // remains full until the oldest challenge expires at 300 s.
        assert_eq!(
            limiter.admit(
                root,
                None,
                CeremonyKind::Registration,
                now + Duration::from_secs(100),
            ),
            Err(Duration::from_secs(200))
        );
        assert!(limiter
            .admit(
                root,
                None,
                CeremonyKind::Registration,
                now + CHALLENGE_WINDOW,
            )
            .is_ok());
        assert_eq!(
            limiter.admit(
                root,
                None,
                CeremonyKind::Registration,
                now + CHALLENGE_WINDOW,
            ),
            Err(Duration::from_secs(10))
        );
    }

    #[tokio::test]
    async fn retry_response_names_the_action_and_rounds_up_partial_seconds() {
        use axum::body::to_bytes;

        for (kind, action) in [
            (CeremonyKind::Registration, "passkey sign-up"),
            (CeremonyKind::Authentication, "passkey sign-in"),
            (CeremonyKind::WalletAuthentication, "wallet sign-in"),
            (CeremonyKind::HomeUnlock, "Home unlock"),
        ] {
            let response = begin_limit_response(kind, Duration::from_millis(180_500));
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(response.headers()["retry-after"], "181");
            let body = to_bytes(response.into_body(), 1024).await.unwrap();
            assert_eq!(
                std::str::from_utf8(&body).unwrap(),
                format!("Too many {action} attempts. Try again in 181 seconds.")
            );
        }
    }

    #[test]
    fn ipv6_network_and_loopback_reservation_bound_the_caller_table() {
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home");
        let now = Instant::now();
        for index in 1..=32 {
            assert!(limiter
                .admit(
                    root,
                    Some(format!("2001:db8:1::{index:x}").parse().unwrap()),
                    CeremonyKind::Authentication,
                    now
                )
                .is_ok());
        }
        assert!(limiter
            .admit(
                root,
                Some("2001:db8:1::ffff".parse().unwrap()),
                CeremonyKind::Authentication,
                now
            )
            .is_err());
        for client in 0..MAX_CLIENTS - 1 {
            assert!(limiter
                .admit(
                    root,
                    Some(IpAddr::V4(std::net::Ipv4Addr::from(
                        0xc000_0200u32 + client as u32
                    ))),
                    CeremonyKind::Authentication,
                    now
                )
                .is_ok());
        }
        assert!(limiter
            .admit(
                root,
                Some("127.0.0.1".parse().unwrap()),
                CeremonyKind::Authentication,
                now
            )
            .is_ok());
    }

    #[test]
    fn completions_have_no_begin_quota() {
        for path in [
            "/api/auth/passkey/register/complete",
            "/api/auth/passkey/authenticate/complete",
        ] {
            assert!(admit_passkey_begin(Path::new("home"), None, path).is_ok());
        }
    }

    #[test]
    fn home_unlock_uses_its_own_begin_quota() {
        let kind = CeremonyKind::from_path("/api/auth/home/unlock").unwrap();
        let mut limiter = BeginLimiter::default();
        let root = Path::new("home-unlock");
        let now = Instant::now();
        for _ in 0..MAX_SHORT_BEGINS {
            assert!(limiter.admit(root, None, kind, now).is_ok());
        }
        assert!(limiter.admit(root, None, kind, now).is_err());
        assert!(limiter
            .admit(root, None, CeremonyKind::Authentication, now)
            .is_ok());
    }
}
