//! Home's service `assistant`: which models a person can ask, the question and
//! its answer, and the person's agents. `docs/UI_V03.md` lists the operations.
//!
//! Every answer comes from the same handler as a request of the Assistant page,
//! with a launch token for the person who opened the app. So each rule, each
//! limit and each audit line stays in its one place, and an answer that one of
//! the two began can be followed by the other. This file picks what a screen
//! needs, leaves out addresses, tokens and places on the disk, and says a
//! refusal in words for a person.
//!
//! `follow` takes minutes, so it goes in looks, see [`more`]. `ask`, `read` and
//! `write` of the contract stand in `gateway_app_services.rs`.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, OnceLock};

use elastos_compute::providers::screen::words::{Refused, Why};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use super::gateway_home_token::uuid_like_token;
use super::*;

type Answer<T = Value> = Result<T, Refused>;

fn refused(why: Why, said: impl Into<String>) -> Refused {
    Refused::new(why, said)
}

const NOT_SIGNED_IN: &str = say!("server.sign_in_to_home_again_then_open_assistant");
const MODELS_AWAY: &str = say!("server.the_models_of_this_home_did_not_answer_look");
const NOT_OFFERED: &str = say!("server.this_model_is_not_offered_now_choose_another");
const BUSY: &str = say!("server.the_model_is_busy_with_another_answer_ask");
const NEEDS_YES: &str = say!("server.this_model_is_outside_your_home_and_needs");
const SAID_NO: &str = say!("server.you_said_no_to_this_model_choose_another_one");
const WEB_OFF: &str = say!("server.this_home_does_not_allow_web_access_for_this");
const ACCESS_ENDED: &str = say!("server.access_to_this_model_ended_during_the_answer");
const THEIR_ACCESS_ENDED: &str = say!("server.the_person_who_shares_this_model_ended_its");
const TOO_LATE: &str = say!("server.this_question_is_no_longer_valid_check_the");
const NOT_CHECKED: &str = say!("server.home_could_not_check_the_right_to_this_model");
const NO_LONGER_SHARED: &str = say!("server.the_person_who_shares_this_model_did_not_let");
const NOT_KEPT: &str = say!("server.the_answer_was_finished_but_this_home_did_not");
const LOST: &str = say!("server.home_does_not_know_how_this_answer_ended");
const GONE: &str = say!("server.this_home_does_not_have_this_answer_any_more");
const LOCKED: &str = say!("server.this_answer_ended_because_home_was_locked");
const FAILED: &str = say!("server.the_model_could_not_answer_ask_again_or");
const TOO_MANY: &str = say!("server.the_online_service_takes_no_more_questions");
const KEY_REFUSED: &str = say!("server.the_online_service_did_not_accept_the_key");
const BROKE_OFF: &str = say!("server.the_connection_to_the_model_broke_off");
const HISTORY_FULL: &str = say!("model.home_keeps_too_many_answers_at_the_moment");
const HISTORY_OLD: &str = say!("model.home_has_to_put_away_answers_of_an_earlier");
const LONG: &str = say!("server.this_is_more_than_the_model_can_hold_send_a");
const AGENT_GONE: &str = say!("server.this_agent_is_not_there_any_more_look_at_the");
const AGENTS_AWAY: &str = say!("server.home_could_not_read_the_list_of_your_agents");
const AGENTS_NEED_A_PASSKEY: &str = say!("server.you_signed_in_with_a_wallet_agents_need_a");

const TEXT_V1: &str = "elastos.model.input.text/v1";
const TEXT_V2: &str = "elastos.model.input.text/v2";
/// Looks that fail one after the other before the end is unknown.
const FAILED_LOOKS: usize = 8;
/// The largest answer of a page's request. The catalog is the largest.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// Questions whose names Home remembers, so none is asked twice.
const REMEMBERED: usize = 512;
const MAX_REQUEST: usize = 128;

/// Milliseconds since 1970.
fn now_ms() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// What one handler answered.
struct Reply {
    status: StatusCode,
    body: Value,
}

impl Reply {
    fn is_ok(&self) -> bool {
        self.status.is_success() && self.body["status"].as_str().unwrap_or("ok") == "ok"
    }

    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }

    fn reason(&self) -> &str {
        self.body["reason"].as_str().unwrap_or_default()
    }

    /// The part of a provider's answer that says something.
    fn data(&self) -> &Value {
        match self.body.get("data") {
            Some(data) => data,
            None => &self.body,
        }
    }
}

async fn heard(response: Response) -> Reply {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_BODY).await;
    let bytes = bytes.unwrap_or_default();
    // Some handlers refuse with a sentence and nothing else.
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "message": String::from_utf8_lossy(&bytes) }));
    Reply { status, body }
}

