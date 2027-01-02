pub(super) use super::gateway_home_system_ai_provider::install_openrouter_key_response;
use super::*;
use crate::sources::{save_trusted_sources, TrustedSource, TrustedSourcesConfig};
use axum::body::Body;
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{
    header::{CONTENT_TYPE, COOKIE, HOST},
    HeaderMap, Request,
};
use axum::routing::{get, post};
use axum::Json as AxumJson;
use base64::Engine;
use ed25519_dalek::{Signer as _, Verifier as _};
use elastos_protected_content_contracts::CanonicalContract;
use elastos_runtime::auth::{
    ethereum_signed_message_hash, verify_siwe_challenge, AuthChallengeInput, AuthChallengeV1,
    AuthSessionGrantV1, PasskeyWebAuthnBinding, ProofBinding,
};
use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
use elastos_wallet_contract::{
    WalletOperationKind, WalletProviderOperationV2, WalletProviderRequestV2,
    WalletProviderResponseV2, WalletResultV2, WALLET_BUS_OPERATION,
};
use k256::ecdsa::SigningKey as EvmSigningKey;
use serde_json::{json, Value};
use sha2::Sha256;
use sha3::Keccak256;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(unix)]
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex as TokioMutex;
use tower::ServiceExt;

// One-shot fixtures simulate the Host header supplied by their loopback HTTP
// transport. Boundary tests use the router directly to test missing headers.
fn gateway_router(state: GatewayState) -> Router {
    gateway_router_with_api_url(state, "http://localhost:61180".to_string()).layer(
        axum::middleware::from_fn(
            |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
                if !request.headers().contains_key(HOST) {
                    request
                        .headers_mut()
                        .insert(HOST, HeaderValue::from_static("localhost:61180"));
                }
                next.run(request).await
            },
        ),
    )
}

/// Home's clock stands still while this lives, so what happens then happens by
/// its own event and not at one of Home's later looks. `over` is the moment at
/// which the limit ends. `spent` only ends a wait for what never comes, and the
/// clock may go on from then.
struct StillClock {
    over: std::time::Instant,
    spent: tokio::task::JoinHandle<()>,
    _until: std::sync::mpsc::Sender<()>,
}

impl StillClock {
    /// The limit is real time from here on, also while the thread that waits for
    /// its end has no turn.
    fn new(limit: std::time::Duration) -> Self {
        use std::{sync::mpsc, time::Instant};
        tokio::time::pause();
        let over = Instant::now() + limit;
        let (_until, held) = mpsc::channel();
        // Tokio does not move a paused clock while blocking work runs.
        let spent = tokio::task::spawn_blocking(move || {
            let _ = held.recv_timeout(over.saturating_duration_since(Instant::now()));
        });
        Self {
            over,
            spent,
            _until,
        }
    }
}

impl Drop for StillClock {
    fn drop(&mut self) {
        tokio::time::resume();
    }
}

/// `timeout` while Home's clock stands still. What comes after the limit is
/// late, whoever notices it first. See [`StillClock`].
pub(crate) async fn timeout_on_a_still_clock<F: std::future::Future>(
    limit: std::time::Duration,
    event: F,
) -> std::io::Result<F::Output> {
    let mut still = StillClock::new(limit);
    tokio::select! {
        biased;
        done = event => if std::time::Instant::now() < still.over {
            return Ok(done);
        },
        _ = &mut still.spent => {}
    }
    Err(std::io::ErrorKind::TimedOut.into())
}

/// Whether `there` comes true within the limit, while Home's clock stands still.
pub(crate) async fn comes_without_a_later_look(
    limit: std::time::Duration,
    there: impl AsyncFn() -> bool,
) -> bool {
    let look = async {
        while !there().await {
            let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
            tokio::task::spawn_blocking(pause).await.unwrap();
        }
    };
    timeout_on_a_still_clock(limit, look).await.is_ok()
}

/// The limit runs out for work that is late by itself, for a state that comes
/// late, and for what waits for Home's clock.
#[tokio::test]
async fn a_limit_on_a_still_clock_is_not_longer_than_it_says() {
    let limit = std::time::Duration::from_millis(100);
    let (_until, held) = std::sync::mpsc::channel::<()>();
    let late = move || held.recv_timeout(std::time::Duration::from_secs(10));
    let mut late = tokio::task::spawn_blocking(late);
    let work = timeout_on_a_still_clock(limit, &mut late).await.is_ok();
    let state = comes_without_a_later_look(limit, async || late.is_finished()).await;
    let look = tokio::time::sleep(std::time::Duration::from_millis(1));
    let look = timeout_on_a_still_clock(limit, look).await.is_ok();
    assert_eq!((work, state, look), (false, false, false));
    let now = timeout_on_a_still_clock(limit, async { "now" }).await;
    assert_eq!(now.unwrap(), "now");
}

fn runtime_with_one_blocking_thread() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
}

/// What comes after the limit is late, also when the end of the limit has not
/// been reported yet.
#[test]
fn what_comes_after_the_limit_on_a_still_clock_is_late() {
    let limit = std::time::Duration::from_millis(100);
    runtime_with_one_blocking_thread().block_on(async {
        // Other work has the one thread, so nothing reports the end.
        let (_until, held) = std::sync::mpsc::channel::<()>();
        let other = move || held.recv_timeout(std::time::Duration::from_secs(10));
        let other = tokio::task::spawn_blocking(other);
        let late = async {
            let (end, ended) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                std::thread::sleep(limit);
                end.send(())
            });
            ended.await.unwrap();
        };
        let late = timeout_on_a_still_clock(limit, late).await.is_ok();
        assert_eq!((late, other.is_finished()), (false, false));
    });
}

/// The limit also counts the time in which its thread waits for a turn.
#[test]
fn a_limit_on_a_still_clock_counts_while_its_thread_waits() {
    let one_thread = runtime_with_one_blocking_thread();
    let limit = std::time::Duration::from_secs(1);
    let began = std::time::Instant::now();
    one_thread.block_on(async {
        // Other work has the one thread until the limit is over.
        tokio::task::spawn_blocking(move || std::thread::sleep(limit));
        let never = std::future::pending::<()>();
        assert!(timeout_on_a_still_clock(limit, never).await.is_err());
    });
    // A limit that begins only with its thread takes two seconds.
    assert!(began.elapsed() < 2 * limit, "{:?}", began.elapsed());
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_refuses_installed_capsule_without_signed_records() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path();
    let state = test_state(data);
    crate::setup::release_closure_tests::sign_installed_route_capsules(data, &["assistant"]);
    crate::setup::verify_installed_launch_closure(data, "assistant")
        .await
        .unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
    let records = crate::capsule_record::record_release_fields(&key, Vec::new());
    crate::installed_release::tests::sign_recorded_test_install(data, Some(records));
    let token = granted_home_app_token(data);
    let response = gateway_router(state)
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/launch")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"assistant"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let refusal: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(refusal["code"], "capsule_admission_refused");
    assert!(
        refusal["error"]
            .as_str()
            .unwrap()
            .contains("no signed capsule record for assistant"),
        "{refusal}"
    );
}

