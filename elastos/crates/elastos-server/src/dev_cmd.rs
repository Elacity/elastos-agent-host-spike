//! Local app folder preview command (`elastos dev <folder>`).

use std::fs;
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::header::{HOST, ORIGIN, REFERER};
use axum::http::{HeaderMap, HeaderName, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use elastos_common::{CapsuleManifest, CapsuleRole};
use elastos_server::dev_loader::{self, EmbeddedLoaderReceipt};

// Inner HTTP drain (1s) < main's 2s process-group grace so Ctrl-C exits cleanly before SIGKILL.
const SHUTDOWN_DRAIN: Duration = Duration::from_secs(1);
const WORKER_REFUSAL: &str =
    "Isolated worker preview is not available yet; app code does not run inside this process.";
const NON_LOCAL_REFUSAL: &str = "Preview only accepts requests from this machine.";
const PROXY_HDRS: &str =
    "forwarded x-forwarded-for x-forwarded-host x-forwarded-proto x-real-ip via";

#[derive(Clone, Copy)]
struct LocalGuard(u16);

pub async fn run_dev(dir: PathBuf, port: Option<u16>, no_open: bool) -> anyhow::Result<()> {
    let app_name = validate_app_folder(&dir)?;
    let receipt = dev_loader::verify_embedded_loader().map_err(anyhow::Error::msg)?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or(0)))
        .await
        .map_err(|e| anyhow::anyhow!("Cannot listen on local address: {e}"))?;
    let addr = listener.local_addr()?;
    anyhow::ensure!(
        addr.ip().is_loopback() && addr.port() != 0,
        "Local address required."
    );
    let shutdown = elastos_server::api::server::host_stop_signal()?;
    let (url, conns) = (format!("http://{addr}/"), axum_server::Handle::new());
    let svc =
        build_dev_router(receipt, addr.port()).into_make_service_with_connect_info::<SocketAddr>();
    let server = axum_server::Server::<SocketAddr>::from_listener(listener)
        .handle(conns.clone())
        .serve(svc);
    tokio::pin!(server);
    println!("Previewing '{app_name}' on this machine at {url}\n{WORKER_REFUSAL}\nPress Ctrl-C.");
    let _ = std::io::stdout().flush();
    if !no_open {
        crate::open_browser(&url);
    }
    let res = tokio::select! {
        r = &mut server => r,
        _ = shutdown => {
            conns.graceful_shutdown(Some(SHUTDOWN_DRAIN));
            (&mut server).await
        }
    };
    conns.shutdown();
    while conns.connection_count() != 0 {
        tokio::task::yield_now().await;
    }
    res?;
    println!("Preview stopped.");
    let _ = std::io::stdout().flush();
    Ok(())
}

fn build_dev_router(receipt: EmbeddedLoaderReceipt, port: u16) -> Router {
    let mw = axum::middleware::from_fn_with_state(LocalGuard(port), require_local_request);
    let no_w = || async { plain(StatusCode::NOT_IMPLEMENTED, WORKER_REFUSAL) };
    dev_loader::dev_loader_router(receipt)
        .route("/api/dev", any(no_w))
        .route("/api/dev/*path", any(no_w))
        .layer(mw)
}

fn plain(status: StatusCode, body: &'static str) -> Response {
    let ct = ("content-type", "text/plain; charset=utf-8");
    let cc = ("cache-control", "no-store");
    (
        status,
        [ct, cc, ("x-content-type-options", "nosniff")],
        body,
    )
        .into_response()
}

fn is_local_url(raw: &str, port: u16, allow_path: bool) -> bool {
    url::Url::parse(raw).is_ok_and(|u| {
        let extra = !matches!(u.path(), "" | "/") || u.query().is_some() || u.fragment().is_some();
        let lo = match u.host() {
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        let ok = u.scheme() == "http" && u.username().is_empty() && u.password().is_none();
        ok && (allow_path || !extra) && lo && u.port_or_known_default() == Some(port)
    })
}

fn one_hdr<'a>(h: &'a HeaderMap, name: &HeaderName) -> Result<Option<&'a str>, ()> {
    let mut vals = h.get_all(name).iter();
    match (vals.next(), vals.next()) {
        (None, _) => Ok(None),
        (Some(v), None) => v.to_str().map(Some).map_err(|_| ()),
        _ => Err(()),
    }
}

