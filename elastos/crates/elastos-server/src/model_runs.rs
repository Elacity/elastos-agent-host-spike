//! The model runs that one running app or agent has open, and those of the
//! pages of a Home.
//!
//! Nobody else may read such a run, and it can cost money. So it ends with the
//! program that asked for it. The program's end waits here until each of its
//! runs has ended, and says so when one may still go on. A page has no end that
//! Home sees: its runs go on when it closes, and end when Home locks.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elastos_model_contract::{RuntimeAccessBinding, RUNTIME_ACCESS_BINDING_SCHEMA};
use elastos_runtime::provider::{ProviderError, ProviderRegistry};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::Instant;

/// Inside the 40 s that a stop waits for the end it asked for.
const END: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 15 });

/// Sends the request that ends a run to whoever runs it.
pub(crate) type Cancel = Arc<dyn Fn(Value) -> BoxFuture<'static, Option<Value>> + Send + Sync>;

#[derive(Default)]
pub(crate) struct ModelRuns {
    state: Mutex<State>,
    /// How many requests for a run have no answer yet.
    asked: watch::Sender<usize>,
    /// Tests only: says that a request is at this place, and waits.
    #[cfg(test)]
    pause: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

/// How many of the runs that a lock ended are kept with their reason.
const CANCELLED: usize = 1024;

#[derive(Default)]
struct State {
    ended: bool,
    /// The request that ends each open run.
    open: BTreeMap<String, (Value, Cancel)>,
    /// The runs that this end has cancelled.
    cancelled: BTreeSet<String>,
}

/// Counts one request until it is answered, also when its task is lost.
struct Asked(Arc<ModelRuns>);

impl Drop for Asked {
    fn drop(&mut self) {
        self.0.asked.send_modify(|count| *count -= 1);
    }
}

/// An open run of a page stays on record until the page hears of its end, or
/// for as long as this process runs. So its record may not hold the registry:
/// the helper programs would stay with it, and Home would not end.
fn by(registry: &Arc<ProviderRegistry>) -> Cancel {
    let registry = Arc::downgrade(registry);
    Arc::new(move |request| {
        let registry = registry.upgrade();
        Box::pin(async move { registry?.send_raw("model", &request).await.ok() })
    })
}

/// A new id for a request for a run. It names the time, as the provider demands.
pub(crate) fn new_request_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now_ms = now.unwrap_or_default().as_millis();
    format!("model-v1:{now_ms}:{:032x}", rand::random::<u128>())
}

/// A new id for a run whose answer the model provider keeps off its disk.
pub(crate) fn new_private_request_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now_ms = now.unwrap_or_default().as_millis();
    let private = elastos_model_contract::PRIVATE_MODEL_REQUEST_NONCE;
    format!("model-v1:{now_ms}:{private}{:032x}", rand::random::<u128>())
}

fn is_cancelled(answer: &Value) -> bool {
    let data = &answer["data"];
    let in_events = |events: &Vec<Value>| events.iter().any(|event| event["kind"] == "cancelled");
    data["status"] == "cancelled"
        || data["terminal"]["status"] == "cancelled"
        || data["events"].as_array().is_some_and(in_events)
}

/// The request that ends the run this answer names.
fn cancel_request(create: &Value, answer: &Value) -> Option<(String, Value)> {
    if answer["status"] != "ok" || crate::api::gateway::run_result_is_terminal(answer) {
        return None;
    }
    let run_id = answer["data"]["run_id"].as_str()?.to_string();
    let field = |name: &str| create["runtime_binding"][name].as_str().map(str::to_string);
    let binding = RuntimeAccessBinding {
        schema: RUNTIME_ACCESS_BINDING_SCHEMA.to_string(),
        principal_id: field("principal_id")?,
        session_id: field("session_id")?,
        capsule_id: field("capsule_id")?,
        grant_id: field("grant_id")?,
        request_id: field("request_id")?,
        run_id: run_id.clone(),
    };
    let request = json!({"op": "runs_cancel", "run_id": run_id, "runtime_binding": binding});
    Some((run_id, request))
}

impl ModelRuns {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[cfg(test)]
    fn pause_here(&self) {
        let pause = self.pause.lock().unwrap().take();
        if let Some((reached, go_on)) = pause {
            reached.send(()).unwrap();
            go_on.recv().unwrap();
        }
    }