#[cfg(unix)]
async fn home_launch_refusal_before_token(
    state: GatewayState,
    target: &str,
    expected: StatusCode,
) -> Value {
    let data = state.data_dir.clone();
    let token = granted_home_app_token(&data);
    let signatures = super::gateway_home_token::home_launch_signature_calls_for_test;
    let before = signatures(&data);
    let response = gateway_router(state)
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/launch")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "target": target }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), expected, "{target}");
    assert_eq!(signatures(&data), before, "{target} signed a launch token");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// An app of Home whose files were changed is refused by its name, with what to
/// do. A sign-in would not help, so the page must not ask for one.
#[cfg(unix)]
#[tokio::test]
async fn home_launch_names_an_app_whose_files_were_changed() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path();
    let state = test_state_without_source_mode(data);
    crate::setup::release_closure_tests::sign_installed_route_capsules(data, &[LIBRARY_CAPSULE_ID]);
    let manifest = data.join("capsules/library/capsule.json");
    let mut bytes = std::fs::read(&manifest).unwrap();
    bytes.push(b'\n');
    std::fs::write(manifest, bytes).unwrap();
    let refusal =
        home_launch_refusal_before_token(state, LIBRARY_CAPSULE_ID, StatusCode::FORBIDDEN).await;
    assert_eq!(refusal["code"], "capsule_admission_refused");
    assert_eq!(
        refusal["message"],
        "A part of Home was changed or is damaged: library. Close Home, then start it again. Home puts this part back by itself."
    );
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_gives_a_web_page_no_right() {
    for (target, local, status) in [
        // It is not in the signed release either, and that comes first.
        ("wallet", "wallet", StatusCode::FORBIDDEN),
        ("gba-ucity", GBA_EMULATOR_CAPSULE_ID, StatusCode::CONFLICT),
    ] {
        let home = tempfile::tempdir().unwrap();
        let data = home.path();
        let state = test_state_without_source_mode(data);
        // The game is signed. Its viewer and the standalone app are local only.
        crate::setup::release_closure_tests::sign_installed_route_capsules(data, &["gba-ucity"]);
        assert!(data
            .join("capsules")
            .join(local)
            .join("capsule.json")
            .is_file());
        assert!(!crate::setup::capsule_component_has_release_identity(
            data, local
        ));
        // An earlier version left both as pages.
        let path = data.join("capsules").join(local).join("capsule.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let page = manifest.as_object_mut().unwrap();
        for key in ["runtime_abi", "execution", "wit_interfaces"] {
            page.remove(key);
        }
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let refusal = home_launch_refusal_before_token(state, target, status).await;
        if status == StatusCode::CONFLICT {
            assert_eq!(refusal["code"], "app_is_a_web_page");
            continue;
        }
        assert_eq!(refusal["code"], "capsule_admission_refused");
        let error = refusal["error"].as_str().unwrap();
        assert!(
            error.contains(&format!("{local} is not in the signed release")),
            "{refusal}"
        );
        assert_eq!(refusal["message"], Value::Null, "nothing was changed");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_routes_only_local_component_frames_to_runtime_admission() {
    let mut home = crate::installed_release::tests::Fixture::new();
    test_state_without_source_mode(&home.data);
    home.bind_components_with_records(true);
    let data = &home.data;
    let path = data.join("capsules/documents/capsule.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let viewer = home_launch_target(data, "documents").unwrap();
    let local = ensure_home_target_package(data, "documents", false)
        .await
        .unwrap_err();
    assert!(!runtime_owns_local_frame(Some(&viewer), &local));

    manifest["role"] = json!("app");
    std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let frame = home_launch_target(data, "documents").unwrap();
    assert!(runtime_owns_local_frame(Some(&frame), &local), "{local:#}");
    assert!(
        crate::setup::admit_browser_capsule_folder(data, "documents")
            .await
            .is_err()
    );

    // A changed release is a refusal even for an otherwise eligible frame.
    std::fs::write(data.join("components.json"), b"{}").unwrap();
    let changed = ensure_home_target_package(data, "documents", false)
        .await
        .unwrap_err();
    assert!(!runtime_owns_local_frame(Some(&frame), &changed));
}

/// The status and the answer of one launch from Home's page.
#[cfg(unix)]
async fn launch_from_home(app: &Router, token: &str, target: &str) -> (StatusCode, Value) {
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri("/api/apps/home/launch")
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "target": target }).to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[cfg(unix)]
#[tokio::test]
async fn a_launch_looks_at_its_own_app_only_and_sees_every_change_to_it() {
    use crate::api::capsule_inventory::readings;
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    for name in ["first-note", "second-note"] {
        write_test_browser_capsule(dir.path(), name, "app", "A note", None);
    }
    let app = gateway_router(state);
    let token = granted_home_app_token(dir.path());
    let made = || launch_lists_made(dir.path());
    let first = readings(dir.path());

    let before = made();
    let (status, launched) = launch_from_home(&app, &token, "first-note").await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    assert_eq!(launched["role"], "app");
    assert_eq!(made() - before, 0, "no list for an installed app");
    let of_two_apps = readings(dir.path()) - first;

    // Changed between two launches.
    let path = dir.path().join("capsules/first-note/capsule.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["role"] = json!("viewer");
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let before = made();
    let (status, launched) = launch_from_home(&app, &token, "first-note").await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    assert_eq!(launched["role"], "viewer");
    assert_eq!(made() - before, 0);

    // No longer an app that can be opened, then gone altogether.
    manifest["role"] = json!("provider");
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (status, refused) = launch_from_home(&app, &token, "first-note").await;
    assert_ne!(status, StatusCode::OK, "{refused}");
    std::fs::remove_dir_all(dir.path().join("capsules/first-note")).unwrap();
    let (status, refused) = launch_from_home(&app, &token, "first-note").await;
    assert_ne!(status, StatusCode::OK, "{refused}");

    // The other one was not touched. Its launch costs no more with thirty
    // other apps in this Home than the first one did with one.
    for number in 0..30 {
        let name = format!("other-note-{number}");
        write_test_browser_capsule(dir.path(), &name, "app", "A note", None);
    }
    let first = readings(dir.path());
    let (status, _) = launch_from_home(&app, &token, "second-note").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(readings(dir.path()) - first, of_two_apps);
    assert!(
        of_two_apps <= 4,
        "components.json was read {of_two_apps} times"
    );
    // The whole list is for the desktop. It does not read more for each app.
    let first = readings(dir.path());
    assert!(home_launch_targets(dir.path()).len() >= 31);
    assert_eq!(readings(dir.path()) - first, 2);
}

/// Each launch reads the whole package of its app once, and not less.
#[cfg(unix)]
#[tokio::test]
async fn a_launch_checks_the_signed_package_once_and_the_next_one_checks_it_again() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path();
    let state = test_state_without_source_mode(data);
    crate::setup::release_closure_tests::sign_installed_route_capsules(data, &[LIBRARY_CAPSULE_ID]);
    let app = gateway_router(state);
    let token = granted_home_app_token(data);
    let checks = || crate::setup::browser_admission_judgments_under(data);
    for _ in 0..2 {
        let before = checks();
        let (status, launched) = launch_from_home(&app, &token, LIBRARY_CAPSULE_ID).await;
        assert_eq!(status, StatusCode::OK, "{launched}");
        assert_eq!(checks() - before, 1);
    }
    let manifest = data.join("capsules/library/capsule.json");
    let mut bytes = std::fs::read(&manifest).unwrap();
    bytes.push(b'\n');
    std::fs::write(manifest, bytes).unwrap();
    let (status, refused) = launch_from_home(&app, &token, LIBRARY_CAPSULE_ID).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "capsule_admission_refused");
}

/// A local component frame is not in the signed release. Its launch passes on
/// to the app Runtime, a stand-in here that starts everything; the same app as
/// a viewer is refused.
#[cfg(unix)]
#[tokio::test]
async fn only_a_local_component_frame_passes_a_refused_package_check() {
    // Signed for this very program, so that Home may start its app Runtime.
    let install = crate::binaries::InstallableRuntime::of(&std::env::current_exe().unwrap());
    let mut home = crate::installed_release::tests::Fixture::bound_to(&install.path);
    let state = test_state_without_source_mode(&home.data);
    home.bind_components_with_records(true);
    let data = home.data.clone();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(&data, bus, "local-frame").await;
    let app = gateway_router(state);
    let token = granted_home_app_token(&data);
    let path = data.join("capsules/documents/capsule.json");

    let (status, refused) = launch_from_home(&app, &token, "documents").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "capsule_admission_refused");

    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["role"] = json!("app");
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let before = launch_lists_made(&data);
    let (status, passed) = launch_from_home(&app, &token, "documents").await;
    assert_eq!(status, StatusCode::OK, "{passed}");
    assert_eq!(passed["attach_kind"], "component");
    assert_eq!(passed["launch_status"], "launched", "{passed}");
    assert_eq!(passed["opening"], "wasm-documents-instance");
    // The other apps are prepared when this one is on the screen. The page asks
    // for its picture by the name of this opening.
    let opening = passed["opening"].as_str().unwrap();
    assert!(super::gateway_home_runtime::waits_for_a_picture(
        &data, opening
    ));
    // Its check of the running program began early, and its result was used.
    // The refused launch began one as well and never came to use it.
    let steps = crate::binaries::early_admission_test_steps::of(&data);
    assert_eq!(steps, ["begun", "begun", "used"]);
    assert_eq!(launch_lists_made(&data) - before, 0);
}

/// Home answers while its updater still finishes. What a person opens then opens
/// as soon as the updater's record is gone, whatever that record says until then.
/// The desktop's own start of the app Runtime waits in the same way.
#[cfg(unix)]
#[tokio::test]
async fn an_app_opened_while_the_updater_finishes_opens_once_it_has() {
    use crate::binaries::early_admission_test_steps::of as checks_begun;
    use crate::install_transaction::{InstallTransaction, RestartPhase::*};
    use std::{os::unix::fs::PermissionsExt as _, time::Duration};
    const GENERATION: &str = "dddddddddddddddddddddddddddddddd";
    if !crate::binaries::run_isolated(
        "api::gateway::gateway_tests::an_app_opened_while_the_updater_finishes_opens_once_it_has",
    ) {
        return;
    }
    // This program, installed in a folder of its own: the record lies beside it.
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().canonicalize().unwrap().join("elastos");
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut home = crate::installed_release::tests::Fixture::bound_to(&program);
    let state = test_state_without_source_mode(&home.data);
    home.bind_components_with_records(true);
    let data = home.data.clone();
    let path = data.join("capsules/documents/capsule.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["role"] = json!("app");
    std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(&data, bus, "after-update").await;
    let app = gateway_router(state);
    let token = granted_home_app_token(&data);
    let pid = std::process::id();
    std::env::set_var("ELASTOS_UPDATE_GENERATION", GENERATION);
    let record = |phase, pid| {
        InstallTransaction::record_started_home(&data, &program, phase, GENERATION, pid)
    };

    for phase in [
        CandidateRunning,
        CandidateUndecided,
        CandidateReady,
        PreviousRunning,
        PreviousReady,
    ] {
        let journal = record(phase, pid);
        let begun = checks_begun(&data).len();
        let ensured = async {
            let request = test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/runtime/ensure")
                .header("x-elastos-home-token", &token)
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX);
            serde_json::from_slice::<Value>(&body.await.unwrap()).unwrap()
        };
        let both = async { tokio::join!(launch_from_home(&app, &token, "documents"), ensured) };
        tokio::pin!(both);
        let early = tokio::time::timeout(Duration::from_secs(1), &mut both).await;
        assert!(early.is_err(), "{phase:?}: {early:?}");
        assert_eq!(checks_begun(&data).len(), begun, "{phase:?}: not waited");
        std::fs::remove_file(journal).unwrap();
        let ((status, opened), ensured) = both.await;
        assert_eq!(status, StatusCode::OK, "{phase:?}: {opened}");
        assert_eq!(opened["launch_status"], "launched", "{phase:?}: {opened}");
        assert_eq!(ensured["running"], true, "{phase:?}: {ensured}");
    }

    // Nobody waits for the record of another start: it is refused as before.
    tokio::time::pause();
    let journal = record(CandidateReady, pid + 1);
    let asked = tokio::time::Instant::now();
    let (status, refused) = launch_from_home(&app, &token, "documents").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let said = refused["error"].as_str().unwrap();
    assert!(said.contains("controller's claimed generation"), "{said}");
    assert_eq!(asked.elapsed().as_secs(), 0);
    std::fs::remove_file(journal).unwrap();

    // An updater that takes longer: no app opens, and Home says why.
    record(CandidateReady, pid);
    let asked = tokio::time::Instant::now();
    let (status, refused) = launch_from_home(&app, &token, "documents").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    assert_eq!(
        refused,
        json!({
            "code": "home_update_finishing",
            "error": "Home is finishing the update. Try again in a moment.",
        })
    );
    assert_eq!(asked.elapsed().as_secs(), 20);
}

/// A press right after an update opens the app: the launch waits until the repair
/// has listed the app, which the updater of release 2.0.2 does not do. An app
/// that is listed opens while a repair still waits.
#[cfg(unix)]
#[tokio::test]
async fn a_launch_waits_for_the_repair_that_lists_its_app() {
    use crate::update_controller::{
        begin_signed_archive_repair_for_test, end_signed_archive_repair_for_test,
        repair_signed_archives_after_cutover, signed_archive_repair_pending, tests as controller,
    };
    // The repair of this process is one for all of its Homes.
    if !crate::binaries::run_isolated(std::thread::current().name().unwrap()) {
        return;
    }
    let program = tempfile::tempdir().unwrap();
    let binary = program.path().canonicalize().unwrap().join("runtime");
    controller::copy_of_this_program(&binary);
    let home = controller::home_with_an_app_that_an_earlier_updater_placed();
    let data = home.data.canonicalize().unwrap();
    controller::resign_installed_runtime(&data, &binary);
    let source = crate::sources::load_trusted_sources(&data).unwrap();
    let source = source.default_source().unwrap().clone();
    // The apps of the test state are not in the signed release: they stay out.
    let unsigned = tempfile::tempdir().unwrap();
    let mut state = test_state_without_source_mode(unsigned.path());
    (state.data_dir, state.cache_dir) = (data.clone(), data.clone());
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let runtime = start_fake_runtime(&data, bus, "after-update").await;
    let app = gateway_router(state);
    let token = granted_home_app_token(&data);
    let name = controller::PLACED_APP;
    let folder = data.join("capsules").join(name);
    let listed = || crate::setup::recorded_install_cid(&data, &folder);
    assert_eq!(listed(), None);

    begin_signed_archive_repair_for_test(&data);
    let press = launch_from_home(&app, &token, name);
    tokio::pin!(press);
    let early = tokio::time::timeout(std::time::Duration::from_secs(5), &mut press).await;
    assert!(early.is_err(), "it did not wait for the repair: {early:?}");
    assert!(runtime.launch_requests.lock().await.is_empty());
    repair_signed_archives_after_cutover(&data, &binary, &source)
        .await
        .unwrap();
    assert_eq!(listed(), crate::stage_cmd::bundle_cid(&folder).ok());
    let (status, opened) = press.await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["launch_status"], "launched", "{opened}");

    begin_signed_archive_repair_for_test(&data);
    // Less than the wait for a repair, so an app that waits fails here.
    let limit = std::time::Duration::from_secs(30);
    let (status, opened) = tokio::time::timeout(limit, launch_from_home(&app, &token, name))
        .await
        .expect("a listed app waited for the repair");
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["launch_status"], "launched", "{opened}");
    assert!(signed_archive_repair_pending(&data));
    end_signed_archive_repair_for_test(&data);
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_reports_package_refusal_for_an_unavailable_platform() {
    let home = tempfile::tempdir().unwrap();
    let state = test_state_without_source_mode(home.path());
    activate_test_capsule(home.path(), "unavailable");
    let refusal =
        home_launch_refusal_before_token(state, "unavailable", StatusCode::CONFLICT).await;
    assert_eq!(refusal["code"], "launch_package_refused");
    assert!(
        refusal["error"]
            .as_str()
            .unwrap()
            .contains("capsule component 'unavailable' is not available for"),
        "{refusal}"
    );
}

// Real CIDs that pass cid crate validation
const TEST_CIDV0: &str = "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG";
const TEST_CIDV1: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
const GBA_EMULATOR_CAPSULE_ID: &str = "gba-emulator";

fn test_browser_request(host: &'static str, origin: &'static str) -> axum::http::request::Builder {
    let request = Request::builder()
        .header(HOST, host)
        .header("origin", origin)
        .header("x-elastos-home-desktop", HOME_DESK_SHELL_ID);
    if origin == "null" {
        request
    } else {
        request
            .header("sec-fetch-site", "same-origin")
            .header("referer", format!("{origin}/home/"))
    }
}

fn owner_cli_home_launch_grant(data_dir: &std::path::Path, owner: &TestPasskeyAuthority) -> String {
    let context = home_launch_token_context_from_parts(
        data_dir,
        &owner.principal_id,
        &owner.session_id,
        Some(&owner.proof_binding_id),
        &owner.grant_id,
    )
    .unwrap();
    issue_home_cli_launch_grant_for_context(data_dir, &context).unwrap()
}

/// The owner's yes to this one command about Home's keys.
#[cfg(all(unix, feature = "passphrase-unlock"))]
fn owner_key_command_grant(
    data_dir: &std::path::Path,
    owner: &TestPasskeyAuthority,
    command: KeyCommand,
) -> String {
    let context = home_launch_token_context_from_parts(
        data_dir,
        &owner.principal_id,
        &owner.session_id,
        Some(&owner.proof_binding_id),
        &owner.grant_id,
    )
    .unwrap();
    issue_home_projection_launch_token_with_context(
        data_dir,
        &command.resource(data_dir).unwrap(),
        gateway_home_token::KEY_COMMAND_ACTOR,
        &context,
    )
    .unwrap()
}

fn agent_home_token(data_dir: &std::path::Path) -> String {
    let agent = crate::auth::valid_agent::plant(data_dir);
    let now = crate::auth::now_ts();
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: "grant:home-launch-agent".to_string(),
        session_id: "session:home-launch-agent".to_string(),
        principal_did: None,
        principal_id: agent.principal_id,
        proof_binding_id: agent.proof_binding_id,
        issued_at: now,
        expires_at: now + 600,
        apps: vec![HOME_CAPSULE_ID.to_string()],
    };
    crate::auth::plant_session_grant(data_dir, grant.clone());
    issue_home_launch_token_for_auth_grant(data_dir, HOME_CAPSULE_ID, &grant).unwrap()
}