fn wanted<T: DeserializeOwned>(params: Value) -> Answer<T> {
    serde_json::from_value(params).map_err(|_| {
        let said = say!("server.the_app_asked_for_something_home_does_not");
        refused(Why::Invalid, said)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByRun {
    run: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ById {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ByModel {
    model: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Who {
    System,
    Person,
    Assistant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    who: Who,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Begin {
    /// The app's own name for the question.
    request: String,
    model: String,
    #[serde(default)]
    messages: Vec<Said>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    max_tokens: Option<u32>,
}

/// A question that was sent, by the name the app gave it.
struct Sent {
    person: String,
    request: String,
    /// The name the model provider knows it by. The same one is the same run.
    provider_request: String,
}

fn sent() -> MutexGuard<'static, VecDeque<Sent>> {
    static SENT: OnceLock<Mutex<VecDeque<Sent>>> = OnceLock::new();
    let sent = SENT.get_or_init(Default::default);
    sent.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The provider's name for this question: a new one, or the one it got when
/// the same app asked it before.
fn provider_request(person: &str, request: &str) -> Answer<String> {
    let fits = (1..=MAX_REQUEST).contains(&request.len())
        && request
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.:-".contains(&ch));
    if !fits {
        return Err(refused(
            Why::Invalid,
            say!("server.a_question_has_a_short_name_of_its_own"),
        ));
    }
    let mut sent = sent();
    let same = |old: &&Sent| old.person == person && old.request == request;
    if let Some(old) = sent.iter().find(same) {
        return Ok(old.provider_request.clone());
    }
    let provider_request = format!("model-v1:{}:{}", now_ms(), uuid_like_token());
    sent.push_back(Sent {
        person: person.into(),
        request: request.into(),
        provider_request: provider_request.clone(),
    });
    while sent.len() > REMEMBERED {
        sent.pop_front();
    }
    Ok(provider_request)
}

/// The person who opened the app, as the handlers of the page know them.
struct Asker<'a> {
    state: &'a GatewayState,
    context: &'a HomeLaunchTokenContext,
    headers: HeaderMap,
}

impl<'a> Asker<'a> {
    fn new(
        state: &'a GatewayState,
        context: &'a HomeLaunchTokenContext,
        page: &str,
    ) -> Answer<Self> {
        let token =
            issue_home_projection_launch_token_with_context(&state.data_dir, page, page, context);
        let token = token
            .ok()
            .and_then(|token| HeaderValue::from_str(&token).ok());
        let token = token.ok_or_else(|| refused(Why::Denied, NOT_SIGNED_IN))?;
        let mut headers = HeaderMap::new();
        let host = HeaderValue::from_static("localhost");
        headers.insert(axum::http::header::HOST, host);
        headers.insert(axum::http::header::ORIGIN, HeaderValue::from_static("null"));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert("x-elastos-home-token", token);
        Ok(Self {
            state,
            context,
            headers,
        })
    }

    fn at(&self) -> (State<GatewayState>, HeaderMap) {
        (State(self.state.clone()), self.headers.clone())
    }

    /// One call to the models, as the page makes it.
    async fn model(&self, operation: &str, body: &Value) -> Reply {
        let (state, headers) = self.at();
        let path = Path(("model".to_string(), operation.to_string()));
        let body = Bytes::from(body.to_string());
        heard(Box::pin(gateway_provider_proxy(state, path, headers, body)).await).await
    }

    /// A page's request to do something goes through the middleware of the
    /// gateway, which these calls do not meet. So its two rules stand here: a
    /// visitor changes nothing, and neither does somebody who moved away.
    /// What only ends something, a run or an agent, stays open to them.
    fn may_begin(&self) -> Answer<()> {
        #[cfg(unix)]
        if crate::person_move::closed(&self.state.data_dir, self.context.principal_id()) {
            return Err(refused(Why::Denied, crate::person_move::CLOSED));
        }
        match self.state.why_nothing_is_kept(self.context) {
            Some(said) => Err(refused(Why::Denied, said)),
            None => Ok(()),
        }
    }

    async fn offers(&self) -> Reply {
        self.model("offers_list", &json!({})).await
    }

    async fn catalog(&self) -> Option<Value> {
        let (state, headers) = self.at();
        let reply = heard(capsule_catalog(state, headers).await).await;
        reply.status.is_success().then_some(reply.body)
    }

    /// Only the owner can see decisions about models outside this Home.
    /// The newest decision comes first.
    async fn decisions(&self) -> Vec<Decision> {
        #[cfg(unix)]
        {
            let (home, context) = (self.state.data_dir.clone(), self.context.clone());
            let routes = tokio::task::spawn_blocking(move || {
                gateway_inbox::owner_hosted_routes(&home, &context)
            });
            let routes = routes.await.ok().and_then(Result::ok).unwrap_or_default();
            routes.iter().map(Decision::of).collect()
        }
        #[cfg(not(unix))]
        Vec::new()
    }

    async fn models(&self) -> Answer {
        let (offers, catalog, decisions) =
            tokio::join!(self.offers(), self.catalog(), self.decisions());
        let local = catalog.as_ref().map(local_models).unwrap_or_default();
        // With models of other people in the list, a word beside them says that
        // nobody answered for Home's own.
        let away = !offers.is_ok() || offers.data()["local_provider"] == "unavailable";
        let other_away = other_home_away(offers.data(), None);
        let offers = offers.data()["offers"].as_array().cloned();
        let offers = offers.unwrap_or_default();
        let known = catalog.is_none() || local.iter().any(|model| model.here);
        if away && !other_away && offers.is_empty() && (known || self.was_given_models().await) {
            return Err(refused(Why::Unavailable, MODELS_AWAY));
        }
        let rows = rows(&offers, &local, &decisions);
        let mut answer = json!({ "models": rows, "at": now_ms() });
        if other_away {
            answer["other_away"] = json!(true);
        }
        // What this look could not tell. A list with a gap is not a short list.
        let state = catalog.as_ref().map(|all| &all["model_catalog_state"]);
        match state.and_then(Value::as_str) {
            None | Some("unavailable") => answer["unread"] = json!(true),
            Some("unconfigured") => answer["only_outside"] = json!(true),
            _ => {}
        }
        if a_name_is_missing(&offers, &local) {
            answer["looking"] = json!(true);
        }
        Ok(answer)
    }

    /// Whether Home was set up to ask a model, so somebody should have listed
    /// it. A Home that never was has an empty list, and that is no fault.
    async fn was_given_models(&self) -> bool {
        let set_up = crate::api::model_provider_config::load_model_provider_operator_offers(
            &self.state.data_dir,
        );
        let started = match &self.state.provider_registry {
            Some(registry) => registry.sub_provider_schemes().await,
            None => Vec::new(),
        };
        started.iter().any(|name| name == "model") || !set_up.is_ok_and(|offers| offers.is_empty())
    }

    async fn begin(&self, params: Value) -> Answer {
        let begin: Begin = wanted(params)?;
        self.may_begin()?;
        let name = provider_request(self.context.principal_id(), &begin.request)?;
        let offers = self.offers().await;
        if !offers.is_ok() {
            return Err(refused(Why::Unavailable, MODELS_AWAY));
        }
        if let Some((home, _)) = super::gateway_model_remote::parse_remote_offer_id(&begin.model) {
            if other_home_away(offers.data(), Some(home)) {
                return Err(refused(
                    Why::NotFound,
                    say!("server.another_home_did_not_answer_look_again"),
                ));
            }
        }
        let offers = offers.data()["offers"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let offer = offers
            .iter()
            .find(|offer| offer["id"] == begin.model.as_str());
        let offer = offer.ok_or_else(|| refused(Why::NotFound, NOT_OFFERED))?;
        if let Some(waits) = waits_for(&begin.model, &self.decisions().await) {
            return Ok(json!({ "waits_for": waits, "said": NEEDS_YES, "at": now_ms() }));
        }
        let body = json!({
            "offer_id": begin.model,
            "operation": offer["operation"],
            "request_id": name,
            "input": input(offer, &begin)?,
        });
        let reply = self.model("runs_create", &body).await;
        if !reply.is_ok() {
            // The question itself may have led Home to ask the owner.
            if let Some(waits) = waits_for(&begin.model, &self.decisions().await) {
                return Ok(json!({ "waits_for": waits, "said": NEEDS_YES, "at": now_ms() }));
            }
            return Err(not_begun(&reply));
        }
        // A model of this Home says so in the run itself, which ended before it
        // began. The app asks again, under a new name.
        if reply.data()["terminal"]["error"]["code"] == "model_busy" {
            return Err(refused(Why::Conflict, BUSY));
        }
        match reply.data()["run_id"].as_str().filter(|run| is_run(run)) {
            Some(run) => Ok(json!({ "run": run, "at": now_ms() })),
            None => Err(refused(Why::Timeout, LOST)),
        }
    }

    /// Whether a question waits for a model of this computer that answers
    /// another one, perhaps for another person or in another window.
    async fn line(&self, params: Value) -> Answer {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Line {
            run: String,
            #[serde(default)]
            reading: bool,
        }
        let Line { run, reading } = wanted(params)?;
        let run = run_named(&run)?;
        if reading {
            let body = json!({ "run_id": run, "request_id": uuid_like_token() });
            let reply = self.model("runs_get", &body).await;
            return if reply.is_ok() && reply.data()["terminal"]["status"] == "completed" {
                Ok(json!({}))
            } else {
                Err(refused(Why::Unavailable, LOST))
            };
        }
        let body = json!({ "run_id": run, "request_id": uuid_like_token(), "after_sequence": 0 });
        let reply = self.model("runs_events", &body).await;
        let events = reply.data()["events"].as_array().filter(|_| reply.is_ok());
        let Some(events) = events else {
            // Nobody knows it now. The answer itself says what is wrong.
            return Err(refused(Why::Unavailable, LOST));
        };
        // The service says once that a question waits, and once that it is its turn.
        let last = events
            .iter()
            .rev()
            .find_map(|event| match event["kind"].as_str() {
                Some("waiting") => Some(true),
                Some("started" | "text_delta" | "output") => Some(false),
                _ => (event["terminal"] == true).then_some(false),
            });
        let waits = last.unwrap_or_default();
        let ahead = reply.data()["ahead"].as_u64().unwrap_or_default().max(1);
        Ok(json!({ "waits": waits, "ahead": if waits { ahead } else { 0 } }))
    }

    async fn end(&self, params: Value) -> Answer {
        let ByRun { run } = wanted(params)?;
        let run = run_named(&run)?;
        let body = json!({ "run_id": run, "request_id": uuid_like_token() });
        let reply = self.model("runs_cancel", &body).await;
        match reply.is_ok() || reply.code() == "run_not_found" {
            true => Ok(json!({ "at": now_ms() })),
            false => Err(refused(
                Why::Unavailable,
                say!("server.home_could_not_stop_this_answer_try_again"),
            )),
        }
    }

    /// A model on this computer that a person chose stays on the device.
    async fn keep(&self, params: Value) -> Answer {
        let ByModel { model } = wanted(params)?;
        self.may_begin()?;
        let catalog = self.catalog().await;
        let local = catalog.as_ref().map(local_models).unwrap_or_default();
        let known = local
            .iter()
            .find(|own| own.offer.as_deref() == Some(&model));
        let Some(known) = known else {
            // One that Home does not keep files of. There is nothing to do.
            return Ok(json!({ "at": now_ms() }));
        };
        let request = json!({
            "request_id": format!("model-{}", uuid_like_token()),
            "capsule": "assistant",
            "interface": "elastos.assistant.model",
            "method": "content.retention",
            "input": { "cid": known.cid, "keep": true },
        });
        let request = wanted(request)?;
        let owner = gateway_capsule_catalog::preparation_owner(&self.state.data_dir);
        let (state, headers) = self.at();
        let reply =
            capsule_interface_invoke(state, headers, owner.map(Extension), Json(request)).await;
        let reply = heard(reply).await;
        let kept = reply.status.is_success()
            && reply.body["output"]["cid"] == known.cid.as_str()
            && reply.body["output"]["kept"] == true;
        match kept {
            true => Ok(json!({ "at": now_ms() })),
            false => Err(refused(
                Why::Unavailable,
                say!("server.home_could_not_keep_this_model_on_this_device"),
            )),
        }
    }

    /// The person's agents. Only the owner has any; for everybody else, and
    /// while agents are off, the list is empty. One that Home could not read
    /// is not called empty, and agents are not called off for it.
    async fn agents(&self) -> Answer {
        let (state, headers) = self.at();
        let reply = heard(agents_list(state, headers).await).await;
        let said = reply.body["message"].as_str().unwrap_or_default();
        if said == super::gateway_agents::WALLET_SESSION_AGENT_REFUSAL {
            // They may be on, and at work.
            return Err(refused(Why::Denied, AGENTS_NEED_A_PASSKEY));
        }
        let off = [crate::agents::NOT_ENABLED, crate::agents::FEATURE_OFF].contains(&said);
        let agents = reply.body["agents"].as_array();
        if agents.is_none() && !off && reply.status != StatusCode::FORBIDDEN {
            return Err(refused(Why::Unavailable, AGENTS_AWAY));
        }
        let rows: Vec<Value> = agents
            .into_iter()
            .flatten()
            .filter_map(shown_agent)
            .collect();
        Ok(json!({ "on": agents.is_some(), "agents": rows, "at": now_ms() }))
    }

    async fn stop_agent(&self, params: Value) -> Answer {
        let ById { id } = wanted(params)?;
        let (state, headers) = self.at();
        let body = Bytes::from(json!({ "agent_id": id }).to_string());
        let reply = heard(agents_stop(state, headers, body).await).await;
        reply.stop_answer()
    }
}

impl Reply {
    fn stop_answer(&self) -> Answer {
        if self.status == StatusCode::CONFLICT
            && matches!(self.code(), "agent_no_session" | "agent_already_stopped")
        {
            return Ok(json!({ "state": "stopped", "at": now_ms() }));
        }
        if !self.status.is_success() {
            let kind = match self.status {
                StatusCode::FORBIDDEN => Why::Denied,
                StatusCode::CONFLICT => Why::NotFound,
                _ => Why::Unavailable,
            };
            let said = match kind {
                Why::Denied => say!("server.only_the_owner_of_this_home_can_stop_its"),
                Why::NotFound => AGENT_GONE,
                _ => say!("server.home_could_not_stop_this_agent_try_again"),
            };
            return Err(refused(kind, said));
        }
        let some = |key: &str| {
            self.body[key]
                .as_array()
                .is_some_and(|list| !list.is_empty())
        };
        let state = if some("stopping") {
            "stopping"
        } else {
            "stopped"
        };
        let mut answer = json!({ "state": state, "at": now_ms() });
        if let Some(step) = self.body["unknown"][0]["request_id"].as_str() {
            answer["unknown"] = json!(step);
        }
        Ok(answer)
    }
}

fn shown_agent(agent: &Value) -> Option<Value> {
    if agent["retired_at"].is_u64() {
        return None;
    }
    let id = agent["agent_id"].as_str()?;
    let name = agent["display_name"].as_str().unwrap_or_default();
    let active = agent["active"] == true;
    let state = match (agent["stopping"] == true, agent["running"] == true, active) {
        (true, _, _) => "stopping",
        (_, true, _) => "running",
        (_, _, true) => "idle",
        (_, _, false) => "disabled",
    };
    let mut row = json!({ "id": id, "name": name, "active": active, "state": state });
    let plan = &agent["plan"];
    if plan["open"] == false {
        if let Some(text) = plan["text"].as_str() {
            row["outcome"] = json!(text);
        }
        if let Some(file) = plan["file"].as_str() {
            row["file"] = json!(file);
        }
    }
    Some(row)
}

/// What the owner said about one model outside this Home.
struct Decision {
    /// The entry of the inbox that asks.
    entry: String,
    offer: String,
    status: &'static str,
}

impl Decision {
    #[cfg(unix)]
    fn of(route: &crate::api::model_provider_egress_decision::HostedRouteSummary) -> Self {
        Self {
            entry: format!("external-http-request:{}", route.id),
            offer: route.offer_id.clone(),
            status: route.status,
        }
    }
}

/// The open question about this model, unless there is a yes that holds.
fn waits_for(offer: &str, decisions: &[Decision]) -> Option<String> {
    let mut own = decisions.iter().filter(|decision| decision.offer == offer);
    if own.clone().any(|decision| decision.status == "approved") {
        return None;
    }
    let open = own.find(|decision| decision.status == "pending")?;
    Some(open.entry.clone())
}

/// A model of this computer, as the catalog has it.
#[derive(Debug, PartialEq, Eq)]
struct Local {
    cid: String,
    name: String,
    offer: Option<String>,
    here: bool,
    ready: bool,
    getting: Option<(u64, u64)>,
    waiting_for_space: bool,
    starting: bool,
}

/// States of a preparation that still fetches or checks files.
const GETTING: [&str; 4] = ["reserved", "preparing", "verifying", "admission_pending"];

fn other_home_away(data: &Value, home: Option<&str>) -> bool {
    data["remote_services"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|service| {
            home.is_none_or(|id| service["grant_id"] == id)
                && matches!(
                    service["status"].as_str(),
                    Some(
                        crate::carrier::SERVICE_PROVIDER_UNREACHABLE
                            | super::gateway_model_remote::TRANSPORT_INTERRUPTED
                    )
                )
        })
}

fn local_models(catalog: &Value) -> Vec<Local> {
    if catalog["model_catalog_state"] != "verified" {
        return Vec::new();
    }
    let rows = catalog["capsules"].as_array().into_iter().flatten();
    let rows = rows.filter(|row| row["source"] == "signed-model-catalog");
    rows.filter_map(|row| {
        let of = &row["model_runtime"];
        let work = &of["preparation"];
        let stopping = work["cancel_requested"] == true;
        let state = work["state"].as_str().unwrap_or_default();
        let count = |key: &str| work[key].as_u64().unwrap_or_default();
        let bytes = (count("completed_bytes"), count("total_bytes"));
        let (here, ready) = (of["admitted"] == true, of["dispatch_ready"] == true);
        Some(Local {
            cid: row["cid"].as_str()?.into(),
            name: row["title"].as_str()?.into(),
            offer: of["offer_id"].as_str().filter(|_| ready).map(str::to_owned),
            here,
            ready,
            getting: (GETTING.contains(&state) && !stopping).then_some(bytes),
            waiting_for_space: state == "capacity_pending" && !stopping,
            starting: here
                && !ready
                && !stopping
                && work["activation_pending"] == true
                && work["failure_class"].is_null()
                && of["dispatch_unavailable_reason"].is_null(),
        })
    })
    .collect()
}

/// An offer with the raw name of a model on this computer. It is shown by its
/// catalog row, which has the name for a person.
fn is_raw(offer: &str) -> bool {
    let hex = |ch: u8| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch);
    offer
        .strip_prefix("model:")
        .is_some_and(|name| name.len() == 64 && name.bytes().all(hex))
}

/// A model of this Home needs both: somebody who offers it, and its row in the
/// catalog. The two come from two places, so for a moment one can be missing.
fn a_name_is_missing(offers: &[Value], local: &[Local]) -> bool {
    let offered = |id: &str| offers.iter().any(|offer| offer["id"] == id);
    let named = |id: &str| local.iter().any(|own| own.offer.as_deref() == Some(id));
    let ids = offers.iter().filter_map(|offer| offer["id"].as_str());
    ids.filter(|id| is_raw(id)).any(|id| !named(id))
        || local
            .iter()
            .filter_map(|own| own.offer.as_deref())
            .any(|id| !offered(id))
}

fn has(offer: &Value, key: &str, kind: &str) -> bool {
    let kinds = offer[key].as_array().into_iter().flatten();
    kinds.into_iter().any(|own| own == kind)
}

fn makes(offer: &Value) -> Option<&'static str> {
    let both = |kind| has(offer, "input_modalities", kind) && has(offer, "output_modalities", kind);
    match offer["operation"].as_str()? {
        "image.generate" if both("application/json") => Some("image"),
        "video.generate" if both("application/json") => Some("video"),
        _ if both("text/plain") => Some("text"),
        _ => None,
    }
}

fn word<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key]
        .as_str()
        .map(str::trim)
        .filter(|word| !word.is_empty())
}

/// Who runs it, who reads the messages, who pays, and what holds.
fn facts(offer: &Value) -> (&'static str, String, Vec<Value>) {
    let hosted = offer["hosted"].as_object().map(|_| &offer["hosted"]);
    let remote = offer["remote_service"]
        .as_object()
        .map(|_| &offer["remote_service"]);
    let person = remote.map(|remote| word(remote, "display_name").unwrap_or("Another Home"));
    let service =
        hosted.map(|hosted| word(hosted, "backend_provider_label").unwrap_or("An outside service"));
    let (place, goes_to) = match (person, service) {
        (None, None) => ("this-computer", "This Home".to_string()),
        (Some(person), None) => ("someone", person.into()),
        (None, Some(service)) => ("outside", service.into()),
        (Some(person), Some(service)) => ("someone", format!("{person}, then {service}")),
    };
    let mut facts = Vec::new();
    let mut fact = |term: &str, value: String| {
        if !value.is_empty() {
            facts.push(json!({ "term": term, "value": value }));
        }
    };
    let runs = service.or(person).unwrap_or("This Home");
    fact("Who runs it", runs.into());
    fact("Your messages go to", goes_to.clone());
    let payer = match (person, hosted) {
        (Some(person), Some(_)) => format!("The Home of {person}"),
        (None, Some(hosted)) => match word(hosted, "payer") {
            None | Some("this Home") => "This Home".into(),
            Some(payer) => payer.into(),
        },
        _ => String::new(),
    };
    fact("Who pays", payer);
    fact("Limits", limits(&offer["policy"]));
    let privacy = match (person, hosted) {
        (None, None) => "Nothing leaves this Home".into(),
        (Some(_), None) => "Your messages leave this Home".into(),
        (Some(person), Some(_)) => format!(
            say!("server.the_home_of_person_and_runs_get_your_messages"),
            person = person,
            runs = runs
        ),
        (None, Some(hosted)) => word(hosted, "privacy_policy_ref")
            .unwrap_or("How long it keeps your messages is not known")
            .into(),
    };
    fact("Privacy", privacy);
    (place, goes_to, facts)
}

fn limits(policy: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(count) = policy["concurrency_limit"].as_u64() {
        parts.push(match count {
            1 => "One answer at a time".to_string(),
            count => format!("{count} answers at a time"),
        });
    }
    if let Some(bytes) = policy["input_bytes_limit"].as_u64() {
        parts.push(format!("questions up to {bytes} bytes"));
    }
    if let Some(ms) = policy["runtime_ms_limit"].as_u64() {
        parts.push(format!("{} seconds for an answer", ms / 1000));
    }
    parts.join("; ")
}

fn rows(offers: &[Value], local: &[Local], decisions: &[Decision]) -> Vec<Value> {
    let mut rows = Vec::new();
    for offer in offers {
        let (Some(id), Some(makes)) = (word(offer, "id"), makes(offer)) else {
            continue;
        };
        let own = local
            .iter()
            .find(|model| model.offer.as_deref() == Some(id));
        if own.is_none() && is_raw(id) {
            // Its catalog row is not there yet; it comes with the next look.
            continue;
        }
        let (place, goes_to, facts) = facts(offer);
        let name = own.map(|own| own.name.as_str()).or(word(offer, "title"));
        let mut row = json!({
            "id": id, "name": name.unwrap_or("Model"), "where": place, "makes": makes,
            "ready": true, "goes_to": goes_to, "facts": facts,
        });
        if let Some(own) = own {
            row["cid"] = json!(own.cid);
        }
        let tokens = |key: &str| offer["context"][key].as_u64();
        if let (Some(window), Some(answer)) =
            (tokens("context_window_tokens"), tokens("max_output_tokens"))
        {
            row["context"] = json!({ "window": window, "answer": answer });
        }
        if let Some(bytes) = offer["policy"]["input_bytes_limit"].as_u64() {
            // Home refuses a longer question, so the app fits it in before.
            row["most_bytes"] = json!(bytes);
        }
        if let Some(entry) = waits_for(id, decisions) {
            row["ready"] = json!(false);
            row["why"] = json!("It needs your yes first");
            row["waits_for"] = json!(entry);
        }
        rows.push(row);
    }
    for model in local.iter().filter(|model| !model.ready) {
        let mut row = json!({
            "id": model.cid, "cid": model.cid, "name": model.name, "where": "this-computer",
            "makes": "text", "ready": false, "goes_to": "This Home",
        });
        match (model.getting, model.starting) {
            (Some((done, of)), _) => row["getting"] = json!({ "done": done, "of": of }),
            (None, _) if model.waiting_for_space => {
                row["getting"] = json!({ "done": 0, "of": 0 });
                row["why"] = json!("It is waiting for room on this Home");
            }
            (None, true) => {
                row["getting"] = json!({ "done": 0, "of": 0 });
                row["why"] = json!("It is being made ready");
            }
            // One that could be fetched is not offered here; Marketplace has it.
            (None, false) if !model.here => continue,
            (None, false) => row["why"] = json!("It is on this Home but did not start"),
        }
        rows.push(row);
    }
    rows
}

/// The question as this model takes it.
fn input(offer: &Value, begin: &Begin) -> Answer {
    let makes = makes(offer).ok_or_else(|| refused(Why::NotFound, NOT_OFFERED))?;
    if makes != "text" {
        let prompt = begin.prompt.as_deref().map(str::trim).unwrap_or_default();
        if prompt.is_empty() || !begin.messages.is_empty() {
            return Err(refused(
                Why::Invalid,
                say!("server.a_picture_needs_words_that_describe_it"),
            ));
        }
        let schema = format!("elastos.model.input.{makes}/v1");
        return Ok(json!({ "schema": schema, "prompt": prompt }));
    }
    let asked = begin
        .messages
        .last()
        .is_some_and(|last| last.who == Who::Person);
    if begin.prompt.is_some() || !asked {
        return Err(refused(
            Why::Invalid,
            say!("server.a_question_ends_with_the_words_of_the_person"),
        ));
    }
    let mut input = Map::new();
    if has(offer, "input_schemas", TEXT_V2) {
        let role = |who| match who {
            Who::System => "system",
            Who::Person => "user",
            Who::Assistant => "assistant",
        };
        let messages = begin.messages.iter();
        let messages = messages.map(|said| json!({ "role": role(said.who), "content": said.text }));
        input.insert("schema".into(), TEXT_V2.into());
        input.insert("messages".into(), messages.collect());
    } else {
        input.insert("schema".into(), TEXT_V1.into());
        input.insert("prompt".into(), transcript(&begin.messages).into());
    }
    if let Some(tokens) = begin.max_tokens.filter(|tokens| *tokens > 0) {
        if offer["context"].is_object() {
            input.insert("max_output_tokens".into(), tokens.into());
        }
    }
    Ok(Value::Object(input))
}

/// Older offers take one text.
fn transcript(messages: &[Said]) -> String {
    let said = messages.iter().filter(|said| !said.text.trim().is_empty());
    let lines = said.map(|said| match said.who {
        Who::System => said.text.trim().to_string(),
        Who::Person => format!("User: {}", said.text.trim()),
        Who::Assistant => format!("Assistant: {}", said.text.trim()),
    });
    let mut lines: Vec<String> = lines.collect();
    lines.push("Assistant:".into());
    lines.join("\n\n")
}

fn is_run(run: &str) -> bool {
    let fits = (1..=80).contains(&run.len());
    fits && run
        .bytes()
        .all(|ch| ch.is_ascii_alphanumeric() || b"_.:-".contains(&ch))
}

fn run_named(run: &str) -> Answer<&str> {
    is_run(run)
        .then_some(run)
        .ok_or_else(|| refused(Why::NotFound, GONE))
}

/// A sentence of Home that a person can use, or `otherwise`.
fn said(message: &Value, otherwise: &str) -> String {
    let message = message.as_str().map(str::trim).unwrap_or_default();
    let technical = [
        "runtime", "capsule", "provider", "schema", "carrier", "offer_id", "run_id",
    ];
    let small = message.to_lowercase();
    let plain = !message.is_empty()
        && message.len() <= 600
        && super::gateway_library_service::is_a_sentence(message)
        && !technical.iter().any(|word| small.contains(word));
    if plain { message } else { otherwise }.to_string()
}

/// Why no run began.
fn not_begun(reply: &Reply) -> Refused {
    let message = &reply.body["message"];
    match (reply.code(), reply.reason()) {
        ("model_busy", _) => refused(Why::Conflict, BUSY),
        ("selection_unavailable", _) => refused(Why::NotFound, NOT_OFFERED),
        ("approval_denied", _) => refused(Why::Denied, SAID_NO),
        ("carrier_www_unavailable", _) => refused(Why::Denied, WEB_OFF),
        ("policy_limit" | "context_rejected", _) => refused(Why::Invalid, LONG),
        ("history_full", _) => refused(Why::Unavailable, HISTORY_FULL),
        ("history_needs_recovery", _) => refused(Why::Unavailable, HISTORY_OLD),
        ("model_invocation_refused" | "remote_model_invocation_refused", "request_expired") => {
            refused(Why::Unavailable, TOO_LATE)
        }
        (_, "authority_timeout") => refused(Why::Unavailable, NOT_CHECKED),
        ("remote_model_invocation_refused", _) => refused(Why::Denied, NO_LONGER_SHARED),
        _ if reply.status == StatusCode::FORBIDDEN => {
            refused(Why::Denied, said(message, NOT_OFFERED))
        }
        // The Home of the other person went away in the middle: it may have
        // begun there.
        (super::gateway_model_remote::TRANSPORT_INTERRUPTED, _) => refused(Why::Timeout, LOST),
        _ => refused(Why::Unavailable, said(message, FAILED)),
    }
}

/// Why an answer did not come to its end.
fn broken_off(error: &Value) -> Refused {
    match error["code"].as_str().unwrap_or_default() {
        "home_locked" => refused(Why::Denied, LOCKED),
        "carrier_www_unavailable" => refused(Why::Denied, WEB_OFF),
        "hosted_access_ended_during_reply" => refused(Why::Denied, ACCESS_ENDED),
        "context_rejected" => refused(Why::Invalid, LONG),
        "backend_timeout" => refused(
            Why::Unavailable,
            say!("assistant.the_model_took_too_long_try_again_or_choose"),
        ),
        "model_busy" => refused(Why::Unavailable, BUSY),
        "rate_limited" => refused(Why::Unavailable, TOO_MANY),
        "authentication_rejected" => refused(Why::Denied, KEY_REFUSED),
        "transport_interrupted" => refused(Why::Unavailable, BROKE_OFF),
        "history_full" => refused(Why::Unavailable, HISTORY_FULL),
        "settlement_unknown" => refused(Why::Timeout, LOST),
        _ => refused(Why::Unavailable, said(&error["message"], FAILED)),
    }
}

/// One look at a run: what is new, and whether it ended.
#[derive(Debug, Default, PartialEq)]
struct Look {
    text: String,
    cursor: u64,
    more: bool,
    ended: Option<Answer<Option<Value>>>,
}

/// Reads one page of events. Home's provider counts them up; a page that does
/// not is no page.
fn look(page: &Value, after: u64) -> Option<Look> {
    let cursor = page["next_cursor"]
        .as_u64()
        .filter(|cursor| *cursor >= after)?;
    let mut look = Look {
        cursor,
        more: page["has_more"] == true,
        ..Look::default()
    };
    let mut last = after;
    let not_kept = page["output_retained"] == false;
    for event in page["events"].as_array()? {
        let sequence = event["sequence"].as_u64()?;
        if sequence <= after {
            continue;
        }
        if sequence <= last {
            return None;
        }
        last = sequence;
        let data = &event["data"];
        match event["kind"].as_str().unwrap_or_default() {
            "text_delta" => look
                .text
                .push_str(data["text"].as_str().unwrap_or_default()),
            "output" | "completed" => {
                let kept = !not_kept && data["output_retained"] != false;
                look.ended = Some(match kept {
                    true => Ok(Some(data.clone())),
                    false => Err(refused(Why::NotFound, NOT_KEPT)),
                });
            }
            "cancelled" if data["code"] == "home_locked" => {
                look.ended = Some(Err(refused(Why::Denied, LOCKED)));
            }
            "cancelled" if data["code"] == super::gateway_model_service::MODEL_SHARE_ENDED_CODE => {
                let said = super::gateway_model_service::MODEL_SHARE_ENDED_MESSAGE;
                look.ended = Some(Err(refused(Why::Denied, said)));
            }
            "cancelled" => {
                look.ended = Some(Err(refused(
                    Why::Conflict,
                    say!("server.this_answer_was_stopped"),
                )));
            }
            "failed" => look.ended = Some(Err(broken_off(data))),
            "settlement_unknown" => look.ended = Some(Err(refused(Why::Timeout, LOST))),
            _ if event["terminal"] == true && look.ended.is_none() => look.ended = Some(Ok(None)),
            _ => {}
        }
    }
    (cursor >= last).then_some(look)
}

/// What the model made, when it is no text: its name, and the one under which
/// Home shows it.
fn picture_of(output: &Value) -> Option<Value> {
    let resource = output["resource_id"]
        .as_str()
        .filter(|name| !name.is_empty())?;
    // The proxy gives us a validated name relative to its output type.
    let schema = output["schema"].as_str()?;
    match schema {
        MODEL_OBJECT_OUTPUT_SCHEMA => Some(json!({
            "schema": schema, "resource": format!("localhost://object/{resource}"),
        })),
        MODEL_CONTENT_OUTPUT_SCHEMA => Some(json!({
            "schema": schema, "resource": resource, "picture": format!("assistant/{resource}"),
        })),
        _ => None,
    }
}

/// Where a follower is in an answer. Whoever follows gives it back as it is.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Place {
    after: u64,
    /// Looks that failed since the last one that did not.
    #[serde(default)]
    failed: usize,
    /// Something of the answer was brought already.
    #[serde(default)]
    any: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct More {
    run: String,
    after: Place,
}

/// What [`more`] is asked first about this run.
pub(super) fn from_its_first_word(run: &str) -> Value {
    json!({ "run": run, "after": Place::default() })
}

/// The operation `follow`: the answer of a run from its first byte to its end.
/// `ask` of another app goes the same way.
/// It takes minutes, so it goes in looks: [`answer`] gives the first place, and
/// this what is new there: `{text, ended, after}`. Whoever stops looking leaves
/// the run alone; only `end` stops it.
pub(in crate::api) async fn more(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: Value,
) -> Answer {
    let More { run, after: place } = wanted(params)?;
    let run = run_named(&run)?;
    let ask = Asker::new(state, context, "assistant")?;
    let body = json!({
        "run_id": run, "request_id": uuid_like_token(), "after_sequence": place.after,
    });
    let reply = ask.model("runs_events", &body).await;
    let seen = reply
        .is_ok()
        .then(|| look(reply.data(), place.after))
        .flatten();
    let Some(mut seen) = seen else {
        match (reply.code(), reply.status) {
            ("run_not_found", _) => return Err(refused(Why::NotFound, GONE)),
            ("home_locked", _) => return Err(refused(Why::Denied, LOCKED)),
            (_, StatusCode::FORBIDDEN) => return Err(refused(Why::Denied, NOT_SIGNED_IN)),
            _ if place.failed + 1 >= FAILED_LOOKS => return Err(refused(Why::Timeout, LOST)),
            _ => {}
        }
        let after = Place {
            failed: place.failed + 1,
            ..place
        };
        return Ok(json!({ "text": "", "ended": false, "after": after }));
    };
    let any = place.any || !seen.text.is_empty();
    let ended = seen.ended.is_some();
    if let Some(end) = seen.ended.take() {
        // What came with the end still belongs to the answer; the reason for a
        // bad end comes with the next look.
        if let (Err(_), false) = (&end, seen.text.is_empty()) {
            let after = Place {
                after: seen.cursor - 1,
                failed: 0,
                any,
            };
            return Ok(json!({ "text": seen.text, "ended": false, "after": after }));
        }
        let elsewhere = end.is_err() && is_elsewhere(state, context, run);
        let output = ended_here(end, elsewhere)?.unwrap_or_default();
        if !any {
            // An answer that came in one piece, or a picture.
            seen.text = match picture_of(&output) {
                Some(made) => made.to_string(),
                None => output["text"].as_str().unwrap_or_default().to_string(),
            };
        }
    }
    let after = Place {
        after: seen.cursor,
        failed: 0,
        any,
    };
    Ok(json!({ "text": seen.text, "ended": ended, "after": after }))
}

/// How the answer ended, as this person reads it. Only the owner of a model can
/// say yes to its online access again.
fn ended_here(end: Answer<Option<Value>>, elsewhere: bool) -> Answer<Option<Value>> {
    end.map_err(|why| match elsewhere && why.said == ACCESS_ENDED {
        true => refused(why.why, THEIR_ACCESS_ENDED),
        false => why,
    })
}

/// Whether this run is on the Home of somebody else.
fn is_elsewhere(state: &GatewayState, context: &HomeLaunchTokenContext, run: &str) -> bool {
    let route = super::gateway_model_remote::remote_run_route;
    matches!(
        route(&state.data_dir, context.principal_id(), run),
        Ok(Some(_))
    )
}

/// Home's answer to one call, for the person who opened the app.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: Value,
) -> Answer {
    let page = match operation {
        "agents" | "stop-agent" => SYSTEM_CAPSULE_ID,
        _ => "assistant",
    };
    let ask = Asker::new(state, context, page)?;
    match operation {
        "models" => {
            let Nothing {} = wanted(params)?;
            ask.models().await
        }
        "begin" => ask.begin(params).await,
        "line" => ask.line(params).await,
        "end" => ask.end(params).await,
        "keep" => ask.keep(params).await,
        "agents" => {
            let Nothing {} = wanted(params)?;
            ask.agents().await
        }
        "stop-agent" => ask.stop_agent(params).await,
        "follow" => {
            let ByRun { run } = wanted(params)?;
            let run = run_named(&run)?;
            Ok(from_its_first_word(run))
        }
        _ => Err(super::gateway_app_services::unknown()),
    }
}

/// The bytes of a picture that an answer named.
pub(in crate::api) async fn picture(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    name: &str,
) -> Answer<Vec<u8>> {
    let none = || refused(Why::NotFound, say!("server.home_has_no_such_picture"));
    let cid = name.strip_prefix("assistant/").ok_or_else(none)?;
    let ask = Asker::new(state, context, "assistant")?;
    let (state, headers) = ask.at();
    let response = serve_ipfs_cid_root(state, headers, Path(cid.to_string())).await;
    if !response.status().is_success() {
        return Err(none());
    }
    // As large as Home shows a picture from a file.
    let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024 * 1024).await;
    bytes.map(|bytes| bytes.to_vec()).map_err(|_| none())
}

#[cfg(test)]
#[path = "gateway_assistant_service/tests.rs"]
mod tests;