    /// Asks this Home's provider for a run.
    pub(crate) async fn create(
        self: &Arc<Self>,
        registry: Arc<ProviderRegistry>,
        request: Value,
    ) -> Result<Value, ProviderError> {
        let ask = request.clone();
        let provider = registry.clone();
        let answer = async move { provider.send_raw("model", &ask).await };
        let read = |answer: &Result<Value, ProviderError>| answer.as_ref().ok().cloned();
        self.track(&request, by(&registry), answer, read)
            .await
            .unwrap_or_else(|why| Err(ProviderError::Provider(why.into())))
    }

    /// As `create`. While the model answers somebody else, this asks again
    /// until `deadline` or a stop, and then returns the last refusal.
    pub(crate) async fn create_when_free(
        self: &Arc<Self>,
        registry: &Arc<ProviderRegistry>,
        request: &Value,
        deadline: Instant,
        stopped: impl Fn() -> bool,
    ) -> Result<Value, ProviderError> {
        let mut request = request.clone();
        let mut pause = Duration::from_secs(1);
        loop {
            let answer = self.create(registry.clone(), request.clone()).await?;
            let again = Instant::now() + pause;
            let busy = answer["data"]["terminal"]["error"]["code"] == "model_busy";
            if !busy || again >= deadline {
                return Ok(answer);
            }
            loop {
                if stopped() {
                    return Ok(answer);
                }
                if Instant::now() >= again {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            pause = (pause * 2).min(Duration::from_secs(12));
            // The provider keeps the refusal under the old id. The model never
            // heard of that run, so the account's one hold is for the next one.
            let before = request["runtime_binding"]["request_id"].as_str();
            let next = if before.is_some_and(elastos_model_contract::is_private_model_request) {
                new_private_request_id()
            } else {
                new_request_id()
            };
            request["runtime_binding"]["request_id"] = json!(next);
        }
    }

    /// Waits for the answer to a request for a run. The asker can be gone
    /// before it is there; the run is known here all the same.
    pub(crate) async fn track<T: Send + 'static>(
        self: &Arc<Self>,
        request: &Value,
        cancel: Cancel,
        answer: impl Future<Output = T> + Send + 'static,
        read: fn(&T) -> Option<Value>,
    ) -> Result<T, &'static str> {
        let asked = {
            // An end reads the count after it has had this lock. So it either
            // waits for this request or refuses it.
            let state = self.state();
            if state.ended {
                return Err("this app has ended");
            }
            #[cfg(test)]
            self.pause_here();
            self.asked.send_modify(|count| *count += 1);
            drop(state);
            Asked(self.clone())
        };
        // Only the binding is needed later, not the words of the request.
        let request = json!({"runtime_binding": request["runtime_binding"]});
        let answered = tokio::spawn(async move {
            let answer = answer.await;
            let run = read(&answer);
            if let Some((run, end)) = run.and_then(|run| cancel_request(&request, &run)) {
                asked.0.state().open.insert(run, (end, cancel));
            }
            drop(asked);
            answer
        });
        answered.await.map_err(|_| "the model request was lost")
    }

    /// The requests that would end the open runs. Each names a run and its owner.
    pub(crate) fn open(&self) -> Vec<Value> {
        let state = self.state();
        state.open.values().map(|(end, _)| end.clone()).collect()
    }

    /// A later answer about a run says that it has ended.
    pub(crate) fn note(&self, run_id: &str, answer: &Value) {
        // The provider keeps an ended run for a while and then knows it no more.
        let forgotten = answer["code"] == "run_not_found";
        if forgotten || crate::api::gateway::run_result_is_terminal(answer) {
            let mut state = self.state();
            let was_open = state.open.remove(run_id).is_some();
            if was_open && state.ended && !forgotten && is_cancelled(answer) {
                // A page asks for its own runs only, and those are recent.
                if state.cancelled.len() >= CANCELLED {
                    state.cancelled.pop_first();
                }
                state.cancelled.insert(run_id.to_string());
            }
        }
    }

    /// Asks once that one run ends. One that does not say so stays open here,
    /// and the end of the program asks again.
    pub(crate) async fn end_one(&self, run_id: &str) {
        let open = self.state().open.get(run_id).cloned();
        if let Some((request, cancel)) = open {
            if let Ok(Some(answer)) = tokio::time::timeout(END, cancel(request)).await {
                self.note(run_id, &answer);
            }
        }
    }

    /// Ends every open run. `false` when one may still go on.
    pub(crate) async fn end(&self) -> bool {
        self.state().ended = true;
        tokio::time::timeout(END, self.end_all()).await.is_ok()
    }

