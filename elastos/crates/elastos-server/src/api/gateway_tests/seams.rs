//! Injectors keyed by one Home's data folder. A fault armed for one folder
//! cannot be taken by a test of another folder in the same process.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

fn guard<T>(slot: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(|err| err.into_inner())
}

static RECORD_AUDIT: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static GRANT_FAULTS: LazyLock<Mutex<HashSet<(PathBuf, bool)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static GRANT_KINDS: LazyLock<Mutex<HashMap<PathBuf, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static PARK_MS: LazyLock<Mutex<HashMap<PathBuf, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static GATE_PAUSES: LazyLock<Mutex<HashMap<PathBuf, GatePause>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// One Inbox answer of this Home stops before the answer gate until released.
#[derive(Clone)]
pub(crate) struct GatePause {
    pub(crate) entered: std::sync::Arc<tokio::sync::Notify>,
    pub(crate) release: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(all(unix, feature = "prototype-agents"))]
pub(crate) fn arm_answer_gate_pause(data_dir: &Path) -> GatePause {
    let pause = GatePause {
        entered: Default::default(),
        release: Default::default(),
    };
    guard(&GATE_PAUSES).insert(data_dir.to_path_buf(), pause.clone());
    pause
}

pub(crate) async fn pause_before_answer_gate(data_dir: &Path) {
    let Some(pause) = guard(&GATE_PAUSES).remove(data_dir) else {
        return;
    };
    pause.entered.notify_one();
    pause.release.notified().await;
}

pub(crate) fn arm_record_audit(data_dir: &Path) {
    guard(&RECORD_AUDIT).insert(data_dir.to_path_buf());
}

pub(crate) fn take_record_audit(data_dir: &Path) -> bool {
    guard(&RECORD_AUDIT).remove(data_dir)
}

static PERSISTENT_RECORD: LazyLock<Mutex<HashMap<PathBuf, &'static str>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Stays armed. `audit` fails the record append. `confirm` fails the
/// confirmation write. A later write of this Home hits the same fault.
#[cfg(all(unix, feature = "prototype-agents"))]
pub(crate) fn arm_persistent_record_fault(data_dir: &Path, kind: &'static str) {
    guard(&PERSISTENT_RECORD).insert(data_dir.to_path_buf(), kind);
}

pub(crate) fn persistent_record_fault(data_dir: &Path) -> Option<&'static str> {
    guard(&PERSISTENT_RECORD).get(data_dir).copied()
}

#[cfg(all(unix, feature = "prototype-agents"))]
pub(crate) fn clear_persistent_record_fault(data_dir: &Path) {
    guard(&PERSISTENT_RECORD).remove(data_dir);
}

/// `crash` is the gap after the approval row and before the mint.
/// The other fault is a failed approval append.
pub(crate) fn arm_grant_fault(data_dir: &Path, crash: bool) {
    guard(&GRANT_FAULTS).insert((data_dir.to_path_buf(), crash));
}

pub(crate) fn take_grant_fault(data_dir: &Path, crash: bool) -> bool {
    guard(&GRANT_FAULTS).remove(&(data_dir.to_path_buf(), crash))
}

/// One named fault for this Home: `before-send`, `after-mint`, `minted-row`,
/// `timeout`, `sent`, `started`, `after-signed-stop`, `plan-file`,
/// `after-stop`, or `after-off-stop`.
pub(crate) fn arm_grant_kind(data_dir: &Path, kind: &str) {
    guard(&GRANT_KINDS).insert(data_dir.to_path_buf(), kind.to_string());
}

pub(crate) fn grant_kind_is(data_dir: &Path, kind: &str) -> bool {
    guard(&GRANT_KINDS)
        .get(data_dir)
        .is_some_and(|held| held == kind)
}

pub(crate) fn take_grant_kind(data_dir: &Path, kind: &str) -> bool {
    let mut kinds = guard(&GRANT_KINDS);
    if kinds.get(data_dir).is_some_and(|held| held == kind) {
        kinds.remove(data_dir);
        return true;
    }
    false
}

/// One test millisecond stands for one second of this Home's plan park.
pub(crate) fn set_plan_park_ms(data_dir: &Path, ms: u64) {
    let mut parks = guard(&PARK_MS);
    if ms == 0 {
        parks.remove(data_dir);
    } else {
        parks.insert(data_dir.to_path_buf(), ms);
    }
}

pub(crate) fn plan_park_ms(data_dir: &Path) -> Option<u64> {
    guard(&PARK_MS).get(data_dir).copied().filter(|ms| *ms > 0)
}
static CHAT_SEND_CLOCK: LazyLock<Mutex<HashMap<PathBuf, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Freezes this Home's Chat send clock at one wall-clock second, so a loaded
/// test machine cannot slide the send-rate window while a send test runs.
/// Chat send and Community attach read the real clock unless this Home's clock is armed.
pub(crate) fn arm_chat_send_clock(data_dir: &Path, now: u64) {
    guard(&CHAT_SEND_CLOCK).insert(data_dir.to_path_buf(), now);
}

pub(crate) fn chat_send_clock(data_dir: &Path) -> Option<u64> {
    guard(&CHAT_SEND_CLOCK).get(data_dir).copied()
}

#[cfg(unix)]
pub(crate) async fn assert_mint_receipt_unavailable(
    registry: std::sync::Arc<elastos_runtime::provider::ProviderRegistry>,
    request: serde_json::Value,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut state = super::test_state(dir.path());
    state.provider_registry = Some(registry);
    let (status, message) = super::wallet_chain_provider_data(&state, request)
        .await
        .unwrap_err();
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(message.contains("chain_resolver_changed"), "{message}");
}