async fn require_local_request(
    State(LocalGuard(port)): State<LocalGuard>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|i| i.0.ip().is_loopback());
    let h = req.headers();
    let proxy = PROXY_HDRS.split_whitespace().any(|k| h.contains_key(k));
    let bad = |b: u8| b.is_ascii_whitespace() || b.is_ascii_control() || b"/\\?#@%".contains(&b);
    let host = one_hdr(h, &HOST).ok().flatten().is_some_and(|v| {
        let safe = !v.is_empty() && !v.ends_with(':') && !v.bytes().any(bad);
        safe && is_local_url(&format!("http://{v}/"), port, false)
    });
    let url_ok = |k, p| one_hdr(h, k).is_ok_and(|o| o.is_none_or(|v| is_local_url(v, port, p)));
    let sfs = HeaderName::from_static("sec-fetch-site");
    let fetch = matches!(one_hdr(h, &sfs), Ok(None | Some("same-origin" | "none")));
    if peer && !proxy && host && url_ok(&ORIGIN, false) && url_ok(&REFERER, true) && fetch {
        return next.run(req).await;
    }
    plain(StatusCode::FORBIDDEN, NON_LOCAL_REFUSAL)
}

fn lstat_opt(path: &Path, skip_denied: bool) -> anyhow::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if skip_denied && e.kind() == ErrorKind::PermissionDenied => Ok(None),
        Err(e) => anyhow::bail!("Cannot inspect {}: {e}", path.display()),
    }
}

fn validate_app_folder(dir: &Path) -> anyhow::Result<String> {
    let meta = fs::metadata(dir).map_err(|e| match e.kind() {
        ErrorKind::NotFound => anyhow::anyhow!("App folder does not exist: {}", dir.display()),
        _ => anyhow::anyhow!("Cannot inspect app folder {}: {e}", dir.display()),
    })?;
    anyhow::ensure!(
        meta.is_dir(),
        "Not an app folder: {} is not a directory.",
        dir.display()
    );
    let root = fs::canonicalize(dir)?;
    for (i, anc) in root.ancestors().enumerate() {
        let hit = lstat_opt(&anc.join("managed-install"), i > 0)?.is_some();
        anyhow::ensure!(!hit, "Refusing to preview a managed Home folder.");
    }
    for m in ["identity/device.key", "runtime-coords.json"] {
        anyhow::ensure!(
            lstat_opt(&root.join(m), false)?.is_none(),
            "Refusing Home data folder."
        );
    }
    let mp = root.join("capsule.json");
    let m = lstat_opt(&mp, false)?
        .ok_or_else(|| anyhow::anyhow!("Not an app folder: missing capsule.json."))?;
    anyhow::ensure!(
        !m.file_type().is_symlink(),
        "Refusing file outside the app folder."
    );
    anyhow::ensure!(
        m.file_type().is_file(),
        "Not an app folder: bad capsule.json."
    );
    let bytes = elastos_common::capsule_manifest_file::read(&mp)?;
    let manifest: CapsuleManifest = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow::anyhow!("Not an app folder: invalid capsule.json: {e}"))?;
    anyhow::ensure!(
        manifest.role == CapsuleRole::App,
        "Not an app folder: role must be app."
    );
    check_rel_path(&root, &manifest.entrypoint, "entrypoint")?;
    if let Some(icon) = manifest.icon.as_deref() {
        check_rel_path(&root, icon.trim(), "icon")?;
    }
    if let Err(reason) = manifest.validate() {
        let low = reason.to_ascii_lowercase();
        let bad = ["internet", "network", "carrier", "did"]
            .iter()
            .any(|w| low.contains(w));
        anyhow::ensure!(!bad, "Not an app folder: disallowed manifest setting.");
        anyhow::bail!("Not an app folder: invalid capsule.json: {reason}");
    }
    check_tree(&root, 16, 4096)?;
    Ok(manifest.name)
}

fn check_rel_path(root: &Path, raw: &str, label: &str) -> anyhow::Result<()> {
    let bad = raw.is_empty()
        || raw.starts_with('/')
        || raw.contains(['?', '#', '\0', '\\'])
        || raw.split('/').any(|s| matches!(s, "" | "." | ".."))
        || Path::new(raw)
            .components()
            .any(|p| !matches!(p, Component::Normal(_)));
    anyhow::ensure!(!bad, "Refusing file outside the app folder: {label}.");
    let mut cur = root.to_path_buf();
    for seg in raw.split('/') {
        cur.push(seg);
        let Some(m) = lstat_opt(&cur, false)? else {
            return Ok(());
        };
        anyhow::ensure!(
            !m.file_type().is_symlink(),
            "Refusing file outside the app folder."
        );
    }
    anyhow::ensure!(
        fs::canonicalize(&cur)?.starts_with(root),
        "Refusing file outside."
    );
    Ok(())
}