/// Reads Home events once from `cursor` and reports whether Inbox changed.
async fn home_inbox_changed(app: &Router, home_token: &str, cursor: &mut String) -> bool {
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .uri(format!("/api/apps/home/events?wait_ms=0&cursor={cursor}"))
        .header("x-elastos-home-token", home_token)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    *cursor = body["cursor"].as_str().unwrap().to_string();
    body["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["kind"] == "inbox.changed" && event["scope"] == "inbox")
}

/// The notifications Home's badge counts and its notification reads.
async fn home_summary_notifications(app: &Router, home_token: &str) -> Value {
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .uri("/api/apps/home/summary")
        .header("x-elastos-home-token", home_token)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice::<Value>(&bytes).unwrap()["notifications"].clone()
}

/// Home notification entries of `kind`.
fn home_entries_of_kind(notifications: &Value, kind: &str) -> Vec<Value> {
    notifications["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == kind)
        .cloned()
        .collect()
}

// These fixtures exercise effects after the owner has granted internet. Default
// state and the #559 journey tests start without consent and use the real Inbox.
fn granted_browser_internet(data: &std::path::Path) -> Arc<BrowserInternetService> {
    let Some(owner) = crate::auth::list_passkey_principals(data)
        .unwrap()
        .into_iter()
        .find(crate::auth::is_admin)
    else {
        return Arc::new(BrowserInternetService::default());
    };
    gateway_browser_internet::granted_fixture(data, &owner.principal_id, &owner.proof_binding_id)
}

pub(in crate::api) fn test_state(cache_dir: &std::path::Path) -> GatewayState {
    gateway_state_from_seed(cache_dir, true)
}

/// The same Home on a node of its own that reaches no other one: it can look
/// for published apps, and there are none.
#[cfg(unix)]
pub(in crate::api) async fn with_a_node(
    state: GatewayState,
) -> (GatewayState, crate::carrier::CarrierNode) {
    let home = state.data_dir.clone();
    let (key, did) = elastos_identity::load_or_create_did(&home).unwrap();
    let node = crate::carrier::start_isolated_carrier_node_with_registry(&key, &did, home, None);
    let node = node.await.unwrap();
    let carrier_endpoint = Some(node.endpoint.clone());
    let state = GatewayState {
        carrier_endpoint,
        ..state
    };
    (state, node)
}

/// Publisher-trust proves a refused approval writes no config. That caller
/// does not opt the Home into source mode.
fn test_state_without_source_mode(cache_dir: &std::path::Path) -> GatewayState {
    gateway_state_from_seed(cache_dir, false)
}

fn gateway_state_from_seed(cache_dir: &std::path::Path, source_mode: bool) -> GatewayState {
    seed_test_browser_capsules(cache_dir);
    if source_mode {
        opt_in_source_dev_mode(cache_dir);
    }
    GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

/// The local content backend: it answers only the (CID, exact path) pairs it
/// holds and, like ipfs-provider, refuses a whole read past its request's
/// `whole_max_bytes`. It records each whole read's requested limit.
#[derive(Default)]
struct LocalStoreFixture {
    files: HashMap<(String, String), Vec<u8>>,
    whole_limits: std::sync::Mutex<Vec<Option<u64>>>,
}

#[async_trait::async_trait]
impl Provider for LocalStoreFixture {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn name(&self) -> &'static str {
        "local-store-fixture"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let cid = request.get("cid").and_then(Value::as_str).unwrap_or("");
        let path = request.get("path").and_then(Value::as_str).unwrap_or("");
        if request["op"] != "cat" {
            return Ok(json!({"status": "error", "code": "unsupported", "message": "cat only"}));
        }
        let limit = request.get("whole_max_bytes").and_then(Value::as_u64);
        self.whole_limits.lock().unwrap().push(limit);
        Ok(match self.files.get(&(cid.to_string(), path.to_string())) {
            Some(bytes) if limit.is_some_and(|limit| bytes.len() as u64 > limit) => json!({
                "status": "error", "code": "cat_failed",
                "message": format!("content exceeds the whole-content limit of {} bytes", limit.unwrap()),
            }),
            Some(bytes) => json!({"status": "ok", "data": {
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            }}),
            None => {
                json!({"status": "error", "code": "not_found",
                    "message": "block was not found locally (offline)"})
            }
        })
    }
}

/// An availability holder that answers every read with its own bytes.
#[derive(Default)]
struct HolderFixture {
    reads: std::sync::atomic::AtomicUsize,
}

const HOLDER_BYTES: &[u8] = b"holder bytes";

#[async_trait::async_trait]
impl Provider for HolderFixture {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["availability"]
    }

    fn name(&self) -> &'static str {
        "holder-fixture"
    }

    async fn send_raw(&self, _request: &Value) -> Result<Value, ProviderError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(json!({"status": "ok", "data": {
            "data": base64::engine::general_purpose::STANDARD.encode(HOLDER_BYTES),
        }}))
    }
}