    async fn end_all(&self) {
        // The sender lives as long as this call, so the wait cannot fail.
        let _ = self.asked.subscribe().wait_for(|count| *count == 0).await;
        loop {
            let open = self.state().open.clone();
            if open.is_empty() {
                return;
            }
            let ends = open.iter().map(async |(run, (request, cancel))| {
                if let Some(answer) = cancel(request.clone()).await {
                    self.note(run, &answer);
                }
            });
            futures_util::future::join_all(ends).await;
            if self.state().open.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

/// The runs of an ended program that did not confirm their end.
struct Left {
    runs: Arc<ModelRuns>,
    session: String,
    /// The person or the agent the program ran for.
    principal: Option<String>,
}

/// All such runs. They are asked again until they have ended, also by a lock,
/// which does not hold before, and by another stop of the same agent.
#[derive(Default)]
pub(crate) struct RunsLeft(Mutex<Vec<Left>>);

impl RunsLeft {
    fn left(&self) -> MutexGuard<'_, Vec<Left>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[cfg(unix)]
    pub(crate) fn is_empty(&self) -> bool {
        self.left().is_empty()
    }

    /// Keeps the runs of an ended program that may still go on.
    pub(crate) fn keep(
        self: &Arc<Self>,
        runs: &Arc<ModelRuns>,
        session: String,
        principal: Option<String>,
    ) {
        let mut left = self.left();
        if left.iter().any(|kept| Arc::ptr_eq(&kept.runs, runs)) {
            return;
        }
        left.push(Left {
            runs: runs.clone(),
            session,
            principal,
        });
        drop(left);
        self.keep_asking(runs.clone());
    }

    /// Nobody may lock Home or press Stop again, so the runs are asked again
    /// from here too, at most once a minute.
    fn keep_asking(self: &Arc<Self>, runs: Arc<ModelRuns>) {
        let left = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut wait = 5;
            loop {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait = (wait * 2).min(60);
                let Some(left) = left.upgrade() else { return };
                let kept = (left.left().iter()).any(|kept| Arc::ptr_eq(&kept.runs, &runs));
                if !kept {
                    return;
                }
                if runs.end().await {
                    (left.left()).retain(|kept| !Arc::ptr_eq(&kept.runs, &runs));
                    return;
                }
            }
        });
    }

    /// Asks the runs again that `of` names, and says which sessions of those
    /// may still have one.
    async fn ask_again(&self, of: impl Fn(&Left) -> bool) -> Vec<String> {
        let asked: Vec<_> = (self.left().iter().filter(|left| of(left)))
            .map(|left| left.runs.clone())
            .collect();
        let asks = asked.iter().map(async |runs| {
            if runs.end().await {
                self.left().retain(|kept| !Arc::ptr_eq(&kept.runs, runs));
            }
        });
        futures_util::future::join_all(asks).await;
        let left = self.left();
        let open = left.iter().filter(|left| of(left));
        open.map(|left| left.session.clone()).collect()
    }

    #[cfg(unix)]
    pub(crate) async fn end_again(&self) {
        self.ask_again(|_| true).await;
    }

    pub(crate) async fn of_agent(&self, agent_id: &str) -> Vec<String> {
        self.ask_again(|left| left.principal.as_deref() == Some(agent_id))
            .await
    }
}

/// The runs that the pages of one Home asked for, and its apps in machines.
#[derive(Clone, Default)]
struct Pages {
    now: Arc<ModelRuns>,
    #[cfg(unix)]
    left: Arc<RunsLeft>,
}

static PAGES: std::sync::LazyLock<Mutex<HashMap<PathBuf, Pages>>> =
    std::sync::LazyLock::new(Mutex::default);

fn pages(home: &Path) -> Pages {
    let mut homes = PAGES.lock().unwrap_or_else(|error| error.into_inner());
    let key = crate::auth_state_files::home_key(home);
    homes.entry(key).or_default().clone()
}

/// Where a page's request for a run goes on record. After a lock this is a new
/// record as soon as Home is open again. The Runtime beside Home has a folder of
/// its own, and Home's folder says whether Home is open.
pub(crate) fn of_pages(home: &Path) -> Arc<ModelRuns> {
    elastos_common::local_engine::set_home_open_check(|home| {
        let keys = crate::api::gateway::home_launch_auth_data_dir(home);
        !crate::shared_files::home_is_locked(&keys)
    });
    let now = pages(home).now;
    let keys = crate::api::gateway::home_launch_auth_data_dir(home);
    if !now.state().ended || crate::shared_files::home_is_locked(&keys) {
        return now;
    }
    #[cfg(test)]
    now.pause_here();
    let mut homes = PAGES.lock().unwrap_or_else(|error| error.into_inner());
    let pages = homes
        .entry(crate::auth_state_files::home_key(home))
        .or_default();
    // Home may have locked since. A lock reads the record under this same lock,
    // so it either finds the new one or has closed Home before this look.
    if pages.now.state().ended && !crate::shared_files::home_is_locked(&keys) {
        let cancelled = pages.now.state().cancelled.clone();
        pages.now = Arc::new(ModelRuns {
            state: Mutex::new(State {
                cancelled,
                ..State::default()
            }),
            ..ModelRuns::default()
        });
    }
    pages.now.clone()
}

/// Ends them with a lock. `false` when one may still go on.
#[cfg(unix)]
pub(crate) async fn pages_end_with_home(home: &Path) -> bool {
    let Pages { now, left } = pages(home);
    let (_, ended) = tokio::join!(left.end_again(), now.end());
    if !ended {
        left.keep(&now, String::new(), None);
    }
    left.is_empty()
}

/// Tells the page why a run of it ended, when a lock did that.
pub(crate) fn explain_to_page(home: &Path, run_id: &str, answer: &mut Value) {
    let runs = pages(home).now;
    runs.note(run_id, answer);
    if !is_cancelled(answer) || !runs.state().cancelled.contains(run_id) {
        return;
    }
    let why = |error: &mut Value| {
        if let Some(error) = error.as_object_mut() {
            error.insert("code".into(), json!("home_locked"));
            error.insert("message".into(), json!(ENDED_BY_LOCK));
        }
    };
    if let Some(error) = answer.pointer_mut("/data/terminal/error") {
        why(error);
    }
    let events = answer.pointer_mut("/data/events");
    for event in events.and_then(Value::as_array_mut).into_iter().flatten() {
        if event["kind"] == "cancelled" {
            why(&mut event["data"]);
        }
    }
}

const ENDED_BY_LOCK: &str = say!("server.this_answer_ended_because_home_was_locked");

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn running() -> Value {
        json!({"status": "ok", "data": {"status": "running", "run_id": "run:1"}})
    }