fn check_tree(root: &Path, max_depth: usize, max_entries: usize) -> anyhow::Result<()> {
    let (mut stack, mut seen) = (vec![(root.to_path_buf(), 0usize)], 0usize);
    while let Some((dir, depth)) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            seen += 1;
            anyhow::ensure!(seen <= max_entries, "Exceeds {max_entries} entry limit.");
            let kind = entry.file_type()?;
            anyhow::ensure!(!kind.is_symlink(), "Refusing file outside the app folder.");
            if kind.is_dir() {
                if depth == 0 && matches!(entry.file_name().to_str(), Some(".git" | "target")) {
                    continue;
                }
                anyhow::ensure!(depth < max_depth, "Exceeds {max_depth} level depth limit.");
                stack.push((entry.path(), depth + 1));
            } else if !kind.is_file() {
                anyhow::bail!("Refusing unsupported special file inside the app folder.");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    async fn hit(r: &Router, peer: Option<&str>, hdrs: &[(&str, &str)]) -> StatusCode {
        let mut req = hdrs
            .iter()
            .fold(Request::get("/"), |b, (k, v)| b.header(*k, *v))
            .body(Body::empty())
            .unwrap();
        if let Some(p) = peer {
            req.extensions_mut()
                .insert(ConnectInfo(p.parse::<SocketAddr>().unwrap()));
        }
        r.clone().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn local_guard_and_path_bounds() {
        let r = build_dev_router(dev_loader::verify_embedded_loader().unwrap(), 8123);
        let (lo, base) = (Some("127.0.0.1:4444"), ("host", "127.0.0.1:8123"));
        let ok_p = "127.0.0.1:4444=127.0.0.1:8123 127.0.0.1:4444=LOCALHOST:8123 \
            [::1]:4444=[::1]:8123";
        for pair in ok_p.split_whitespace() {
            let (p, h) = pair.split_once('=').unwrap();
            let o = ("origin", "http://127.0.0.1:8123");
            let rf = ("referer", "http://127.0.0.1:8123/");
            let hdrs = [("host", h), o, rf, ("sec-fetch-site", "same-origin")];
            assert_eq!(hit(&r, Some(p), &hdrs).await, 200, "{h}");
        }
        let bad_p = "192.0.2.1:4444 [2001:db8::1]:4444 [::ffff:127.0.0.1]:4444";
        for p in std::iter::once(None).chain(bad_p.split_whitespace().map(Some)) {
            assert_eq!(hit(&r, p, &[base]).await, 403);
        }
        let hosts = "evil.example:8123 localhosts:8123 localHostName:8123 127.0.0.1:9999 \
            127.0.0.1:8123?x=1 127.0.0.1:8123#f [::ffff:127.0.0.1]:8123 127.0.0.1:";
        for h in hosts.split_whitespace() {
            assert_eq!(hit(&r, lo, &[("host", h)]).await, 403, "{h}");
        }
        let bad = "X-Forwarded-For=127.0.0.1 FORWARDED=for=127.0.0.1 X-Real-IP=127.0.0.1 \
            Via=1.1 Origin=null Origin=https://127.0.0.1:8123 Origin=http://127.0.0.1:8123/x \
            Referer=http://evil.example/ Sec-Fetch-Site=cross-site Sec-Fetch-Site=same-site \
            host=127.0.0.1:8123";
        for item in bad.split_whitespace() {
            let (k, v) = item.split_once('=').unwrap();
            assert_eq!(hit(&r, lo, &[base, (k, v)]).await, 403, "{item}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        for ok in ["app.wasm", "My App: v1/hello 🚀.wasm", "Icons/Sub"] {
            assert!(check_rel_path(&root, ok, "entry").is_ok(), "{ok}");
        }
        for bad in [
            "", ".", "..", "../x", "a/./b", "a//b", "/etc", "a\\b", "a?b", "a#b",
        ] {
            assert!(check_rel_path(&root, bad, "entry").is_err(), "{bad}");
        }
        for f in ["a", "b"] {
            fs::write(root.join(f), b"1").unwrap();
        }
        assert!(check_tree(&root, 2, 2).is_ok());
        fs::write(root.join("c"), b"3").unwrap();
        assert!(check_tree(&root, 2, 2)
            .unwrap_err()
            .to_string()
            .contains("2 entry"));
        fs::create_dir_all(root.join("d1/d2")).unwrap();
        assert!(check_tree(&root, 2, 10).is_ok());
        fs::create_dir(root.join("d1/d2/d3")).unwrap();
        assert!(check_tree(&root, 2, 10)
            .unwrap_err()
            .to_string()
            .contains("2 level"));
    }
}
