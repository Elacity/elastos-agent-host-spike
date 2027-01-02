//! One signed Bus v2 resident per loopback preview.
use crate::resource_bridge::BridgePrincipal;
use crate::{api::routes, bundle_admission, component, dev_loader, runtime, stage_cmd};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{Method, StatusCode as Code},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use elastos_bundle_identity::{CheckedBundle, LabCid};
use elastos_compute::providers::ComponentProvider;
use elastos_storage::providers::LocalFSProvider;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync, task::JoinHandle};

#[derive(Clone)]
pub struct DevHostConfig {
    /// The folder of this computer's ElastOS, if installed.
    pub home: PathBuf,
    pub bundle_dir: PathBuf,
    pub signature_path: PathBuf,
    /// The one publisher whose apps this preview runs. None trusts nobody.
    pub trusted_verifying_key_hex: Option<String>,
    pub port: u16,
}

struct Preview {
    runtime: Arc<runtime::Runtime>,
    provider: Arc<ComponentProvider>,
    id: String,
    token: String,
    loader: dev_loader::EmbeddedLoaderReceipt,
    info: Value,
    /// Why the app is over, once it is. The page and the terminal both say it.
    ended: sync::watch::Receiver<Option<String>>,
    requests: sync::Semaphore,
    #[cfg(test)]
    store: PathBuf,
}

pub struct DevHost {
    pub url: String,
    preview: Arc<Preview>,
    stop: sync::oneshot::Sender<()>,
    cleanup: JoinHandle<anyhow::Result<()>>,
    http: axum_server::Handle<std::net::SocketAddr>,
    server: Option<JoinHandle<std::io::Result<()>>>,
}

fn component_digest(bundle: &CheckedBundle, cid: LabCid) -> anyhow::Result<String> {
    if bundle.cid() != cid {
        return Err(bundle_admission::BundleRefusal::CidMismatch {
            asked: cid.to_string(),
            computed: bundle.cid().to_string(),
        }
        .into());
    }
    let admitted = bundle_admission::admit_bundle_manifest(bundle)?;
    Ok(hex::encode(Sha256::digest(admitted.component)))
}

/// The page of this preview draws the small screen alone.
fn shows_screen_of(bundle: &CheckedBundle) -> anyhow::Result<()> {
    let manifest = bundle_admission::admit_bundle_manifest(bundle)?.manifest;
    anyhow::ensure!(
        !manifest.wit_interfaces.contains_key("elastos:ui@0.3"),
        say!("cli.this_preview_draws_apps_with_elastos_ui_0_2")
    );
    Ok(())
}

// Windows refuses to remove read-only files. Reuse the staging walk (at most
// 4,096 entries, no links) on this private slot, including on a failed start.
#[cfg(any(windows, test))]
struct StagedFiles {
    slot: PathBuf,
    signature: PathBuf,
}

#[cfg(any(windows, test))]
impl Drop for StagedFiles {
    fn drop(&mut self) {
        // The slot's signature is a private, writable NamedTempFile. Use its
        // permissions for deletion. TempDir::close reports any removal error.
        if let (Ok(bundle), Ok(signature)) = (
            stage_cmd::staged_bundle(&self.slot),
            std::fs::symlink_metadata(&self.signature),
        ) {
            for entry in bundle.entries() {
                let path = self.slot.join(&entry.path);
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                    let _ = std::fs::set_permissions(path, signature.permissions());
                }
            }
        }
    }
}

/// The preview runs the app in a separate worker, as Home does.
fn preview_workers(home: &std::path::Path, store: &std::path::Path) -> ComponentProvider {
    #[cfg(all(unix, not(test)))]
    return crate::worker_load_home::preview_provider(home, store);
    #[cfg(any(not(unix), test))]
    {
        let _ = (home, store);
        #[cfg(test)]
        return ComponentProvider::new();
        #[cfg(not(test))]
        ComponentProvider::in_workers(Arc::new(|_, _| {
            Box::pin(async { Err("it is not available on this system".into()) })
        }))
    }
}

const STORE_PREFIX: &str = "elastos-preview-";
/// Holds the full name of the store it lies in, with that store's random part.
const STORE_MARK: &str = ".elastos-preview-store";