/// Makes the gateway at `dir` a node that serves publisher content (a seed):
/// only a seed answers the raw CID routes to callers without a session.
fn serve_as_seed(dir: &std::path::Path) {
    crate::carrier::tests::serve_as_seed(dir);
}

/// Gateway state over the real Content provider, a local store holding
/// `local_files` (CID, exact path, bytes), and a holder that answers every read.
async fn verified_store_state(
    dir: &std::path::Path,
    local_files: &[(&str, &str, &[u8])],
) -> (GatewayState, Arc<HolderFixture>) {
    let (state, holder, _store) = local_store_state(dir, local_files).await;
    (state, holder)
}

async fn local_store_state(
    dir: &std::path::Path,
    local_files: &[(&str, &str, &[u8])],
) -> (GatewayState, Arc<HolderFixture>, Arc<LocalStoreFixture>) {
    let registry = Arc::new(ProviderRegistry::new());
    let store = Arc::new(LocalStoreFixture {
        files: local_files
            .iter()
            .map(|(cid, path, bytes)| ((cid.to_string(), path.to_string()), bytes.to_vec()))
            .collect(),
        ..Default::default()
    });
    registry
        .register_sub_provider("ipfs", store.clone())
        .await
        .unwrap();
    let holder = Arc::new(HolderFixture::default());
    crate::provider_claims::replace_builtin(&registry, "test", holder.clone())
        .await
        .expect("test provider claim");
    let content = Arc::new(crate::content::ContentProvider::new(
        dir.join("content-data"),
        Arc::downgrade(&registry),
    ));
    crate::provider_claims::replace_builtin(&registry, "test", content.clone())
        .await
        .expect("test provider claim");
    registry
        .register_sub_provider("content", content)
        .await
        .unwrap();
    let mut state = test_state(dir);
    state.provider_registry = Some(registry);
    (state, holder, store)
}

