//! Search in a person's own files, for Home's page and for Library.
//!
//! The object helper keeps the list ([`crate::library::search`]) and opens it
//! only with the person's key. This side decides who may ask, says when the
//! folders are looked through again, and goes on in the background while new
//! texts still wait to be read. It remembers no names and no words, and puts
//! none into a log.
//!
//! Chats are not in the list. Search leads to Chat, and only Chat looks there
//! ([`super::gateway_chat_find`]).

use super::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use tokio::sync::watch;

pub(super) const REQUEST_LIMIT: usize = 4096;
/// Somebody types letter after letter: one look at the folders is enough.
const LOOK_AGAIN: Duration = Duration::from_secs(3);
/// How long an answer waits for texts that are being read.
const WAIT: Duration = Duration::from_secs(2);
/// Looks in a row that got nowhere, for example because the disk is full.
const NOWHERE: u32 = 5;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct SearchRequest {
    #[serde(default)]
    text: String,
    #[serde(default)]
    max: Option<usize>,
    /// The person has just opened Search. Look at the folders as they are now.
    #[serde(default)]
    fresh: bool,
    /// Some texts were still unread in the last answer. Answer when they are
    /// read, or after [`WAIT`].
    #[serde(default)]
    wait: bool,
}

/// What Home remembers of one person's list between two questions.
struct Reading {
    looked: Mutex<Option<Instant>>,
    goes_on: watch::Sender<bool>,
    /// The last looks got nowhere. Home rests until Search is opened again.
    rests: AtomicBool,
}

fn reading(data_dir: &FsPath, principal_id: &str) -> Arc<Reading> {
    type All = Mutex<HashMap<(PathBuf, String), Arc<Reading>>>;
    static ALL: LazyLock<All> = LazyLock::new(Default::default);
    let mut all = ALL.lock().unwrap_or_else(|err| err.into_inner());
    let key = (data_dir.to_path_buf(), principal_id.to_string());
    let new = || {
        Arc::new(Reading {
            looked: Mutex::new(None),
            goes_on: watch::Sender::new(false),
            rests: AtomicBool::new(false),
        })
    };
    Arc::clone(all.entry(key).or_insert_with(new))
}