/// The preview's temporary store. It is deleted only while the folder at its
/// place still carries its own mark.
struct PreviewStore(Option<PathBuf>);

impl PreviewStore {
    /// A new store, named after this process. It first removes the stores that
    /// previews made and left when they were killed.
    fn new(root: &std::path::Path) -> std::io::Result<Self> {
        #[cfg(unix)]
        for entry in std::fs::read_dir(root)?.flatten() {
            if is_left_store(&entry) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let store = tempfile::Builder::new()
            .prefix(&format!("{STORE_PREFIX}{}-", std::process::id()))
            .rand_bytes(24)
            .tempdir_in(root)?;
        // Without its mark nothing deletes the store, except as an empty folder.
        let path = store.keep();
        let name = path.file_name().unwrap_or_default();
        if let Err(error) = std::fs::write(path.join(STORE_MARK), name.as_encoded_bytes()) {
            let _ = std::fs::remove_dir(&path);
            return Err(error);
        }
        Ok(Self(Some(path)))
    }

    fn path(&self) -> &std::path::Path {
        self.0.as_ref().expect("an open store")
    }

    fn close(mut self) -> std::io::Result<()> {
        self.end()
    }

    fn end(&mut self) -> std::io::Result<()> {
        let Some(path) = self.0.take() else {
            return Ok(());
        };
        if carries_own_mark(&path) {
            return std::fs::remove_dir_all(path);
        }
        Err(std::io::Error::other(format!(
            "{} is no longer this preview's folder, so it was not deleted",
            path.display()
        )))
    }
}

impl Drop for PreviewStore {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

/// The folder itself, not what a link points to, holds the mark with its name.
fn carries_own_mark(folder: &std::path::Path) -> bool {
    use std::io::Read as _;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let read = || -> std::io::Result<Vec<u8>> {
        let mut mark = Vec::new();
        let file = options.open(folder.join(STORE_MARK))?;
        file.take(256).read_to_end(&mut mark)?;
        Ok(mark)
    };
    let is_folder = std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir());
    let name = folder.file_name().unwrap_or_default();
    is_folder && read().is_ok_and(|mark| mark == name.as_encoded_bytes())
}

/// A preview of this person made this folder, and its process is gone.
#[cfg(unix)]
fn is_left_store(entry: &std::fs::DirEntry) -> bool {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    use std::os::unix::fs::MetadataExt;
    let name = entry.file_name();
    let owner = name
        .to_str()
        .and_then(|name| {
            name.strip_prefix(STORE_PREFIX)?
                .split_once('-')?
                .0
                .parse()
                .ok()
        })
        .filter(|pid: &i32| *pid > 0);
    let uid = nix::unistd::getuid().as_raw();
    owner.is_some_and(|pid| kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH))
        && entry.metadata().is_ok_and(|meta| meta.uid() == uid)
        && carries_own_mark(&entry.path())
}

impl DevHost {
    pub async fn start(config: DevHostConfig) -> anyhow::Result<Self> {
        let port = config.port;
        let mut host = Self::prepare(config, dev_loader::verify_embedded_loader()).await?;
        let bind = TcpListener::bind(("127.0.0.1", port)).await;
        let bound = bind.and_then(|l| Ok((l.local_addr()?, l)));
        let (addr, listener) = match bound {
            Ok(pair) => pair,
            Err(e) => {
                host.shutdown().await?;
                return Err(e.into());
            }
        };
        host.url = format!("http://{addr}");
        let server = axum_server::Server::<std::net::SocketAddr>::from_listener(listener)
            .handle(host.http.clone());
        let app = host.router().into_make_service();
        host.server = Some(tokio::spawn(server.serve(app)));
        Ok(host)
    }