#[tokio::test]
async fn gateway_allows_opaque_capsule_preflight_without_granting_unrelated_origins() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let preflight = |origin: &'static str| {
        Request::builder()
            .method("OPTIONS")
            .uri("/api/apps/home/state")
            .header("origin", origin)
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "content-type,x-elastos-home-token",
            )
            .body(Body::empty())
            .unwrap()
    };

    let allowed = app.clone().oneshot(preflight("null")).await.unwrap();
    assert_eq!(allowed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        allowed
            .headers()
            .get("access-control-allow-origin")
            .and_then(|value| value.to_str().ok()),
        Some("null")
    );
    assert!(allowed
        .headers()
        .get("access-control-allow-headers")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("x-elastos-home-token")));

    let denied = app
        .oneshot(preflight("https://evil.example"))
        .await
        .unwrap();
    assert!(denied
        .headers()
        .get("access-control-allow-origin")
        .is_none());
}

#[tokio::test]
async fn opaque_capsule_step_up_preflight_keeps_approval_routes_and_origins_bound() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    for path in [
        "/api/apps/system/access/guest-registration",
        "/api/apps/system/community/presence",
        "/api/auth/passkeys/proof:test/promote-admin",
        "/api/auth/passkeys/proof:test/demote-guest",
        "/api/auth/passkeys/proof:test/revoke",
        "/api/apps/chat-room/requests/test/approve",
    ] {
        for (origin, allowed) in [("null", true), ("https://evil.example", false)] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("OPTIONS")
                        .uri(path)
                        .header("origin", origin)
                        .header("access-control-request-method", "POST")
                        .header(
                            "access-control-request-headers",
                            "content-type,x-elastos-home-token,x-elastos-step-up-token",
                        )
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            if allowed {
                assert_eq!(response.status(), StatusCode::NO_CONTENT, "{path}");
                let headers = response.headers()["access-control-allow-headers"]
                    .to_str()
                    .unwrap();
                assert!(
                    headers
                        .split(',')
                        .any(|header| header.trim() == "x-elastos-step-up-token"),
                    "{path}: {headers}"
                );
            } else {
                assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
                assert!(
                    response
                        .headers()
                        .get("access-control-allow-origin")
                        .is_none(),
                    "{path}"
                );
            }
        }
    }
}

#[tokio::test]
async fn direct_delivery_profile_preflight_keeps_the_released_header_names_and_authority() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let path = "/api/apps/chat-room/direct/conversations/fixture/messages?retry_details=true";
    let requested = ["content-type", "x-elastos-home-token"];
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri(path)
                .header("origin", "null")
                .header("access-control-request-method", "GET")
                .header("access-control-request-headers", requested.join(","))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()["access-control-allow-origin"], "null");
    let allowed = response.headers()["access-control-allow-headers"]
        .to_str()
        .unwrap();
    for name in requested {
        assert!(
            allowed
                .split(',')
                .any(|item| item.trim().eq_ignore_ascii_case(name)),
            "missing requested header {name}"
        );
    }
    // Accept's token-only media parameter is CORS-safelisted. It changes the
    // requested representation and carries no Home authority of its own.
    let response = app
        .oneshot(
            Request::builder()
                .uri(path)
                .header("origin", "null")
                .header(
                    "accept",
                    "application/json;elastos-direct-delivery-details=1",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        response.status().is_client_error(),
        "content negotiation cannot grant authority"
    );
}

async fn documents_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    crate::provider_claims::replace_builtin(
        &registry,
        "test",
        Arc::new(crate::documents::DocumentsProvider::new(
            cache_dir.to_path_buf(),
            Arc::downgrade(&registry),
        )),
    )
    .await
    .expect("test provider claim");
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn library_test_state(cache_dir: &std::path::Path) -> GatewayState {
    library_test_state_with_content(cache_dir, true).await
}

async fn library_test_state_without_content(cache_dir: &std::path::Path) -> GatewayState {
    library_test_state_with_content(cache_dir, false).await
}

async fn library_external_provider_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("content", Arc::new(MockContentProvider { counted: false }))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "object",
            Arc::new(MockExternalObjectProvider {
                data_dir: cache_dir.to_path_buf(),
            }),
        )
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn library_webspace_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider(
            "object",
            Arc::new(MockExternalObjectProvider {
                data_dir: cache_dir.to_path_buf(),
            }),
        )
        .await
        .unwrap();
    crate::provider_claims::replace_builtin(
        &registry,
        "test",
        Arc::new(MockWebSpaceProvider::default()),
    )
    .await
    .expect("test provider claim");
    crate::provider_claims::replace_builtin(
        &registry,
        "test",
        Arc::new(MockWebSpaceAdapterProvider),
    )
    .await
    .expect("test provider claim");
    crate::provider_claims::replace_builtin(
        &registry,
        "test",
        Arc::new(MockOperatorWebSpaceAdapterProvider),
    )
    .await
    .expect("test provider claim");
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

struct UnmountedWebSpaceProvider;

#[async_trait::async_trait]
impl Provider for UnmountedWebSpaceProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "webspace resource is not configured".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }

    fn name(&self) -> &'static str {
        "webspace-provider"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let op = request
            .get("op")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let path = request
            .get("path")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        if path == "localhost://WebSpaces/Operator"
            || path.starts_with("localhost://WebSpaces/Operator/")
        {
            let code = match op {
                "list" => "list_failed",
                "read" => "read_failed",
                _ => "stat_failed",
            };
            return Ok(json!({
                "status": "error",
                "code": code,
                "message": "unknown WebSpace moniker: Operator"
            }));
        }
        Err(ProviderError::Provider(
            "webspace-provider is not configured".into(),
        ))
    }
}

async fn library_unmounted_operator_webspace_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    crate::provider_claims::replace_builtin(&registry, "test", Arc::new(UnmountedWebSpaceProvider))
        .await
        .expect("test provider claim");
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
        browser_internet: Default::default(),
        walletconnect: Default::default(),
    }
}