impl Reading {
    fn looked(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        self.looked.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn is_old(&self) -> bool {
        self.looked().is_none_or(|at| at.elapsed() >= LOOK_AGAIN)
    }
}

/// The helper's refusal, by the name that Library's answers have too.
#[derive(Debug)]
struct Refused {
    code: String,
    message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

async fn ask(
    registry: &ProviderRegistry,
    data_dir: &std::path::Path,
    principal_id: &str,
    text: &str,
    max: Option<usize>,
    look: bool,
) -> anyhow::Result<Value> {
    let request = json!({
        "op": "search", "principal_id": principal_id, "query": text, "limit": max, "look": look,
    });
    let mut answer = registry.send_raw("object", &request).await?;
    if answer["status"] == "ok" {
        // The helper knows the file kind. Home adds the installed viewers.
        crate::library::fill_fenced_library_fields(data_dir, &mut answer);
        return Ok(answer["data"].take());
    }
    let said = |field: &str| {
        answer[field]
            .as_str()
            .unwrap_or("search_failed")
            .to_string()
    };
    Err(Refused {
        code: said("code"),
        message: said("message"),
    }
    .into())
}

/// Search for `request.text` in the files of the person whom `context` names.
async fn find(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request: &SearchRequest,
) -> anyhow::Result<Value> {
    let registry = state
        .provider_registry
        .clone()
        .ok_or_else(|| anyhow::anyhow!("object provider unavailable"))?;
    let reading = reading(&state.data_dir, context.principal_id());
    if request.wait {
        let mut goes_on = reading.goes_on.subscribe();
        let _ = tokio::time::timeout(WAIT, goes_on.wait_for(|goes_on| !goes_on)).await;
    }
    if request.fresh {
        reading.rests.store(false, Ordering::Relaxed);
    }
    let mut look = request.fresh || reading.is_old();
    let mut answer = loop {
        let person = context.principal_id();
        let answer = ask(
            &registry,
            &state.data_dir,
            person,
            &request.text,
            request.max,
            look,
        )
        .await?;
        // The first question of all, or the list was taken away.
        if look || answer["known"] == true {
            break answer;
        }
        look = true;
    };
    if look {
        *reading.looked() = Some(Instant::now());
    }
    if answer["waiting"].as_u64().unwrap_or(0) > 0 {
        if reading.rests.load(Ordering::Relaxed) {
            // Nobody reads them now, so no page waits for them.
            answer["waiting"] = json!(0);
        } else {
            read_on(registry, state.data_dir.clone(), context.clone(), reading);
        }
    }
    Ok(answer)
}

/// Reads the texts that wait, a part at a time, while the person is signed in.
fn read_on(
    registry: Arc<ProviderRegistry>,
    data_dir: PathBuf,
    context: HomeLaunchTokenContext,
    reading: Arc<Reading>,
) {
    struct Ends(Arc<Reading>);
    impl Drop for Ends {
        fn drop(&mut self) {
            self.0.goes_on.send_replace(false);
        }
    }
    if reading.goes_on.send_replace(true) {
        return;
    }
    let ends = Ends(reading);
    tokio::spawn(async move {
        let (mut least, mut nowhere) = (u64::MAX, 0);
        while nowhere < NOWHERE && ensure_live_stream_session(&data_dir, &context).is_ok() {
            let began = Instant::now();
            // A Home that was locked meanwhile refuses here, and this ends.
            let answer = ask(
                &registry,
                &data_dir,
                context.principal_id(),
                "",
                Some(0),
                true,
            )
            .await;
            let waiting = answer.map_or(0, |answer| answer["waiting"].as_u64().unwrap_or(0));
            if waiting == 0 {
                break;
            }
            nowhere = if waiting < least { 0 } else { nowhere + 1 };
            least = least.min(waiting);
            // Library asks the same helper. It gets as much time as this took.
            tokio::time::sleep(began.elapsed()).await;
        }
        if nowhere == NOWHERE {
            ends.0.rests.store(true, Ordering::Relaxed);
        }
    });
}

/// `POST /api/apps/home/search`: Home's own page, for its Search.
pub(super) async fn home_search(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<SearchRequest>,
) -> Response {
    match gateway_home_system::require_home_shell_state_token_context(&state.data_dir, &headers) {
        Ok(context) => answered(find(&state, &context, &request).await),
        Err(err) => home_error_response(err),
    }
}

/// `POST /api/apps/library/search`: Library looks in all places. The answer
/// has the names that the contract of the larger screen gives to a file, so
/// Library's page and an app hear the same.
pub(super) async fn library_search(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<SearchRequest>,
) -> Response {
    let context =
        require_home_launch_token_for_any_context(&state.data_dir, &headers, &[LIBRARY_CAPSULE_ID]);
    match context {
        Ok(context) => answered(find_objects(&state, &context, &request).await),
        Err(err) => gateway_provider_error_response("object", err),
    }
}

/// Everything that was found, each as an object of the service `library`.
pub(in crate::api) async fn find_objects(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request: &SearchRequest,
) -> anyhow::Result<Value> {
    let mut answer = find(state, context, request).await?;
    let hits = answer["hits"].as_array_mut().map(std::mem::take);
    let objects = hits.unwrap_or_default().into_iter().map(|hit| {
        json!({
            "id": hit["uri"],
            "name": hit["name"],
            "kind": if hit["kind"] == "directory" { "folder" } else { "file" },
            "media_type": hit["mime"],
            "size": hit["size"].as_u64().unwrap_or(0),
            "modified_at": hit["modified_at"],
            "in": { "id": hit["folder_uri"], "name": hit["folder"] },
            "found_in": hit["found_in"],
            "holds": hit["items"],
            "viewer": hit["opens_in"],
        })
    });
    Ok(json!({
        "objects": objects.collect::<Vec<_>>(),
        "total": answer["found"],
        "unread": answer["waiting"],
    }))
}

fn answered(answer: anyhow::Result<Value>) -> Response {
    let error = match answer {
        Ok(answer) => return Json(answer).into_response(),
        Err(error) => error,
    };
    let (status, code) = match error.downcast_ref::<Refused>() {
        Some(refused) if refused.code == "home_locked" => (StatusCode::LOCKED, "home_locked"),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "search_unavailable"),
    };
    if status != StatusCode::LOCKED {
        tracing::warn!("Search in files has no answer: {error:#}");
    }
    let body = json!({ "status": "error", "code": code, "message": code });
    (status, Json(body)).into_response()
}