    async fn prepare(
        config: DevHostConfig,
        loader: Result<dev_loader::EmbeddedLoaderReceipt, String>,
    ) -> anyhow::Result<Self> {
        let loader = loader.map_err(anyhow::Error::msg)?;
        let store = PreviewStore::new(&std::env::temp_dir())?;
        let dir = store.path();
        anyhow::ensure!(
            runtime::shared_home_bundle_and_trust_dir(dir) == dir,
            say!("cli.start_the_preview_outside_the_managed_home")
        );
        let storage = Arc::new(LocalFSProvider::new(dir.join("storage")).await?);
        let provider = Arc::new(preview_workers(&config.home, dir));
        let ui = Some(provider.clone());
        let rt = runtime::Runtime::with_providers_and_component(storage, vec![], ui);
        let runtime = Arc::new(rt);
        runtime
            .configure_capsule_admission(dir, config.trusted_verifying_key_hex.as_slice(), false)
            .await?;
        let staged =
            stage_cmd::stage_bundle(&runtime, dir, &config.bundle_dir, &config.signature_path)
                .await?;
        // Hash the staged snapshot under the same walk budget, never the mutable source.
        let cid = staged.cid.parse()?;
        let slot = bundle_admission::bundle_slot(dir, &cid);
        #[cfg(windows)]
        let staged_files = StagedFiles {
            slot: slot.clone(),
            signature: bundle_admission::bundle_signature_path(dir, &cid),
        };
        let bundle = stage_cmd::staged_bundle(&slot)?;
        shows_screen_of(&bundle)?;
        let digest = component_digest(&bundle, cid)?;
        let empty = br#"{"external":{},"capsules":{},"profiles":{}}"#;
        std::fs::write(dir.join("components.json"), empty)?;
        let mut secret = [0; 32];
        getrandom::getrandom(&mut secret)
            .map_err(|e| anyhow::anyhow!(say!("cli.cannot_create_a_preview_token_e"), e = e))?;
        let (handle, accepted) = runtime
            .start_resident_by_bundle(dir, &staged.cid, Some(BridgePrincipal::for_ephemeral_dev()))
            .await?;
        let info = json!({
            "bundle_cid": staged.cid, "signer_did": accepted.signer_did, "app_name": handle.manifest.name,
            "capsule_id": handle.id.0, "component_sha256": digest,
            "loader_sha256": loader.loader_sha256(), "loader_verified": true,
        });
        let (over, ended) = sync::watch::channel(None);
        let (watched, id) = (runtime.clone(), handle.id.0.clone());
        tokio::spawn(async move {
            let app = watched.until_ended(&id).await;
            over.send_replace(Some(end_of(app)));
        });
        let preview = Arc::new(Preview {
            ended,
            runtime: runtime.clone(),
            provider,
            id: handle.id.0.clone(),
            loader,
            info,
            token: hex::encode(secret),
            requests: sync::Semaphore::new(16),
            #[cfg(test)]
            store: dir.to_owned(),
        });
        let (stop, stopped) = sync::oneshot::channel();
        let http = axum_server::Handle::new();
        let connections = http.clone();
        let cleanup = tokio::spawn(async move {
            let _ = stopped.await;
            connections.shutdown();
            let stopped = runtime.stop_capsule_by_id(handle.id.as_str()).await;
            #[cfg(windows)]
            drop(staged_files);
            let closed = store.close();
            stopped?;
            closed?;
            Ok(())
        });
        Ok(Self {
            url: format!("http://127.0.0.1:{}", config.port),
            preview,
            stop,
            cleanup,
            http,
            server: None,
        })
    }

    pub fn info(&self) -> &Value {
        &self.preview.info
    }