async fn library_test_state_with_content(
    cache_dir: &std::path::Path,
    with_content: bool,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    if with_content {
        registry
            .register_sub_provider("content", Arc::new(MockContentProvider { counted: false }))
            .await
            .unwrap();
    }
    registry
        .register_sub_provider(
            "object",
            Arc::new(crate::library::ObjectProvider::new(
                cache_dir.to_path_buf(),
                Arc::downgrade(&registry),
            )),
        )
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn chain_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("chain", Arc::new(MockChainProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn content_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("content", Arc::new(MockContentProvider { counted: false }))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn net_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn net_exit_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider("exit", Arc::new(MockExitProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

/// A Linux ARM64 Home opens Browser only after `elastos setup --browser`
/// admitted its native Engine. Browser route fixtures model that finished
/// setup with a signed native supervisor that reports host capability. Runtime
/// still checks KVM, the signed release and the probe on every open.
fn install_browser_home_fixture(data: &std::path::Path) {
    install_linux_arm64_browser_supervisor(data);
    #[cfg(unix)]
    install_browser_host_programs(data);
    crate::setup::install_signed_browser_vm_image_fixture(data);
}

/// The host programs of the release and a selection that names them, as setup
/// leaves them behind. The image fixture then signs the rows. An Engine is
/// asked nothing without them.
#[cfg(unix)]
fn install_browser_host_programs(data: &std::path::Path) {
    let platform = crate::setup::detect_platform();
    let path = data.join("components.json");
    let mut components: Value = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
        Err(_) => json!({"external": {}, "profiles": {}}),
    };
    let programs = [
        "browser-vm-engine-supervisor",
        "browser-vz-engine-supervisor",
        "turnserver",
        "python3",
        "debugfs",
    ];
    std::fs::create_dir_all(data.join("bin")).unwrap();
    std::fs::create_dir_all(data.join("config")).unwrap();
    for name in programs {
        if components["external"][name]["platforms"][platform.as_str()]["extract_path"].is_string()
        {
            continue; // The test unpacked this one with files beside its program.
        }
        let place = format!("bin/{name}");
        if !data.join(&place).exists() {
            crate::test_support::write_from_child(&data.join(&place), name.as_bytes(), 0o755);
        }
        let bytes = std::fs::read(data.join(&place)).unwrap();
        components["external"][name] = json!({"platforms": {(platform.as_str()): {
            "release_path": name, "install_path": place, "size": bytes.len(),
            "cid": crate::installed_release::tests::raw_cid(&bytes),
            "checksum": format!("sha256:{}", hex::encode(Sha256::digest(&bytes)))
        }}});
    }
    components["profiles"]["browser-host"] = json!({"components": programs});
    std::fs::write(path, serde_json::to_vec(&components).unwrap()).unwrap();
    let own = |name: &str| data.join("bin").join(name);
    let selection = json!({"adapters": [{"id": "fixture-engine", "kind": "chromium_microvm",
    "display_modes": ["webrtc_remote_display"], "supervisor": {
        "program": own("browser-vm-engine-supervisor"), "env": {
            "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": own("browser-vz-engine-supervisor"),
            "ELASTOS_BROWSER_VM_DATA_DIR": data,
            "ELASTOS_BROWSER_VM_PLATFORM": platform,
            "ELASTOS_BROWSER_VM_PYTHON": own("python3"),
            "ELASTOS_BROWSER_VM_TURN_PROGRAM": own("turnserver"),
            "ELASTOS_DEBUGFS_BIN": own("debugfs"),
        }}}]});
    std::fs::write(
        data.join("config/browser-engine-adapter.json"),
        serde_json::to_vec(&selection).unwrap(),
    )
    .unwrap();
}

/// For a Browser Home built without the image fixture: a Linux ARM64 Home
/// still needs the finished setup; every other host stays as it was.
fn install_linux_arm64_browser_setup(data: &std::path::Path) {
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        install_browser_home_fixture(data);
    }
}

/// Adds the native supervisor and its `components.json` row; the image
/// fixture then signs that row into the release.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn install_linux_arm64_browser_supervisor(data: &std::path::Path) {
    use sha2::Digest as _;
    let platform = crate::setup::detect_platform();
    let supervisor = data.join("bin/browser-vz-engine-supervisor");
    std::fs::create_dir_all(supervisor.parent().unwrap()).unwrap();
    let script = b"#!/bin/sh\nprintf '%s\\n' '{\"schema\":\"elastos.browser.vm-host-capabilities/v1\",\"available\":true}'\n";
    crate::test_support::write_from_child(&supervisor, script, 0o755);
    let path = data.join("components.json");
    let mut components: serde_json::Value = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
        Err(_) => serde_json::json!({"external":{},"profiles":{}}),
    };
    components["external"]["browser-vz-engine-supervisor"] = serde_json::json!({
        "install_path": "bin/browser-vz-engine-supervisor",
        "platforms": {(platform): {
            "install_path": "bin/browser-vz-engine-supervisor",
            "checksum": format!("sha256:{}", hex::encode(sha2::Sha256::digest(script)))
        }}
    });
    std::fs::write(&path, serde_json::to_vec(&components).unwrap()).unwrap();
}

#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
fn install_linux_arm64_browser_supervisor(_data: &std::path::Path) {}

async fn browser_engine_test_state(cache_dir: &std::path::Path) -> GatewayState {
    let state = net_exit_test_state(cache_dir).await;
    install_browser_home_fixture(cache_dir);
    let registry = state.provider_registry.as_ref().unwrap().clone();
    registry
        .register_sub_provider("browser-engine", Arc::new(MockBrowserEngineProvider))
        .await
        .unwrap();
    state
}

async fn browser_engine_attached_test_state(cache_dir: &std::path::Path) -> GatewayState {
    browser_engine_attached_test_state_with_relay(cache_dir, None, true).await
}

/// Test-only recorder for Browser provider calls.
///
/// The mock path appends the exact call before publishing the new
/// committed count, so a waiter that observes a count can always read the calls
/// that produced it. Waiting on the published count is a notification rather
/// than a spin budget, which matters under `start_paused` runtimes: a yield spin
/// keeps the runtime busy and stops Tokio from auto-advancing the paused clock.
#[derive(Clone)]
struct BrowserCallRecorder {
    calls: Arc<TokioMutex<Vec<serde_json::Value>>>,
    committed: Arc<tokio::sync::watch::Sender<usize>>,
}

type BrowserCloseCallRecorder = BrowserCallRecorder;
type BrowserReconciliationCallRecorder = BrowserCallRecorder;

impl BrowserCallRecorder {
    fn new() -> Self {
        Self {
            calls: Arc::new(TokioMutex::new(Vec::new())),
            committed: Arc::new(tokio::sync::watch::channel(0).0),
        }
    }

    /// Appends the exact call, then publishes the new committed count. Returns
    /// the number of calls recorded so far, including this one.
    async fn record(&self, call: serde_json::Value) -> usize {
        let committed = {
            let mut calls = self.calls.lock().await;
            calls.push(call);
            calls.len()
        };
        self.committed.send_replace(committed);
        committed
    }

    async fn snapshot(&self) -> Vec<serde_json::Value> {
        self.calls.lock().await.clone()
    }

    fn count(&self) -> usize {
        *self.committed.borrow()
    }

    async fn wait_for_count(&self, expected: usize) {
        let mut committed = self.committed.subscribe();
        loop {
            if *committed.borrow_and_update() >= expected {
                return;
            }
            committed
                .changed()
                .await
                .expect("Browser provider-call recorder must remain available");
        }
    }
}

async fn browser_engine_reconciliation_test_state(
    cache_dir: &std::path::Path,
    failure: MockDispatchedBrowserLaunchFailure,
) -> (
    GatewayState,
    BrowserCloseCallRecorder,
    BrowserReconciliationCallRecorder,
) {
    let exit = MockAttachedExitProvider {
        relay_ipc_path: None,
        stream_id: mock_attached_stream_id(cache_dir),
    };
    browser_engine_reconciliation_test_state_with_exit(cache_dir, failure, Arc::new(exit)).await
}

async fn browser_engine_reconciliation_test_state_with_exit(
    cache_dir: &std::path::Path,
    failure: MockDispatchedBrowserLaunchFailure,
    exit: Arc<dyn Provider>,
) -> (
    GatewayState,
    BrowserCloseCallRecorder,
    BrowserReconciliationCallRecorder,
) {
    seed_source_browser_capsules(cache_dir);
    install_browser_home_fixture(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry.register_sub_provider("exit", exit).await.unwrap();
    let close_calls = BrowserCloseCallRecorder::new();
    let reconciliation_calls = BrowserReconciliationCallRecorder::new();
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(MockReconciliatingBrowserEngineProvider {
                failure,
                effect: TokioMutex::new(None),
                launch_calls: std::sync::atomic::AtomicUsize::new(0),
                close_calls: close_calls.clone(),
                reconciliation_calls: reconciliation_calls.clone(),
            }),
        )
        .await
        .unwrap();
    (
        GatewayState {
            provider_registry: Some(registry),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: granted_browser_internet(cache_dir),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: cache_dir.to_path_buf(),
            data_dir: cache_dir.to_path_buf(),
        },
        close_calls,
        reconciliation_calls,
    )
}

struct MockExitClosePlan {
    close_calls: BrowserCloseCallRecorder,
    close_failures: usize,
    close_hangs: usize,
    close_started: Option<Arc<tokio::sync::Notify>>,
}

async fn browser_engine_retrying_close_test_state(
    cache_dir: &std::path::Path,
    engine_close_calls: Arc<TokioMutex<Vec<serde_json::Value>>>,
    failure: MockBrowserEngineCloseFailure,
    engine_close_failures: usize,
    exit_close: Option<MockExitClosePlan>,
    ownership: Option<Arc<MockBrowserOwnershipCounts>>,
) -> GatewayState {
    let carrier_endpoint = if exit_close.is_some() {
        Some(
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .bind()
                .await
                .unwrap(),
        )
    } else {
        None
    };
    let mut state = browser_engine_cleanup_test_state(
        cache_dir,
        engine_close_calls,
        failure,
        engine_close_failures,
        exit_close,
        ownership,
    )
    .await;
    state.carrier_endpoint = carrier_endpoint;
    state
}

// Cleanup calls the mock Exit directly. Only route tests that open a Browser
// through Carrier need a bound endpoint.
async fn browser_engine_cleanup_test_state(
    cache_dir: &std::path::Path,
    engine_close_calls: Arc<TokioMutex<Vec<serde_json::Value>>>,
    failure: MockBrowserEngineCloseFailure,
    engine_close_failures: usize,
    exit_close: Option<MockExitClosePlan>,
    ownership: Option<Arc<MockBrowserOwnershipCounts>>,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    install_browser_home_fixture(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    if let Some(exit_close) = exit_close {
        let provider: Arc<dyn Provider> = Arc::new(
            MockRemoteCarrierExitProvider::with_close_behavior(exit_close, ownership.clone()),
        );
        registry
            .register_sub_provider("exit", provider)
            .await
            .unwrap();
    } else {
        registry
            .register_sub_provider(
                "exit",
                Arc::new(MockAttachedExitProvider {
                    relay_ipc_path: None,
                    stream_id: mock_attached_stream_id(cache_dir),
                }),
            )
            .await
            .unwrap();
    }
    let engine_provider: Arc<dyn Provider> = match ownership {
        Some(ownership) => Arc::new(MockRetryingBrowserEngineProvider::with_ownership(
            engine_close_calls,
            failure,
            engine_close_failures,
            ownership,
        )),
        None => Arc::new(MockRetryingBrowserEngineProvider::new(
            engine_close_calls,
            failure,
            engine_close_failures,
        )),
    };
    registry
        .register_sub_provider("browser-engine", engine_provider)
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn browser_engine_policy_blocked_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    install_browser_home_fixture(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider("exit", Arc::new(MockPolicyBlockedExitProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", Arc::new(MockBrowserEngineProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn browser_engine_remote_carrier_exit_test_state(
    cache_dir: &std::path::Path,
) -> GatewayState {
    browser_engine_remote_carrier_exit_test_state_with_close_calls(
        cache_dir,
        BrowserCloseCallRecorder::new(),
    )
    .await
}

async fn browser_engine_remote_carrier_exit_test_state_with_close_calls(
    cache_dir: &std::path::Path,
    close_calls: BrowserCloseCallRecorder,
) -> GatewayState {
    browser_engine_remote_carrier_exit_test_state_with_close_failures(cache_dir, close_calls, 0)
        .await
}

async fn browser_engine_remote_carrier_exit_test_state_with_close_failures(
    cache_dir: &std::path::Path,
    close_calls: BrowserCloseCallRecorder,
    close_failures: usize,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    install_browser_home_fixture(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(MockRemoteCarrierExitProvider::with_close_failures(
                close_calls,
                close_failures,
            )),
        )
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", Arc::new(MockBrowserEngineProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        // This fixture represents an attached Runtime, which owns the endpoint
        // required by the authenticated remote Exit stream path.
        carrier_endpoint: Some(
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .bind()
                .await
                .unwrap(),
        ),
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn rejecting_browser_engine_remote_carrier_exit_test_state_with_close_calls(
    cache_dir: &std::path::Path,
    close_calls: BrowserCloseCallRecorder,
) -> GatewayState {
    rejecting_browser_engine_remote_carrier_exit_test_state_with_close_failures(
        cache_dir,
        close_calls,
        0,
    )
    .await
}

async fn rejecting_browser_engine_remote_carrier_exit_test_state_with_close_failures(
    cache_dir: &std::path::Path,
    close_calls: BrowserCloseCallRecorder,
    close_failures: usize,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    install_browser_home_fixture(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(MockRemoteCarrierExitProvider::with_close_failures(
                close_calls,
                close_failures,
            )),
        )
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(MockRejectingBrowserEngineProvider),
        )
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        // This fixture represents an attached Runtime, which owns the endpoint
        // required by the authenticated remote Exit stream path.
        carrier_endpoint: Some(
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .bind()
                .await
                .unwrap(),
        ),
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn malformed_browser_summary_test_state(cache_dir: &std::path::Path) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    install_linux_arm64_browser_setup(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockMalformedNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider("exit", Arc::new(MockMalformedExitProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(MockMalformedBrowserEngineProvider),
        )
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn browser_engine_attached_test_state_with_relay(
    cache_dir: &std::path::Path,
    relay_ipc_path: Option<String>,
    install_image: bool,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    if install_image {
        install_browser_home_fixture(cache_dir);
    }
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(MockAttachedExitProvider {
                relay_ipc_path,
                stream_id: mock_attached_stream_id(cache_dir),
            }),
        )
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", Arc::new(MockBrowserEngineProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn wallet_test_state(cache_dir: &std::path::Path) -> GatewayState {
    wallet_test_state_with_provider(cache_dir, MockWalletProvider::default()).await
}

async fn wallet_test_state_with_provider(
    cache_dir: &std::path::Path,
    provider: MockWalletProvider,
) -> GatewayState {
    wallet_test_state_with_shared_provider(cache_dir, Arc::new(provider)).await
}

async fn wallet_test_state_with_observer(
    cache_dir: &std::path::Path,
) -> (GatewayState, Arc<RecordingWalletProvider>) {
    let fixture =
        wallet_test_state_with_recording_provider(cache_dir, MockWalletProvider::default()).await;
    #[cfg(unix)]
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        cache_dir,
        &[SYSTEM_CAPSULE_ID, "wallet"],
    );
    fixture
}

async fn wallet_test_state_with_recording_provider(
    cache_dir: &std::path::Path,
    wallet_provider: MockWalletProvider,
) -> (GatewayState, Arc<RecordingWalletProvider>) {
    let provider = Arc::new(RecordingWalletProvider::new(wallet_provider));
    let state = wallet_test_state_with_shared_provider(cache_dir, provider.clone()).await;
    (state, provider)
}

async fn wallet_test_state_with_shared_provider(
    cache_dir: &std::path::Path,
    provider: Arc<dyn Provider>,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("wallet", provider)
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn wallet_chain_test_state(cache_dir: &std::path::Path) -> GatewayState {
    wallet_chain_test_state_with_wallet_provider(cache_dir, MockWalletProvider::default()).await
}

async fn wallet_chain_test_state_with_wallet_provider(
    cache_dir: &std::path::Path,
    wallet_provider: MockWalletProvider,
) -> GatewayState {
    wallet_chain_test_state_with_shared_wallet_provider(cache_dir, Arc::new(wallet_provider)).await
}

async fn wallet_chain_test_state_with_observer(
    cache_dir: &std::path::Path,
) -> (GatewayState, Arc<RecordingWalletProvider>) {
    wallet_chain_test_state_with_recording_wallet_provider(cache_dir, MockWalletProvider::default())
        .await
}

async fn wallet_chain_test_state_with_recording_wallet_provider(
    cache_dir: &std::path::Path,
    wallet_provider: MockWalletProvider,
) -> (GatewayState, Arc<RecordingWalletProvider>) {
    let provider = Arc::new(RecordingWalletProvider::new(wallet_provider));
    let state =
        wallet_chain_test_state_with_shared_wallet_provider(cache_dir, provider.clone()).await;
    (state, provider)
}

async fn wallet_chain_test_state_with_shared_wallet_provider(
    cache_dir: &std::path::Path,
    wallet_provider: Arc<dyn Provider>,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    // The mock private store here cannot export a CAR, so a mint's public
    // metadata step is stood in; the `public_` creator-tail tests clear it.
    crate::public_metadata_publisher::test_seams::stand_in(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("wallet", wallet_provider)
        .await
        .unwrap();
    registry
        .register_sub_provider("chain", Arc::new(MockChainProvider))
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

include!("support_providers.rs");
include!("support_runtime.rs");

#[cfg(all(unix, feature = "prototype-agents"))]
mod agent_host_wait;

/// A consumed passkey step-up leaves a file under the auth root. Absent means unspent.
fn step_up_was_spent(data_dir: &std::path::Path) -> bool {
    let root = crate::auth::auth_state_path(data_dir)
        .unwrap()
        .parent()
        .unwrap()
        .join("passkey-step-up")
        .join("consumed");
    root.is_dir() && std::fs::read_dir(root).unwrap().any(|entry| entry.is_ok())
}

#[cfg(all(unix, feature = "prototype-agents"))]
mod agent_launch;
mod agent_plan;
#[cfg(all(unix, feature = "prototype-agents"))]
mod agent_plane;
mod agent_routes;
#[cfg(all(unix, feature = "prototype-agents"))]
mod agent_same_id;
mod app_pass;
mod app_pass_sale;
#[cfg(unix)]
mod app_services;
mod assistant_workspace_v2;
#[cfg(unix)]
mod browser_app;
mod browser_profile;
mod browser_reconciliation;
mod buy_offer;
mod buy_offer_fork;
mod cli_mint;
mod collaboration_presence;
mod content_sandbox;
mod creator_channels;
#[cfg(unix)]
mod creator_pending_terms;
pub(in crate::api) mod cs_child_saves;
#[cfg(unix)]
mod custody;
mod documents;
mod esp;
mod fee_replacement_route;
mod file_viewer;
#[cfg(unix)]
mod found_app_installs;
mod frontdoor;
#[path = "../gateway_browser_route_tests.rs"]
mod gateway_browser_route_tests;
mod gba;
#[cfg(unix)]
mod guest_leaves;
mod home_agent;
mod home_authority_inventory;
#[cfg(unix)]
mod home_away;
mod home_desk;
mod home_held_authority;
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod home_key_store;
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod home_lock;
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod home_opens_itself;
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod home_passphrase;
pub(in crate::api) mod home_system;
#[cfg(unix)]
mod home_tab;
mod home_view;
mod identity_key;
mod inbox_audit_rows;
#[cfg(unix)]
mod inbox_service;
mod inspect;
mod launch_open;
mod launch_reads;
mod library;
#[cfg(unix)]
mod library_service;
mod listing_object;
mod market_directory;
mod marketplace;
mod model;
#[cfg(target_os = "macos")]
mod model_installed_fixture;
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod one_sign_in;
#[cfg(unix)]
mod outside_services;
mod owned_copies;
#[cfg(unix)]
mod person_move;
#[cfg(unix)]
pub(crate) mod provider_install;
#[cfg(unix)]
mod provider_route;
#[cfg(unix)]
mod public_ipfs;
mod r3_stored_roots;
mod r8c_child_rows;
pub(in crate::api) mod r8d_passkey_rows;
mod recovery;
#[cfg(unix)]
mod release_left_out;
#[cfg(unix)]
mod remote_engine;
mod remote_model;
#[cfg(unix)]
pub(in crate::api) mod resident_launch;
mod rights;
mod room;
mod s5_fences;
#[cfg(test)]
pub(crate) mod seams;
mod site_publication;
#[cfg(unix)]
mod sm_auth_ends;
mod webspace_offers;
// AUDIT-REPRO J2 (red tests, no fix).
mod audit_j2_catalog;
mod stab_s2_member_share_link_import;
mod stab_s2_share_link_import;
mod stab_s3_listing_access;
mod stab_s4_cover_reads;
mod stab_s5_buy_offer_no_wallet_account;
mod wallet;
#[cfg(all(unix, feature = "passphrase-unlock"))]
pub(super) mod wallet_key_custody;
#[cfg(all(unix, feature = "passphrase-unlock"))]
mod wallet_migration;
#[cfg(unix)]
mod wallet_signed_owner;
mod wallet_signin;

#[path = "../gateway_home_update/tests.rs"]
mod home_update;
#[cfg(unix)]
mod tests;

/// Each of the three mappers answers the held-root refusal with 403 and the
/// bare text, including under the path context `home_state_write_error` puts
/// on a refused Home state save.
#[tokio::test]
async fn kept_elsewhere_refusal_answers_403() {
    let refused = || {
        anyhow::Error::new(crate::auth::ProtectedRecordKeptElsewhere).context(
            "could not write /child/Users/person/.AppData/ElastOS/Home/services-state.json",
        )
    };
    let responses = [
        home_error_response(refused()),
        system_error_response(refused()),
        crate::api::viewer_gateway::viewer_error_response(refused()),
    ];
    for response in responses {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&body),
            "protected record is kept only on the Runtime this person signed in on"
        );
    }
}

/// The Inbox mapper answers the held-root refusal with 403 and the bare text,
/// including under the path context `home_state_write_error` puts on a
/// refused Services requests save.
#[tokio::test]
async fn inbox_kept_elsewhere_refusal_answers_403() {
    let refused = anyhow::Error::new(crate::auth::ProtectedRecordKeptElsewhere).context(
        "could not write /child/Users/person/.AppData/ElastOS/Home/services-requests-state.json",
    );
    let response = inbox_error_response(refused);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&body),
        "protected record is kept only on the Runtime this person signed in on"
    );
}

/// Whoever or whatever ended a question, an answer that comes later hears one
/// sentence, and never a fault of Home. A question that waits, and one that
/// Home itself refuses, keep their own words.
#[tokio::test]
async fn an_answer_that_comes_too_late_hears_one_sentence() {
    let answer = async |refusal: &str| {
        let response = inbox_error_response(anyhow::anyhow!(refusal.to_string()));
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        let body = String::from_utf8(body.unwrap().to_vec()).unwrap();
        (status, body)
    };
    for over in [
        "the asking session has ended",
        "that request is no longer pending",
        "This request is no longer open.",
        "That Community request is no longer open.",
        "Browser internet request has changed",
        "Review the current Browser internet request in Inbox",
        "Request req-1 is not pending",
        "Request req-1 has expired",
        "Request not found: req-1",
        "service request not found",
        "hosted egress request is no longer pending",
        "provider install request is not pending",
        "agent plan is not pending",
        "agent plan is instance ended and cannot be approved",
        "agent plan is expired and cannot be approved",
        "Inspector action request is not pending",
        "wallet approval request cannot be rejected",
        "contact request already has a different terminal decision",
        "contact request is not waiting for a decision",
        "discovery request is not waiting for a decision",
    ] {
        let (status, body) = answer(over).await;
        assert!(status.is_client_error(), "{over}: {status}");
        assert_eq!(body, "This question is over.", "{over}");
    }
    for other in [
        "This step cannot be approved yet: the one before it is not done.",
        "Your Browser Engine is not shared, so this request cannot be approved.",
        "a path outside the agent's own folder is not pending",
    ] {
        assert_eq!(answer(other).await.1, other);
    }
    // One that can wait again is not over.
    let later = "This question cannot be answered right now. Look at Inbox again.";
    let said = answer(later).await;
    assert_eq!(said, (StatusCode::CONFLICT, later.to_string()));
}

/// The mint counter starts at zero for a new Home, in every test build.
#[test]
fn a_new_home_has_minted_no_agent_launch_grant() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(agent_launch_grants_minted_for_test(dir.path()), 0);
}

mod publisher_trust;

#[cfg(all(unix, not(feature = "passphrase-unlock")))]
#[tokio::test]
async fn disabled_home_unlock_reports_the_missing_feature() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let enc = crate::auth::auth_state_path(dir)
        .unwrap()
        .with_file_name("recovery-archive.key.enc");
    crate::auth_state_files::write_secret_bytes_atomic(&enc, b"{}").unwrap();
    let response = gateway_router(test_state(dir))
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/home/unlock")
                .header("x-elastos-home-token", owner.home_token)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"passphrase":"test Home passphrase"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
        crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED
    );
}