    fn request() -> Value {
        let names = [
            "principal_id",
            "session_id",
            "capsule_id",
            "grant_id",
            "request_id",
        ];
        let binding: serde_json::Map<_, _> =
            (names.into_iter().map(|name| (name.to_string(), json!("x")))).collect();
        json!({"runtime_binding": binding})
    }

    /// A request passed the check and is not counted yet when the end begins.
    /// The end waits for it and ends its run. The same for a page and an app.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_end_waits_for_a_request_that_has_just_been_let_in() {
        let home = tempfile::tempdir().unwrap();
        for runs in [of_pages(home.path()), Arc::new(ModelRuns::default())] {
            let (reached, is_there) = mpsc::channel();
            let (go_on, waits) = mpsc::channel();
            *runs.pause.lock().unwrap() = Some((reached, waits));
            let ended = Arc::new(Mutex::new(0));
            let count = ended.clone();
            let cancel: Cancel = Arc::new(move |_| {
                *count.lock().unwrap() += 1;
                let answer = json!({"status": "ok", "data": {"status": "cancelled"}});
                Box::pin(async move { Some(answer) })
            });
            let asks = tokio::spawn({
                let runs = runs.clone();
                async move {
                    let answer = async { running() };
                    let read = |answer: &Value| Some(answer.clone());
                    runs.track(&request(), cancel, answer, read).await.is_ok()
                }
            });
            tokio::task::spawn_blocking(move || is_there.recv().unwrap())
                .await
                .unwrap();
            let ends = tokio::spawn({
                let runs = runs.clone();
                async move { runs.end().await }
            });
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(!ends.is_finished(), "the end did not wait");
            go_on.send(()).unwrap();
            assert!(asks.await.unwrap());
            assert!(ends.await.unwrap());
            assert_eq!(*ended.lock().unwrap(), 1, "the run goes on");
        }
    }

    /// The stop comes at the end of the pause before the next question.
    #[tokio::test(start_paused = true)]
    async fn a_busy_model_is_not_asked_again_after_a_stop() {
        struct Busy(Mutex<usize>);
        #[async_trait::async_trait]
        impl elastos_runtime::provider::Provider for Busy {
            async fn handle(
                &self,
                _request: elastos_runtime::provider::ResourceRequest,
            ) -> Result<elastos_runtime::provider::ResourceResponse, ProviderError> {
                Err(ProviderError::Provider("raw request required".into()))
            }
            fn schemes(&self) -> Vec<&'static str> {
                vec!["model"]
            }
            fn name(&self) -> &'static str {
                "busy-model"
            }
            async fn send_raw(&self, _request: &Value) -> Result<Value, ProviderError> {
                *self.0.lock().unwrap() += 1;
                Ok(
                    json!({"status": "ok", "data": {"run_id": "run:1", "status": "failed",
                    "terminal": {"status": "failed", "error": {"code": "model_busy"}}}}),
                )
            }
        }
        let (busy, registry) = (Arc::new(Busy(Mutex::new(0))), ProviderRegistry::new());
        let registry = Arc::new(registry);
        let known = registry.register_sub_provider("model", busy.clone());
        known.await.unwrap();
        let since = Instant::now();
        let stopped = || since.elapsed() >= Duration::from_millis(900);
        let (runs, deadline) = (
            Arc::new(ModelRuns::default()),
            since + Duration::from_secs(9),
        );
        let request = request();
        let answer = runs.create_when_free(&registry, &request, deadline, stopped);
        let answer = answer.await.unwrap();
        assert_eq!(answer["data"]["terminal"]["error"]["code"], "model_busy");
        assert_eq!(*busy.0.lock().unwrap(), 1);
    }

    /// Nobody asks for this run again, as when its page was closed.
    #[tokio::test]
    async fn an_open_run_of_a_page_does_not_hold_the_registry() {
        let home = tempfile::tempdir().unwrap();
        let runs = of_pages(home.path());
        let registry = Arc::new(ProviderRegistry::new());
        let answer = async { running() };
        let read = |answer: &Value| Some(answer.clone());
        let asked = runs.track(&request(), by(&registry), answer, read).await;
        assert!(asked.is_ok());
        assert!(runs.state().open.contains_key("run:1"));
        let left = Arc::downgrade(&registry);
        drop(registry);
        assert_eq!(left.strong_count(), 0);
    }

    /// A request saw an open Home, and Home locks before the request has a new
    /// record. The request is refused.
    #[tokio::test]
    async fn a_lock_overtakes_a_request_that_saw_an_open_home() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_path_buf();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(&home).unwrap();
        let open = || {
            let phrase = zeroize::Zeroizing::new("test Home passphrase".to_string());
            crate::HomeKeyVault::unlock_with_kek(&home, phrase).unwrap();
        };
        open();
        crate::HomeKeyVault::lock(&home);
        assert!(pages_end_with_home(&home).await);
        open();
        let (reached, is_there) = mpsc::channel();
        let (go_on, waits) = mpsc::channel();
        *pages(&home).now.pause.lock().unwrap() = Some((reached, waits));
        let folder = home.clone();
        let asks = std::thread::spawn(move || of_pages(&folder));
        is_there.recv().unwrap();
        crate::HomeKeyVault::lock(&home);
        assert!(pages_end_with_home(&home).await);
        go_on.send(()).unwrap();
        let record = asks.join().unwrap();
        assert!(record.state().ended, "a run can start while Home is locked");
        open();
        assert!(!of_pages(&home).state().ended);
        crate::HomeKeyVault::lock(&home);
    }

    /// An installed Home has a Runtime with a folder of its own, which has no
    /// key file. A lock of Home counts there, and so does the unlock.
    #[tokio::test]
    async fn the_runtime_beside_home_starts_no_run_while_home_is_locked() {
        use elastos_common::local_engine::{may_keep_model, HostMemory, MemoryPressure};
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let (home, beside) = (root.path().join("home"), root.path().join("home/runtime"));
        std::fs::create_dir_all(&beside).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(&home).unwrap();
        let open = || {
            let phrase = zeroize::Zeroizing::new("test Home passphrase".to_string());
            crate::HomeKeyVault::unlock_with_kek(&home, phrase).unwrap();
        };
        open();
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&home);
        let room = HostMemory {
            total: 8 << 30,
            available: 6 << 30,
            pressure: MemoryPressure::Normal,
        };
        let ask = async || {
            let answer = async { json!({"status": "error"}) };
            let read = |answer: &Value| Some(answer.clone());
            let cancel: Cancel = Arc::new(|_| Box::pin(async { None }));
            let runs = of_pages(&beside);
            runs.track(&request(), cancel, answer, read).await.is_ok()
        };
        assert!(ask().await);
        assert!(may_keep_model(&beside, Ok(room)));
        crate::HomeKeyVault::lock(&home);
        assert!(!may_keep_model(&beside, Ok(room)));
        assert!(pages_end_with_home(&beside).await);
        assert!(!ask().await, "a run started while Home was locked");
        open();
        assert!(may_keep_model(&beside, Ok(room)));
        assert!(ask().await);
        crate::HomeKeyVault::lock(&home);
    }
}