    /// Wait for the app's first screen. False: it still runs without one.
    pub async fn first_screen(&self, limit: Duration) -> anyhow::Result<bool> {
        let p = &self.preview;
        let screens = p.runtime.host_state();
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let screen = screens.read_v2_frame(Some(BridgePrincipal::DEV_ID), &p.id);
            if screen.is_some_and(|frame| frame.revision > 0) {
                return Ok(true);
            }
            let app = p.runtime.get_capsule(&p.id).await;
            if app.as_ref().is_none_or(|app| app.ended_at.is_some()) {
                let cause = app.and_then(|app| app.cause);
                anyhow::bail!(
                    say!("cli.the_app_ended_before_it_showed_a_screen_cause"),
                    cause = cause.as_deref().unwrap_or("no reason was given")
                );
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until the app is over. The answer says why.
    pub async fn ended(&self) -> String {
        let mut ended = self.preview.ended.clone();
        let why = ended.wait_for(Option::is_some).await;
        why.ok().and_then(|why| why.clone()).unwrap_or_default()
    }

    pub fn router(&self) -> Router {
        let state = self.preview.clone();
        let small = DefaultBodyLimit::max(4096);
        let large = DefaultBodyLimit::max(routes::FRAME_SUBMIT_BODY_LIMIT);
        let guard = middleware::from_fn_with_state((state.clone(), self.url.clone()), authorize);
        dev_loader::dev_loader_router(state.loader).merge(
            Router::new()
                .route("/api/dev/meta", get(meta))
                .route("/api/dev/frame", get(frame))
                .route("/api/dev/frame/press", post(input).layer(small))
                .route("/api/dev/frame/submit", post(input).layer(large))
                .route("/api/dev/frame/change", post(input).layer(small))
                .layer(guard)
                .with_state(state),
        )
    }

    pub async fn shutdown(self) -> anyhow::Result<()> {
        drop(self.stop);
        let stopped = self.cleanup.await?;
        if let Some(task) = self.server {
            task.await??;
        }
        stopped
    }
}

/// What the developer reads when the app is over.
fn end_of(app: Option<runtime::RunningCapsuleInfo>) -> String {
    let words = app.as_ref().and_then(|app| app.last_words());
    match app.and_then(|app| app.cause).as_deref() {
        None | Some(runtime::CAUSE_COMPLETED) => say!("cli.the_app_ended").into(),
        Some(cause) => {
            words.unwrap_or_else(|| format!(say!("cli.the_app_ended_cause"), cause = cause))
        }
    }
}

type Session = Arc<Preview>;
async fn authorize(
    State((p, url)): State<(Session, String)>,
    req: Request,
    next: Next,
) -> Result<Response, Refusal> {
    let h = req.headers();
    let host = url.trim_start_matches("http://");
    let matches = |k: &str, v: &str| h.get_all(k).iter().all(|s| s == v);
    if !h.contains_key("host")
        || !matches("host", host)
        || !matches("origin", &url)
        || !matches("sec-fetch-site", "same-origin")
    {
        return Err((
            Code::FORBIDDEN,
            say!("cli.open_the_preview_at_its_local_address"),
        ));
    }
    if req.method() == Method::POST {
        let valid =
            |v: &axum::http::HeaderValue| bool::from(v.as_bytes().ct_eq(p.token.as_bytes()));
        let mut tokens = h.get_all("x-elastos-dev-token").into_iter();
        if !tokens.next().is_some_and(valid) || tokens.next().is_some() {
            return Err((
                Code::FORBIDDEN,
                say!("cli.reload_the_preview_to_get_a_valid_token"),
            ));
        }
    }
    let busy = (
        Code::TOO_MANY_REQUESTS,
        say!("cli.the_preview_is_busy_try_again"),
    );
    let _permit = p.requests.try_acquire().map_err(|_| busy)?;
    let mut res = next.run(req).await;
    res.headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    Ok(res)
}

async fn meta(State(p): State<Session>) -> Json<Value> {
    let mut info = p.info.clone();
    info["csrf_token"] = json!(p.token);
    Json(info)
}

type Refusal = (Code, &'static str);
async fn frame(State(p): State<Session>) -> Result<impl axum::response::IntoResponse, Refusal> {
    let screens = p.runtime.host_state();
    let bytes = match screens.read_v2_frame(Some(BridgePrincipal::DEV_ID), &p.id) {
        None => match p.ended.borrow().as_deref() {
            Some(why) => routes::ended_frame(why).to_string().into_bytes(),
            None => br#"{"revision":0,"nodes":[]}"#.to_vec(),
        },
        Some(frame) => component::v2_frame_answer(&frame)
            .map_err(|reason| (Code::PAYLOAD_TOO_LARGE, reason))?,
    };
    // The page shows only a screen of the session that its banner names.
    let headers = [
        ("content-type", "application/json".to_string()),
        ("x-elastos-dev-token", p.token.clone()),
    ];
    Ok((headers, bytes))
}

async fn input(
    State(p): State<Session>,
    uri: axum::http::Uri,
    bytes: axum::body::Bytes,
) -> Result<Code, Refusal> {
    let path = uri.path();
    // The route types keep their fields private. Use their serialized form only after validation.
    let data = match path {
        "/api/dev/frame/submit" => json!(routes::ResidentFrameSubmit::parse(&bytes)?),
        "/api/dev/frame/change" => json!(routes::ResidentFrameChange::parse(&bytes)?),
        _ => json!(serde_json::from_slice::<routes::ResidentFramePress>(&bytes)
            .map_err(|_| (Code::BAD_REQUEST, "invalid button press JSON"))?),
    };
    if data["app"] != p.id {
        return Err((Code::BAD_REQUEST, say!("cli.wrong_preview_app")));
    }
    let who = Some(BridgePrincipal::DEV_ID);
    let rev = data["revision"].as_u64().unwrap();
    let action = data["action"].as_str().unwrap();
    let (ui, id) = (&p.provider, &p.id);
    let text = data["text"].as_str().unwrap_or_default();
    let value = &data["value"];
    match path {
        "/api/dev/frame/submit" => ui.submit_v2_frame(who, id, rev, action, text).await,
        "/api/dev/frame/change" => ui.change_v2_frame(who, id, rev, action, value).await,
        _ => ui.press_v2_frame(who, id, rev, action).await,
    }
    .map_err(|reason| (Code::CONFLICT, reason))?;
    Ok(Code::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_admission::tests::{did, key, signed};
    use crate::bundle_admission::BundleRefusal;
    use axum::body::{to_bytes, Body};
    use axum::http::{request::Builder, Request};
    use std::fs;
    use tower::ServiceExt;

    fn guest() -> Vec<u8> {
        wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-preview-app.wat"
        ))
        .unwrap()
    }

    fn fixture(dir: &std::path::Path) -> DevHostConfig {
        let bundle_dir = dir.join("bundle");
        fs::create_dir(&bundle_dir).unwrap();
        let manifest = crate::bundle_start_tests::v2_manifest("preview", json!([]));
        fs::write(bundle_dir.join("capsule.json"), manifest).unwrap();
        fs::write(bundle_dir.join("app.component.wasm"), guest()).unwrap();
        fs::create_dir(bundle_dir.join("assets")).unwrap();
        fs::write(bundle_dir.join("assets/preview label.txt"), "Note: 🍎").unwrap();
        let signature_path = dir.join("bundle.sig.json");
        let cid = stage_cmd::bundle_cid(&bundle_dir).unwrap();
        fs::write(&signature_path, signed(&cid, &key(42))).unwrap();
        let trusted_verifying_key_hex = Some(hex::encode(key(42).verifying_key().as_bytes()));
        DevHostConfig {
            home: dir.to_owned(),
            bundle_dir,
            signature_path,
            trusted_verifying_key_hex,
            port: 0,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_new_preview_removes_only_stores_that_a_dead_preview_made() {
        let root = tempfile::tempdir().unwrap();
        let mut ended = std::process::Command::new("true").spawn().unwrap();
        elastos_common::test_process::finish(&mut ended, None).unwrap();
        let folder = |name: &str, mark: Option<&str>| {
            let folder = root.path().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("mine"), "x").unwrap();
            if let Some(mark) = mark {
                fs::write(folder.join(STORE_MARK), mark).unwrap();
            }
            folder
        };
        let name = |rest: &str| format!("elastos-preview-{}-{rest}", ended.id());
        let gone = folder(&name("a"), Some(&name("a")));
        // A person's folder, a copy of a store, and a store that is in use.
        let own = folder(&name("notes"), None);
        let copy = folder(&name("b"), Some(&name("a")));
        let live = PreviewStore::new(root.path()).unwrap();
        assert!(!gone.exists());
        let linked = root.path().join(name("c"));
        std::os::unix::fs::symlink(live.path(), &linked).unwrap();
        let next = PreviewStore::new(root.path()).unwrap();
        assert!(own.join("mine").is_file() && copy.join("mine").is_file());
        assert!(live.path().is_dir() && next.path().is_dir() && linked.exists());

        // Another folder at the store's place is not the preview's to delete.
        let place = next.path().to_owned();
        fs::rename(&place, root.path().join("moved")).unwrap();
        fs::create_dir(&place).unwrap();
        fs::write(place.join("mine"), "x").unwrap();
        next.close().unwrap_err();
        assert!(place.join("mine").is_file());
        let place = live.path().to_owned();
        drop(live);
        assert!(!place.exists());
    }

    #[test]
    fn cleanup_uses_the_private_signature_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let config = fixture(dir.path());
        let slot = config.bundle_dir;
        let file = slot.join("assets/preview label.txt");
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
        let signature = dir.path().join("staged.sig.json");
        let staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        fs::write(staged.path(), fs::read(config.signature_path).unwrap()).unwrap();
        staged.persist(&signature).unwrap();
        let expected = fs::metadata(&signature).unwrap().permissions();
        drop(StagedFiles { slot, signature });
        assert_eq!(fs::metadata(file).unwrap().permissions(), expected);
    }

    #[test]
    fn preview_digest_refuses_changed_staged_files() {
        let dir = tempfile::tempdir().unwrap();
        let folder = fixture(dir.path()).bundle_dir;
        let asked = stage_cmd::bundle_cid(&folder).unwrap();
        fs::write(folder.join("assets/preview label.txt"), "changed").unwrap();
        let bundle = stage_cmd::staged_bundle(&folder).unwrap();
        let err = component_digest(&bundle, asked.parse().unwrap()).unwrap_err();
        assert_eq!(
            err.downcast::<BundleRefusal>().unwrap(),
            BundleRefusal::CidMismatch {
                asked,
                computed: bundle.cid().to_string()
            }
        );
    }

    #[tokio::test]
    async fn shutdown_while_starting_ends_the_resident_and_removes_readonly_files() {
        let dir = tempfile::tempdir().unwrap();
        let host = DevHost::prepare(fixture(dir.path()), dev_loader::verify_embedded_loader())
            .await
            .unwrap();
        let p = host.preview.clone();
        let cid = host.info()["bundle_cid"].as_str().unwrap().parse().unwrap();
        let file = bundle_admission::bundle_slot(&p.store, &cid).join("assets/preview label.txt");
        assert!(fs::metadata(&file).unwrap().permissions().readonly());
        assert_eq!(
            p.runtime.get_capsule(&p.id).await.unwrap().status,
            "starting"
        );
        host.shutdown().await.unwrap();
        assert!(!p.store.exists());
        let ended = p.runtime.get_capsule(&p.id).await.unwrap();
        assert_eq!(ended.status, "stopped");
        assert_eq!(ended.cause.as_deref(), Some("stopped: user"));
        assert!(ended.ended_at.is_some());
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn failed_provider_stop_reports_the_error_and_removes_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let host = DevHost::prepare(fixture(dir.path()), dev_loader::verify_embedded_loader())
            .await
            .unwrap();
        let p = host.preview.clone();
        p.runtime.arm_failing_capsule_stop(&p.id);
        let err = host.shutdown().await.unwrap_err();
        assert_eq!(err.to_string(), "Compute error: provider stop failed");
        assert!(!p.store.exists());
    }

    #[tokio::test]
    async fn dev_host_refusals() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = fixture(dir.path());
        let refuse = |c| async move { DevHost::start(c).await.err().unwrap() };
        let denied = |c| async move { refuse(c).await.downcast::<BundleRefusal>().unwrap() };
        let bad = DevHost::prepare(c.clone(), Err("bad digest".into())).await;
        assert_eq!(bad.err().unwrap().to_string(), "bad digest");
        let mut wrong = c.clone();
        wrong.trusted_verifying_key_hex = Some(hex::encode(key(43).verifying_key().as_bytes()));
        assert_eq!(denied(wrong).await, BundleRefusal::SignatureNotAccepted);
        let mut nobody = c.clone();
        nobody.trusted_verifying_key_hex = None;
        assert_eq!(denied(nobody).await, BundleRefusal::TrustSetEmpty);
        c.signature_path = dir.path().join("missing");
        assert_eq!(denied(c.clone()).await, BundleRefusal::Unsigned);
        let _guard = crate::api::gateway::set_test_home_launch_auth_data_dir(dir.path());
        let msg = refuse(c).await.to_string();
        assert_eq!(msg, "Start the preview outside the managed Home.");
    }

    async fn fetch(app: &Router, req: Request<Body>, status: u16) -> Value {
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), status);
        let headers = response.headers();
        assert!(status != 200 || headers["cache-control"] == "no-store");
        let body = to_bytes(response.into_body(), 8192).await.unwrap();
        serde_json::from_slice(&body).unwrap_or_default()
    }

    #[tokio::test]
    async fn dev_router_serves_verified_meta_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let c = fixture(dir.path());
        let cid = stage_cmd::bundle_cid(&c.bundle_dir).unwrap();
        let loader = dev_loader::verify_embedded_loader().unwrap();
        let host = DevHost::prepare(c, Ok(loader)).await.unwrap();
        let router = host.router();
        let addr = "127.0.0.1:0";
        let send = |r: Builder, b, s| fetch(&router, r.body(b).unwrap(), s);
        let get = |path| Request::get(path).header("host", addr);
        let path = "/api/dev/meta";
        let read = |req, status| send(req, Body::empty(), status);
        let meta = read(get(path).header("sec-fetch-site", "same-origin"), 200).await;
        assert_eq!(meta["loader_verified"], true);
        assert_eq!(meta["loader_sha256"], loader.loader_sha256());
        assert_eq!(meta["bundle_cid"], cid);
        assert_eq!(meta["app_name"], "preview");
        assert_eq!(meta["signer_did"], did(&key(42).verifying_key()));
        let hash = hex::encode(Sha256::digest(guest()));
        assert_eq!(meta["component_sha256"], hash);
        let token = meta["csrf_token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        let screen = get("/api/dev/frame").body(Body::empty()).unwrap();
        let screen = router.clone().oneshot(screen).await.unwrap();
        assert_eq!(screen.headers()["content-type"], "application/json");
        assert_eq!(screen.headers()["x-elastos-dev-token"], token);
        read(get(path).header("sec-fetch-site", "cross-site"), 403).await;
        read(get(path).header("origin", "null"), 403).await;
        let bad_hosts = "[::1]|LOCALHOST|LocalHost|localHosts|127.0.0.1:0?|127.0.0.1:0#||.|..";
        for bad in bad_hosts.split('|') {
            read(Request::get(path).header("host", bad), 403).await;
        }
        read(Request::get(path), 403).await;
        let full = host.preview.requests.try_acquire_many(16).unwrap();
        read(get(path), 429).await;
        drop(full);
        let runtime = host.preview.runtime.clone();
        let store = host.preview.store.clone();
        let id = meta["capsule_id"].as_str().unwrap();
        let run = runtime.run_unsigned_development_component(dir.path(), vec![]);
        let reason = "--dev-unsigned-component requires a source Home with dev_mode = true";
        assert!(run.await.unwrap_err().to_string().contains(reason));
        let mut rev = 0;
        for (kind, mut data) in [
            ("press", json!({})),
            ("submit", json!({"text":"Note: 🍎"})),
            ("change", json!({"value":true})),
            ("", Value::Null),
        ] {
            let mut next = 0;
            for _ in 0..250 {
                let frame = read(get("/api/dev/frame"), 200).await;
                next = frame["revision"].as_u64().unwrap();
                if next > rev {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(next > rev, "{kind} at {next} after {rev}");
            rev = next;
            if kind.is_empty() {
                break;
            }
            data["app"] = json!("other");
            data["revision"] = json!(rev);
            data["action"] = json!("g");
            let post = || Request::post(format!("/api/dev/frame/{kind}")).header("host", addr);
            let auth = |t: &str| post().header("x-elastos-dev-token", t);
            send(auth(token), Body::from(data.to_string()), 400).await;
            data["app"] = json!(id);
            let body = || Body::from(data.to_string());
            send(post(), body(), 403).await;
            send(auth(&"0".repeat(64)), body(), 403).await;
            let twin = auth(token).header("x-elastos-dev-token", token);
            send(twin, body(), 403).await;
            send(auth(token).header("origin", "null"), body(), 403).await;
            let limit = if kind == "submit" { 8192 } else { 4096 };
            send(auth(token), Body::from(vec![0; limit + 1]), 413).await;
            send(auth(token), Body::empty(), 400).await;
            send(auth(token).header("origin", &host.url), body(), 204).await;
            send(auth(token), body(), 409).await;
        }
        host.shutdown().await.unwrap();
        assert!(!store.exists());
        let ended = runtime::tests::wait_v2_status(&runtime, id, false).await;
        assert_eq!(ended.status, "stopped");
    }

    /// The preview of an app that ends with an error of its own where it would
    /// `show`, as `?` does on a permission that nobody gave.
    async fn that_ends_at(show: &str, dir: &std::path::Path) -> DevHost {
        let mut c = fixture(dir);
        let app = include_str!("../../../tests/fixtures/components/v2-preview-app.wat");
        assert_eq!(app.matches(show).count(), 1);
        let ends = "i32.const 1 i32.const 0 i32.const 400 i32.const 14 call $done i32.const 0";
        let app = app
            .replace("\"g\")", "\"g\") (data (i32.const 400) \"no camera here\")")
            .replace(show, ends);
        let app = wat::parse_str(app).unwrap();
        fs::write(c.bundle_dir.join("app.component.wasm"), app).unwrap();
        let cid = stage_cmd::bundle_cid(&c.bundle_dir).unwrap();
        c.signature_path = dir.join("ends.sig.json");
        fs::write(&c.signature_path, signed(&cid, &key(42))).unwrap();
        DevHost::prepare(c, dev_loader::verify_embedded_loader())
            .await
            .unwrap()
    }

    /// An app that fails before its first screen ends the preview at once. Its
    /// maker reads why, and does not wait at an address that shows nothing.
    #[tokio::test]
    async fn an_app_that_fails_before_its_first_screen_ends_the_preview() {
        let dir = tempfile::tempdir().unwrap();
        let first = "call $new global.set $set i32.const 7 call $show";
        let host = that_ends_at(first, dir.path()).await;
        let shown = host.first_screen(Duration::from_secs(60)).await;
        let why = shown.unwrap_err().to_string();
        assert!(
            why.starts_with("The app ended before it showed a screen: ")
                && why.contains("no camera here"),
            "{why}"
        );
        host.shutdown().await.unwrap();
    }

    /// The button of this app ends it with an error. The page and the terminal
    /// name the error.
    #[tokio::test]
    async fn an_app_that_ends_with_an_error_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let host = that_ends_at("i32.const 8 call $show", dir.path()).await;
        let router = host.router();
        let addr = "127.0.0.1:0";
        let send = |r: Builder, b, s| fetch(&router, r.header("host", addr).body(b).unwrap(), s);
        let read = || send(Request::get("/api/dev/frame"), Body::empty(), 200);
        assert!(host.first_screen(Duration::from_secs(60)).await.unwrap());
        let first = read().await;
        assert_eq!(first.get("ended"), None, "{first}");

        let press = json!({"app": host.preview.id, "revision": first["revision"], "action": "g"});
        let post = Request::post("/api/dev/frame/press")
            .header("x-elastos-dev-token", &host.preview.token);
        send(post, Body::from(press.to_string()), 204).await;
        let why = "The app ended: denied: no camera here";
        assert_eq!(host.ended().await, why);
        let last = json!({"revision": 0, "nodes": [], "ended": why});
        assert_eq!(read().await, last);
        host.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn dev_host_loopback() {
        let dir = tempfile::tempdir().unwrap();
        let host = DevHost::start(fixture(dir.path())).await.unwrap();
        assert!(host.url.starts_with("http://127.0.0.1:"));
        let url = format!("{}/api/dev/meta", host.url);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client.get(url).timeout(Duration::from_secs(5));
        assert_eq!(request.send().await.unwrap().status(), 200);
        host.shutdown().await.unwrap();
    }
}
