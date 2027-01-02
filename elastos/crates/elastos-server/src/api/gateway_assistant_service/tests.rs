use std::collections::HashMap;
use std::sync::Arc;

use elastos_runtime::provider::{
    Provider, ProviderCarrierInvoker, ProviderCarrierRoute, ProviderError, ProviderInvocation,
    ProviderRegistry, ResourceRequest, ResourceResponse,
};

use super::super::gateway_tests::resident_launch::{signed_in_guest, signed_in_owner};
use super::*;

#[path = "built_app.rs"]
mod built_app;

const CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
const RUN: &str = "run:sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// A model provider that answers what the test says and keeps what it heard.
#[derive(Clone, Default)]
struct Provides {
    heard: Arc<Mutex<Vec<Value>>>,
    /// The answers of each operation, in their order; the last one stays.
    answers: Arc<Mutex<HashMap<String, VecDeque<Value>>>>,
}

impl Provides {
    fn says(&self, operation: &str, answers: Vec<Value>) {
        let mut all = self.answers.lock().unwrap();
        all.insert(operation.into(), answers.into());
    }

    fn heard(&self, operation: &str) -> Vec<Value> {
        let heard = self.heard.lock().unwrap();
        heard
            .iter()
            .filter(|request| request["op"] == operation)
            .cloned()
            .collect()
    }
}

#[async_trait::async_trait]
impl Provider for Provides {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("not used here".into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["model"]
    }

    fn name(&self) -> &'static str {
        "a-model-provider-for-tests"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.heard.lock().unwrap().push(request.clone());
        let operation = request["op"].as_str().unwrap_or_default();
        let mut all = self.answers.lock().unwrap();
        let answers = all.entry(operation.into()).or_default();
        let answer = match answers.len() {
            0 => None,
            1 => answers.front().cloned(),
            _ => answers.pop_front(),
        };
        answer.ok_or_else(|| ProviderError::Provider("nothing to say".into()))
    }
}

/// The model of another Home, which answers over the network.
#[async_trait::async_trait]
impl ProviderCarrierInvoker for Provides {
    async fn invoke_carrier_provider(
        &self,
        _: &ProviderCarrierRoute,
        _: &ProviderInvocation,
        request: Value,
    ) -> Result<Value, ProviderError> {
        self.send_raw(&request).await
    }
}

fn ok(data: Value) -> Value {
    json!({ "status": "ok", "data": data })
}

fn offer(id: &str, title: &str) -> Value {
    json!({
        "id": id, "title": title, "operation": "text.generate", "stream_output": true,
        "input_modalities": ["text/plain"], "output_modalities": ["text/plain"],
        "input_schemas": [TEXT_V1, TEXT_V2],
        "context": { "context_window_tokens": 32768, "max_output_tokens": 8192 },
        "policy": { "concurrency_limit": 1, "input_bytes_limit": 65536, "runtime_ms_limit": 600000 },
    })
}

type AtHome = (
    tempfile::TempDir,
    GatewayState,
    HomeLaunchTokenContext,
    Provides,
);

/// The owner of a Home with one model opened Assistant.
async fn at_home() -> AtHome {
    at_home_of(signed_in_owner).await
}

async fn at_home_of(person: fn(&std::path::Path) -> HomeLaunchTokenContext) -> AtHome {
    let dir = tempfile::tempdir().unwrap();
    let provides = Provides::default();
    provides.says(
        "offers_list",
        vec![ok(json!({ "offers": [offer("qwen-local", "Qwen")] }))],
    );
    let registry = Arc::new(ProviderRegistry::new());
    let provider = Arc::new(provides.clone());
    registry
        .register_sub_provider("model", provider)
        .await
        .unwrap();
    let state = GatewayState {
        provider_registry: Some(registry),
        ..super::super::gateway_tests::test_state(dir.path())
    };
    let context = person(dir.path());
    (dir, state, context, provides)
}

fn question(request: &str) -> Value {
    json!({ "request": request, "model": "qwen-local", "max_tokens": 512, "messages": [
        { "who": "system", "text": "Be short." }, { "who": "person", "text": "Hello?" }] })
}

fn page(cursor: u64, more: bool, events: Vec<Value>) -> Value {
    ok(json!({ "next_cursor": cursor, "has_more": more, "events": events }))
}

fn delta(sequence: u64, text: &str) -> Value {
    json!({ "sequence": sequence, "kind": "text_delta", "data": { "text": text }, "terminal": false })
}

fn end_of(sequence: u64, kind: &str, data: Value) -> Value {
    json!({ "sequence": sequence, "kind": kind, "data": data, "terminal": true })
}

/// Follows a run to its end, as Home does it for a task.
async fn follow(state: &GatewayState, context: &HomeLaunchTokenContext) -> (String, Answer<()>) {
    let mut all = String::new();
    let mut next = answer(state, context, "follow", json!({ "run": RUN }))
        .await
        .unwrap();
    for _ in 0..40 {
        let seen = match more(
            state,
            context,
            json!({ "run": RUN, "after": next["after"] }),
        )
        .await
        {
            Ok(seen) => seen,
            Err(why) => return (all, Err(why)),
        };
        all.push_str(seen["text"].as_str().unwrap());
        if seen["ended"] == true {
            return (all, Ok(()));
        }
        next = seen;
    }
    panic!("the answer never ends");
}

#[tokio::test]
async fn a_question_is_asked_once_and_its_answer_comes_from_the_first_byte() {
    let (_dir, state, context, provides) = at_home().await;
    let running = ok(json!({ "run_id": RUN, "status": "running", "sequence_cursor": 0 }));
    provides.says("runs_create", vec![running]);
    let begun = answer(&state, &context, "begin", question("ask-1"))
        .await
        .unwrap();
    assert_eq!(begun["run"], RUN);
    assert!(begun["at"].as_u64().unwrap() > 1_700_000_000_000);
    let again = answer(&state, &context, "begin", question("ask-1"))
        .await
        .unwrap();
    assert_eq!(again["run"], RUN);
    let heard = provides.heard("runs_create");
    let name = |heard: &Value| {
        heard["runtime_binding"]["request_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        name(&heard[0]),
        name(&heard[1]),
        "the same question has the same name"
    );
    assert!(name(&heard[0]).starts_with("model-v1:"));
    assert_eq!(heard[0]["runtime_binding"]["capsule_id"], "assistant");
    assert_eq!(
        heard[0]["input"],
        json!({ "schema": TEXT_V2, "max_output_tokens": 512, "messages": [
        { "role": "system", "content": "Be short." }, { "role": "user", "content": "Hello?" }] })
    );
    answer(&state, &context, "begin", question("ask-2"))
        .await
        .unwrap();
    assert_ne!(name(&provides.heard("runs_create")[2]), name(&heard[0]));

    provides.says(
        "runs_events",
        vec![
            page(1, true, vec![delta(1, "Grü")]),
            json!({ "status": "error", "code": "provider_error", "message": "for a moment" }),
            page(3, false, vec![delta(1, "Grü"), delta(3, "ße")]),
            page(
                4,
                false,
                vec![end_of(
                    4,
                    "completed",
                    json!({ "schema": "x", "text": "Grüße" }),
                )],
            ),
        ],
    );
    let (all, end) = follow(&state, &context).await;
    assert_eq!((all.as_str(), end), ("Grüße", Ok(())));
    let after: Vec<u64> = provides
        .heard("runs_events")
        .iter()
        .map(|heard| heard["after_sequence"].as_u64().unwrap())
        .collect();
    assert_eq!(after, [0, 1, 1, 3]);
}

#[tokio::test]
async fn reading_a_reply_checks_the_run_without_replaying_its_text() {
    let (_dir, state, context, provides) = at_home().await;
    provides.says(
        "runs_get",
        vec![ok(
            json!({"run_id": RUN, "terminal":{"status":"completed"}}),
        )],
    );
    let reply = answer(
        &state,
        &context,
        "line",
        json!({"run": RUN, "reading": true}),
    )
    .await
    .unwrap();
    assert_eq!(reply, json!({}));
    assert_eq!(provides.heard("runs_get")[0]["run_id"], RUN);
    assert!(provides.heard("runs_events").is_empty());
}

#[tokio::test]
async fn every_end_of_an_answer_has_its_reason() {
    let (_dir, state, context, provides) = at_home().await;
    let failed = |code: &str| {
        end_of(
            1,
            "failed",
            json!({ "code": code, "message": "The Runtime says no" }),
        )
    };
    for (last, kind, text) in [
        (failed("carrier_www_unavailable"), Why::Denied, WEB_OFF),
        (
            failed("hosted_access_ended_during_reply"),
            Why::Denied,
            ACCESS_ENDED,
        ),
        (failed("rate_limited"), Why::Unavailable, TOO_MANY),
        (failed("authentication_rejected"), Why::Denied, KEY_REFUSED),
        (failed("transport_interrupted"), Why::Unavailable, BROKE_OFF),
        (failed("history_full"), Why::Unavailable, HISTORY_FULL),
        (
            failed("backend_timeout"),
            Why::Unavailable,
            "The model took too long. Try again, or choose another model.",
        ),
        (failed("anything"), Why::Unavailable, FAILED),
        (
            end_of(1, "cancelled", json!({})),
            Why::Conflict,
            "This answer was stopped.",
        ),
        (
            end_of(1, "cancelled", json!({ "code": "home_locked" })),
            Why::Denied,
            LOCKED,
        ),
        (
            end_of(1, "cancelled", json!({ "code": "model_share_ended" })),
            Why::Denied,
            "This model is no longer shared with you, so the answer ended here.",
        ),
        (
            end_of(1, "settlement_unknown", json!({})),
            Why::Timeout,
            LOST,
        ),
        (
            end_of(1, "completed", json!({ "output_retained": false })),
            Why::NotFound,
            NOT_KEPT,
        ),
    ] {
        provides.says("runs_events", vec![page(1, false, vec![last])]);
        let why = follow(&state, &context).await.1.unwrap_err();
        assert_eq!((why.why, why.said.as_str()), (kind, text));
    }
    // The last words are not lost when the end is a bad one.
    provides.says(
        "runs_events",
        vec![
            page(
                3,
                false,
                vec![
                    delta(1, "half"),
                    delta(2, " of it"),
                    end_of(3, "failed", json!({})),
                ],
            ),
            page(3, false, vec![end_of(3, "failed", json!({}))]),
        ],
    );
    let (all, end) = follow(&state, &context).await;
    assert_eq!(
        (all.as_str(), end.unwrap_err().said.as_str()),
        ("half of it", FAILED)
    );
    // One that came in one piece.
    let whole = json!({ "schema": "elastos.model.output.text/v1", "text": "All of it" });
    provides.says(
        "runs_events",
        vec![page(1, false, vec![end_of(1, "output", whole)])],
    );
    assert_eq!(follow(&state, &context).await, ("All of it".into(), Ok(())));
    provides.says(
        "runs_events",
        vec![json!({ "status": "error", "code": "run_not_found" })],
    );
    let why = follow(&state, &context).await.1.unwrap_err();
    assert_eq!((why.why, why.said.as_str()), (Why::NotFound, GONE));
    let strange = json!({ "run": "../x y" });
    let why = answer(&state, &context, "follow", strange)
        .await
        .unwrap_err();
    assert_eq!(why.why, Why::NotFound);
}

/// The owner of a model on another Home ended its online access. Here nobody
/// can say yes to it again, so the person does not read that they could.
#[cfg(unix)]
#[tokio::test]
async fn the_end_of_somebody_elses_online_access_asks_nothing_of_the_person() {
    let (dir, state, context, provides) = at_home().await;
    let ended = json!({ "code": "hosted_access_ended_during_reply" });
    let last = || vec![page(1, false, vec![end_of(1, "failed", ended.clone())])];
    provides.says("runs_events", last());
    let why = follow(&state, &context).await.1.unwrap_err();
    assert_eq!((why.why, why.said.as_str()), (Why::Denied, ACCESS_ENDED));
    let route = json!({ "principal_id": context.principal_id(), "grant_id": "g",
        "peer_did": "did:key:z6Mkpeer", "offer_id": "remote:g:model", "request_id": "r",
        "created_at": crate::auth::now_ts() });
    assert!(!is_elsewhere(&state, &context, RUN));
    std::fs::write(
        dir.path().join("services-model-remote-runs.json"),
        json!({ "schema": "elastos.services.model-remote-runs/v1", "runs": { RUN: route } })
            .to_string(),
    )
    .unwrap();
    assert!(is_elsewhere(&state, &context, RUN));
    // The other Home has the run now, and this one does not know it.
    let theirs = Provides::default();
    let registry = state.provider_registry.as_ref().unwrap();
    registry.set_carrier_invoker(Arc::new(theirs.clone())).await;
    let unknown = json!({ "status": "error", "code": "run_not_found" });
    provides.says("runs_events", vec![unknown]);
    theirs.says("runs_events", last());
    let why = follow(&state, &context).await.1.unwrap_err();
    assert_eq!(theirs.heard("runs_events").len(), 1);
    assert_eq!(why.why, Why::Denied);
    assert_eq!(
        why.said,
        "The person who shares this model ended its online access, so the answer ended here."
    );
    assert!(ended_here(Ok(None), true).is_ok());
    let other = ended_here(Err(refused(Why::Timeout, LOST)), true).unwrap_err();
    assert_eq!(other.said, LOST);
}

/// Another app asks a model with `ask`. It gets every word that the model said,
/// and then why there are no more, in Home's words.
#[cfg(unix)]
#[tokio::test]
async fn another_app_gets_the_last_words_of_an_answer_that_breaks_off() {
    use crate::api::home_door::{App, ServiceCall, ServiceStep, Services};
    use elastos_compute::providers::screen::words::Service;
    let (_dir, state, context, provides) = at_home().await;
    let router = super::super::gateway_router(state.clone());
    let services = super::super::gateway_app_services::GatewayServices::new(router, &state);
    let ask = async |step: ServiceStep, params: Value| {
        let call = ServiceCall {
            step,
            service: Service::Assistant,
            operation: "ask".into(),
            params,
            consent: None,
            sign_in: None,
        };
        let app = App::Release("kit".into());
        let asker = (&context, &app, "run:test");
        services.service(asker, &call, &|| false).await
    };
    let running = ok(json!({ "run_id": RUN, "status": "running", "sequence_cursor": 0 }));
    provides.says("runs_create", vec![running]);
    let late = json!({ "code": "backend_timeout", "message": "The Runtime says no" });
    for (last, code, said) in [
        (
            end_of(3, "failed", late),
            "unavailable",
            "The model took too long. Try again, or choose another model.",
        ),
        (end_of(3, "settlement_unknown", json!({})), "timeout", LOST),
    ] {
        provides.says(
            "runs_events",
            vec![
                page(1, false, vec![delta(1, "one ")]),
                page(3, false, vec![delta(2, "two"), last.clone()]),
                page(3, false, vec![last]),
            ],
        );
        let question = json!({ "model": "qwen-local",
            "messages": [{ "who": "person", "text": "Hello?" }] });
        let mut look = ask(ServiceStep::Do, question).await;
        for text in ["one ", "two"] {
            let place = json!({ "run": RUN, "after": look["data"]["after"] });
            look = ask(ServiceStep::More, place).await;
            assert_eq!(look["data"]["text"], text, "{look}");
            assert_eq!(look["data"]["ended"], false, "{look}");
        }
        let place = json!({ "run": RUN, "after": look["data"]["after"] });
        let end = ask(ServiceStep::More, place).await;
        assert_eq!(
            (&end["code"], &end["message"]),
            (&json!(code), &json!(said))
        );
    }
}

#[tokio::test]
async fn a_question_behind_others_says_so_until_its_turn() {
    let (_dir, state, context, provides) = at_home().await;
    let kind = |sequence: u64, kind: &str| json!({ "sequence": sequence, "kind": kind, "data": {}, "terminal": false });
    let waiting = |ahead: Option<u64>| {
        let mut page = page(2, false, vec![kind(1, "running"), kind(2, "waiting")]);
        if let Some(ahead) = ahead {
            page["data"]["ahead"] = json!(ahead);
        }
        page
    };
    let started = vec![kind(1, "waiting"), kind(2, "started")];
    let whole = json!({ "schema": "elastos.model.output.text/v1", "text": "a" });
    provides.says(
        "runs_events",
        vec![
            waiting(Some(3)),
            waiting(None),
            page(2, false, started),
            page(1, false, vec![kind(1, "running")]),
            page(
                2,
                false,
                vec![kind(1, "waiting"), end_of(2, "output", whole)],
            ),
            page(
                2,
                false,
                vec![kind(1, "waiting"), end_of(2, "cancelled", json!({}))],
            ),
            json!({ "status": "error", "code": "provider_error" }),
        ],
    );
    let place = |waits: bool, ahead: u64| json!({ "waits": waits, "ahead": ahead });
    let run = || json!({ "run": RUN });
    for place in [
        place(true, 3),
        place(true, 1),
        place(false, 0),
        place(false, 0),
        place(false, 0),
        place(false, 0),
    ] {
        let said = answer(&state, &context, "line", run()).await;
        assert_eq!(said.unwrap(), place);
    }
    // Not known is not "no".
    let why = answer(&state, &context, "line", run()).await.unwrap_err();
    assert_eq!(why.why, Why::Unavailable);
    let strange = json!({ "run": "../x y" });
    let why = answer(&state, &context, "line", strange).await.unwrap_err();
    assert_eq!(why.why, Why::NotFound);
}

#[tokio::test]
async fn an_answer_that_nobody_can_see_is_not_waited_for_forever() {
    let (_dir, state, context, provides) = at_home().await;
    provides.says(
        "runs_events",
        vec![json!({ "status": "error", "code": "provider_error" })],
    );
    let why = follow(&state, &context).await.1.unwrap_err();
    assert_eq!((why.why, why.said.as_str()), (Why::Timeout, LOST));
    assert_eq!(provides.heard("runs_events").len(), FAILED_LOOKS);
}

#[tokio::test]
async fn only_the_persons_stop_ends_a_run() {
    let (_dir, state, context, provides) = at_home().await;
    provides.says("runs_events", vec![page(1, false, vec![delta(1, "a")])]);
    let first = answer(&state, &context, "follow", json!({ "run": RUN }))
        .await
        .unwrap();
    let seen = more(&state, &context, first).await.unwrap();
    assert_eq!(
        (&seen["text"], &seen["ended"]),
        (&json!("a"), &json!(false))
    );
    assert!(
        provides.heard("runs_cancel").is_empty(),
        "whoever looks away leaves it alone"
    );
    provides.says(
        "runs_cancel",
        vec![ok(json!({ "run_id": RUN, "status": "cancelled" }))],
    );
    answer(&state, &context, "end", json!({ "run": RUN }))
        .await
        .unwrap();
    assert_eq!(provides.heard("runs_cancel").len(), 1);
}

/// The programs beside Home name a fault in words of their own. A person reads
/// one only when it is a sentence of Home.
#[test]
fn the_words_of_a_program_are_no_sentence_for_a_person() {
    for words in [
        "model backend failed",
        "model backend transport was interrupted",
        "model backend rejected authentication",
        "model run was interrupted before settlement",
        "The model backend failed",
        "The Runtime says no.",
        "",
    ] {
        assert_eq!(said(&json!(words), FAILED), FAILED, "{words}");
    }
    let sentence = "The local model engine could not start. Check its installation and try again.";
    assert_eq!(said(&json!(sentence), FAILED), sentence);
}

#[tokio::test]
async fn a_question_that_did_not_begin_says_why() {
    let (_dir, state, context, provides) = at_home().await;
    for (code, kind, text) in [
        ("model_busy", Why::Conflict, BUSY),
        ("selection_unavailable", Why::NotFound, NOT_OFFERED),
        ("policy_limit", Why::Invalid, LONG),
        ("history_full", Why::Unavailable, HISTORY_FULL),
        ("history_needs_recovery", Why::Unavailable, HISTORY_OLD),
        ("anything", Why::Unavailable, FAILED),
    ] {
        let said =
            json!({ "status": "error", "code": code, "message": "offer_id of the provider" });
        provides.says("runs_create", vec![said]);
        let why = answer(&state, &context, "begin", question(code))
            .await
            .unwrap_err();
        assert_eq!((why.why, why.said.as_str()), (kind, text), "{code}");
    }
    // A run that ended before it began says the same.
    let busy = json!({ "run_id": RUN, "status": "failed",
        "terminal": { "status": "failed", "error": { "code": "model_busy" } } });
    provides.says("runs_create", vec![ok(busy)]);
    let why = answer(&state, &context, "begin", question("busy"));
    assert_eq!(why.await.unwrap_err(), refused(Why::Conflict, BUSY));
    let mut gone = question("gone");
    gone["model"] = json!("another");
    let why = answer(&state, &context, "begin", gone).await.unwrap_err();
    assert_eq!((why.why, why.said.as_str()), (Why::NotFound, NOT_OFFERED));
    provides.says(
        "offers_list",
        vec![json!({ "status": "error", "code": "provider_error" })],
    );
    let why = answer(&state, &context, "begin", question("away"))
        .await
        .unwrap_err();
    assert_eq!(
        (why.why, why.said.as_str()),
        (Why::Unavailable, MODELS_AWAY)
    );
}

#[tokio::test]
async fn a_strange_call_changes_nothing() {
    let (_dir, state, context, provides) = at_home().await;
    for (operation, params) in [
        ("models", json!({ "x": 1 })),
        ("begin", json!({})),
        (
            "begin",
            json!({ "request": "a b", "model": "qwen-local", "messages": [{ "who": "person", "text": "?" }] }),
        ),
        (
            "begin",
            json!({ "request": "a", "model": "qwen-local", "messages": [] }),
        ),
        (
            "begin",
            json!({ "request": "b", "model": "qwen-local", "messages": [{ "who": "assistant", "text": "?" }] }),
        ),
        (
            "begin",
            json!({ "request": "c", "model": "qwen-local", "prompt": "a fox", "messages": [] }),
        ),
        (
            "begin",
            json!({ "request": "d", "model": "qwen-local", "messages": [{ "who": "root", "text": "?" }] }),
        ),
        ("end", json!({ "run": 5 })),
        ("follow", json!({})),
        ("line", json!({})),
        ("stop-agent", json!({})),
    ] {
        let why = answer(&state, &context, operation, params.clone())
            .await
            .unwrap_err();
        assert_eq!(why.why, Why::Invalid, "{operation} {params}");
    }
    let why = answer(&state, &context, "wipe", json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        (why.why, why.said.as_str()),
        (Why::NotFound, "Home has no such operation")
    );
    assert!(provides.heard("runs_create").is_empty() && provides.heard("runs_cancel").is_empty());
}

/// What this module does of the closed list of the contract.
fn own_operations() -> impl Iterator<Item = &'static str> {
    use elastos_compute::providers::screen::words::{operations, Service};
    let elsewhere = ["ask", "read", "write"];
    let all = operations(Service::Assistant).iter().map(|(name, _)| *name);
    all.filter(move |name| !elsewhere.contains(name))
}

/// Only Home's own launch gives a context. Without a live session there is no
/// answer at all.
#[tokio::test]
async fn a_person_who_signed_out_gets_no_answer() {
    let (dir, state, context, provides) = at_home().await;
    crate::auth::revoke_session_grant(dir.path(), context.session_id(), now_ts()).unwrap();
    for operation in own_operations() {
        let why = answer(&state, &context, operation, json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            (why.why, why.said.as_str()),
            (Why::Denied, NOT_SIGNED_IN),
            "{operation}"
        );
    }
    let look = json!({ "run": RUN, "after": { "after": 0 } });
    assert_eq!(
        more(&state, &context, look).await.unwrap_err().why,
        Why::Denied
    );
    assert!(provides.heard.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_home_without_a_model_has_an_empty_list_and_no_fault() {
    let (_dir, state, context, provides) = at_home().await;
    provides.says("offers_list", vec![ok(json!({ "offers": [] }))]);
    let told = answer(&state, &context, "models", json!({})).await.unwrap();
    assert_eq!(told["models"], json!([]));
    provides.says(
        "offers_list",
        vec![ok(json!({ "offers": [offer("qwen-local", "Qwen")] }))],
    );
    let told = answer(&state, &context, "models", json!({})).await.unwrap();
    let row = &told["models"][0];
    assert_eq!(
        (&row["name"], &row["where"], &row["ready"]),
        (&json!("Qwen"), &json!("this-computer"), &json!(true))
    );
    assert_eq!(row["context"], json!({ "window": 32768, "answer": 8192 }));
    assert!(told.get("looking").is_none());
    // One that has no name yet is not left out in silence.
    let raw = format!("model:{}", "b".repeat(64));
    provides.says(
        "offers_list",
        vec![ok(json!({ "offers": [offer(&raw, "raw")] }))],
    );
    let told = answer(&state, &context, "models", json!({})).await.unwrap();
    assert_eq!(
        (&told["models"], &told["looking"]),
        (&json!([]), &json!(true))
    );
    provides.says(
        "offers_list",
        vec![ok(json!({ "offers": [offer("qwen-local", "Qwen")] }))],
    );
    let kept = answer(&state, &context, "keep", json!({ "model": "qwen-local" })).await;
    assert!(
        kept.is_ok(),
        "Home holds no files of it, so there is nothing to keep"
    );
}

/// Models that a Home was set up with come only from the one who lists them.
#[cfg(unix)]
#[tokio::test]
async fn a_home_that_was_given_models_says_when_nobody_lists_them() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, state, context, provides) = at_home().await;
    let away = |told: Answer| {
        let why = told.unwrap_err();
        assert_eq!(
            (why.why, why.said.as_str()),
            (Why::Unavailable, MODELS_AWAY)
        );
    };
    for nobody in [
        json!({ "status": "error", "code": "provider_error" }),
        crate::api::gateway::gateway_model_remote::offers_list_without_local_provider(),
    ] {
        provides.says("offers_list", vec![nobody]);
        away(answer(&state, &context, "models", json!({})).await);
    }
    // Nothing that runs models was started, and none was set up.
    let bare = GatewayState {
        provider_registry: Some(Arc::new(ProviderRegistry::new())),
        ..state
    };
    let told = answer(&bare, &context, "models", json!({})).await.unwrap();
    assert_eq!(told["models"], json!([]));
    // An outside model is set up, and what asks it did not start.
    let mut folder = dir.path().to_path_buf();
    for name in ["providers", "model-provider"] {
        folder.push(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o700)).unwrap();
    }
    let file = folder.join("config.json");
    let set_up = json!({ "offers": [offer("model:hosted-x", "GPT")] });
    std::fs::write(&file, set_up.to_string()).unwrap();
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
    away(answer(&bare, &context, "models", json!({})).await);
}

#[test]
fn assistant_gets_the_plan_outcome_and_file_only_when_finished() {
    let mut agent = json!({"agent_id":"a", "active":true,
        "plan":{"open":true, "text":"Writing", "writing":"unfinished"}});
    let row = shown_agent(&agent).unwrap();
    assert!(row.get("outcome").is_none() && row.get("writing").is_none());
    agent["plan"] = json!({"open":false, "text":"Its plan ended."});
    let row = shown_agent(&agent).unwrap();
    assert_eq!(row["outcome"], "Its plan ended.");
    assert!(row.get("file").is_none());
    agent["plan"] = json!({"open":false, "text":"Its plan is done.", "file":"draft.md"});
    let row = shown_agent(&agent).unwrap();
    assert_eq!(row["outcome"], "Its plan is done.");
    assert_eq!(row["file"], "draft.md");
    assert_eq!(row["state"], "idle");
}

#[test]
fn stopping_an_idle_agent_reports_stopped_and_keeps_other_conflicts_distinct() {
    let conflict = |code: &str| Reply {
        status: StatusCode::CONFLICT,
        body: json!({ "code": code }),
    };
    for code in ["agent_no_session", "agent_already_stopped"] {
        let answer = conflict(code).stop_answer().unwrap();
        assert_eq!(answer["state"], "stopped");
        assert!(answer.get("unknown").is_none());
    }
    assert_eq!(
        conflict("agent_not_found").stop_answer().unwrap_err(),
        refused(Why::NotFound, AGENT_GONE)
    );
}

#[test]
fn assistant_shows_a_live_agent_even_while_it_is_turned_off() {
    let mut agent = json!({ "agent_id": "a", "display_name": "Gardener", "active": false });
    assert_eq!(shown_agent(&agent).unwrap()["state"], "disabled");
    agent["running"] = json!(true);
    assert_eq!(shown_agent(&agent).unwrap()["state"], "running");
    agent["active"] = json!(true);
    assert_eq!(shown_agent(&agent).unwrap()["state"], "running");
    agent["running"] = json!(false);
    assert_eq!(shown_agent(&agent).unwrap()["state"], "idle");
    agent["stopping"] = json!(true);
    for active in [true, false] {
        agent["active"] = json!(active);
        assert_eq!(shown_agent(&agent).unwrap()["state"], "stopping");
    }
}

/// Agents are off, or Home cannot read which there are: the owner hears which
/// of the two it is.
#[cfg(unix)]
#[tokio::test]
async fn agents_are_called_off_only_when_they_are() {
    let (dir, state, context, _) = at_home().await;
    let told = answer(&state, &context, "agents", json!({})).await.unwrap();
    assert_eq!((&told["on"], &told["agents"]), (&json!(false), &json!([])));
    if !crate::agents::build_allows() {
        // A Home without agents in its program has none to turn on.
        return;
    }
    let owner = crate::agents::Caller {
        principal_id: context.principal_id(),
        proof_binding_id: context.proof_binding_id().unwrap(),
        session_id: context.session_id(),
    };
    crate::agents::set_enabled(dir.path(), &owner, true, now_ts()).unwrap();
    let told = answer(&state, &context, "agents", json!({})).await.unwrap();
    assert_eq!(told["on"], true);
    let file = crate::auth::auth_state_path(dir.path()).unwrap();
    let file = file.with_file_name("agent-records.json");
    let kept = std::fs::read(&file).unwrap();
    let mut other: Value = serde_json::from_slice(&kept).unwrap();
    other["a field that Home does not know"] = json!(null);
    std::fs::write(&file, other.to_string()).unwrap();
    let why = answer(&state, &context, "agents", json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        (why.why, why.said.as_str()),
        (Why::Unavailable, AGENTS_AWAY)
    );
    std::fs::write(&file, kept).unwrap();
    let told = answer(&state, &context, "agents", json!({})).await.unwrap();
    assert_eq!(told["on"], true);
}

/// A wallet proves who somebody is, and no passkey. Their agents are not off.
#[cfg(unix)]
#[tokio::test]
async fn an_owner_with_a_wallet_does_not_hear_that_agents_are_off() {
    use crate::auth::wallet_signin::tests as wallet;
    let home = wallet::fixture();
    wallet::enabled(&home);
    let session = wallet::signin(&home);
    let context = HomeLaunchTokenContext::for_test(
        session.principal_id,
        session.session_id,
        Some(session.proof_binding_id),
        session.grant_id,
        crate::auth::PrincipalKind::Human,
    );
    let state = super::super::gateway_tests::test_state(home.data.path());
    let told = answer(&state, &context, "agents", json!({})).await;
    if !crate::agents::build_allows() {
        // A Home without agents in its program says so to everybody.
        let told = told.unwrap();
        assert_eq!((&told["on"], &told["agents"]), (&json!(false), &json!([])));
        return;
    }
    assert_eq!(
        told.unwrap_err(),
        refused(Why::Denied, AGENTS_NEED_A_PASSKEY)
    );
    // Once they are a guest they have none, and no passkey of theirs shows any.
    signed_in_owner(home.data.path());
    let passkey = &home.actor.proof_binding_id;
    crate::agents::demote_passkey_and_stop_owner(home.data.path(), passkey, now_ts()).unwrap();
    let told = answer(&state, &context, "agents", json!({})).await.unwrap();
    assert_eq!((&told["on"], &told["agents"]), (&json!(false), &json!([])));
}

/// The app calls these functions past the routes of the page, so the rules of
/// the routes hold here as well.
#[cfg(unix)]
#[tokio::test]
async fn a_visitor_begins_nothing_and_may_end_everything() {
    let (dir, state, context, provides) = at_home_of(signed_in_guest).await;
    let begins = || answer(&state, &context, "begin", question("a"));
    let keeps = || answer(&state, &context, "keep", json!({ "model": "qwen-local" }));
    let running = ok(json!({ "run_id": RUN, "status": "running", "sequence_cursor": 0 }));
    provides.says("runs_create", vec![running]);
    provides.says(
        "runs_cancel",
        vec![ok(json!({ "run_id": RUN, "status": "cancelled" }))],
    );
    begins().await.unwrap();
    crate::host_trust::seed_for_test(dir.path(), true);
    let no = refused(Why::Denied, super::super::gateway_guest_saves::REFUSED);
    assert_eq!(begins().await.unwrap_err(), no);
    assert_eq!(keeps().await.unwrap_err(), no);
    let end = answer(&state, &context, "end", json!({ "run": RUN }));
    end.await.unwrap();
}

#[tokio::test]
async fn somebody_who_is_not_the_owner_has_no_agents_and_stops_none() {
    let (_dir, state, context, _) = at_home_of(signed_in_guest).await;
    let told = answer(&state, &context, "agents", json!({})).await.unwrap();
    assert_eq!((&told["on"], &told["agents"]), (&json!(false), &json!([])));
    let why = answer(&state, &context, "stop-agent", json!({ "id": "agent:1" }))
        .await
        .unwrap_err();
    assert!(matches!(why.why, Why::Denied | Why::NotFound), "{why:?}");
}

#[test]
fn a_model_says_who_reads_the_messages_and_who_pays() {
    let raw = format!("model:{}", "a".repeat(64));
    let mut hosted = offer("model:hosted-x", "GPT");
    hosted["hosted"] = json!({ "backend_provider_label": "OpenAI", "privacy_policy_ref": "https://openai.com/policies" });
    let mut shared = offer("remote:g:qwen", "Mia's Qwen");
    shared["remote_service"] =
        json!({ "display_name": "Mia", "peer_did": "did:key:z6Mk", "grant_id": "g" });
    let mut both = shared.clone();
    both["hosted"] = hosted["hosted"].clone();
    let painter = json!({ "id": "p", "title": "Painter", "operation": "image.generate",
        "input_modalities": ["application/json"], "output_modalities": ["application/json"] });
    let catalog = json!({ "model_catalog_state": "verified", "capsules": [
        { "source": "signed-model-catalog", "cid": CID, "title": "Qwen 3", "model_runtime": { "admitted": true, "dispatch_ready": true, "offer_id": raw } },
        { "source": "signed-model-catalog", "cid": "coming", "title": "Gemma", "model_runtime": { "admitted": false, "dispatch_ready": false, "offer_id": null,
            "preparation": { "state": "preparing", "completed_bytes": 5, "total_bytes": 10 } } },
        { "source": "signed-model-catalog", "cid": "not-fetched", "title": "Llama", "model_runtime": { "admitted": false, "dispatch_ready": false } },
        { "source": "installed", "cid": "app", "title": "An app" },
    ] });
    let decision = |status| Decision {
        entry: "external-http-request:1".into(),
        offer: "model:hosted-x".into(),
        status,
    };
    let offers = [
        offer(&raw, "raw"),
        hosted,
        shared,
        both,
        painter,
        offer(&format!("model:{}", "b".repeat(64)), "no row yet"),
        json!({}),
    ];
    let told = rows(&offers, &local_models(&catalog), &[decision("pending")]);
    let names: Vec<&str> = told
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "Qwen 3",
            "GPT",
            "Mia's Qwen",
            "Mia's Qwen",
            "Painter",
            "Gemma"
        ]
    );
    let places: Vec<&str> = told
        .iter()
        .map(|row| row["where"].as_str().unwrap())
        .collect();
    assert_eq!(
        places,
        [
            "this-computer",
            "outside",
            "someone",
            "someone",
            "this-computer",
            "this-computer"
        ]
    );
    let goes: Vec<&str> = told
        .iter()
        .map(|row| row["goes_to"].as_str().unwrap())
        .collect();
    assert_eq!(
        goes,
        [
            "This Home",
            "OpenAI",
            "Mia",
            "Mia, then OpenAI",
            "This Home",
            "This Home"
        ]
    );
    assert_eq!(
        (&told[0]["cid"], &told[4]["makes"]),
        (&json!(CID), &json!("image"))
    );
    assert_eq!(
        (&told[1]["ready"], &told[1]["waits_for"]),
        (&json!(false), &json!("external-http-request:1"))
    );
    assert_eq!(
        (&told[5]["ready"], &told[5]["getting"]),
        (&json!(false), &json!({ "done": 5, "of": 10 }))
    );
    assert_eq!(told[0]["most_bytes"], 65536);
    assert!(told[4].get("most_bytes").is_none());
    // Two of the three pieces of a model of this Home are here.
    assert!(a_name_is_missing(&offers, &local_models(&catalog)));
    let own = &offers[..1];
    assert!(!a_name_is_missing(own, &local_models(&catalog)));
    assert!(a_name_is_missing(&offers[1..2], &local_models(&catalog)));
    let said = json!(told).to_string();
    for hidden in ["did:key", "grant", "remote_service"] {
        assert!(!said.contains(hidden), "{hidden}: {said}");
    }
    let yes = rows(
        &offers[1..2],
        &[],
        &[decision("pending"), decision("approved")],
    );
    assert_eq!(yes[0]["ready"], true);
    let no = rows(&offers[1..2], &[], &[decision("denied")]);
    assert_eq!(no[0]["ready"], true, "asking again puts the question anew");
}

#[test]
fn pages_of_events_that_do_not_count_up_are_none() {
    let page = |cursor: u64, events: Vec<Value>| json!({ "next_cursor": cursor, "events": events });
    assert_eq!(
        look(&page(2, vec![delta(1, "a"), delta(2, "b")]), 0)
            .unwrap()
            .text,
        "ab"
    );
    assert_eq!(
        look(&page(2, vec![delta(1, "a"), delta(2, "b")]), 1)
            .unwrap()
            .text,
        "b"
    );
    for strange in [
        page(1, vec![delta(2, "b")]),
        page(3, vec![delta(3, "b"), delta(2, "a")]),
        json!({ "next_cursor": 1 }),
        json!({ "events": [] }),
        page(5, vec![json!({ "kind": "text_delta" })]),
    ] {
        assert_eq!(look(&strange, 0), None, "{strange}");
    }
    assert_eq!(look(&page(3, vec![]), 4), None);
}

#[tokio::test]
async fn a_local_picture_keeps_its_type_and_full_name_through_follow() {
    let (_dir, state, context, provides) = at_home().await;
    let schema = "elastos.model.output.object/v1";
    for uri in ["elastos://object/Users/x", "localhost://object/Users/x"] {
        let output = json!({ "schema": schema, "uri": uri });
        provides.says(
            "runs_events",
            vec![page(1, false, vec![end_of(1, "output", output)])],
        );
        let (text, end) = follow(&state, &context).await;
        end.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({ "schema": schema, "resource": "localhost://object/Users/x" })
        );
    }
}

#[test]
fn a_picture_has_a_name_that_home_can_show() {
    let content = json!({ "schema": "elastos.model.output.content/v1", "resource_id": CID });
    assert_eq!(
        picture_of(&content),
        Some(json!({
            "schema": content["schema"], "resource": CID, "picture": format!("assistant/{CID}")
        }))
    );
    let object = json!({ "schema": "elastos.model.output.object/v1", "resource_id": "Users/x" });
    assert_eq!(
        picture_of(&object),
        Some(json!({ "schema": object["schema"], "resource": "localhost://object/Users/x" }))
    );
    assert_eq!(picture_of(&json!({ "text": "a" })), None);
    let painter = json!({ "operation": "image.generate", "input_modalities": ["application/json"], "output_modalities": ["application/json"] });
    let begin: Begin =
        serde_json::from_value(json!({ "request": "r", "model": "p", "prompt": " a fox " }))
            .unwrap();
    assert_eq!(
        input(&painter, &begin).unwrap(),
        json!({ "schema": "elastos.model.input.image/v1", "prompt": "a fox" })
    );
}

#[test]
fn an_older_offer_gets_one_text() {
    let mut old = offer("a", "A");
    old["input_schemas"] = json!([]);
    old["context"] = Value::Null;
    let begin: Begin = serde_json::from_value(question("r")).unwrap();
    assert_eq!(
        input(&old, &begin).unwrap(),
        json!({ "schema": TEXT_V1, "prompt": "Be short.\n\nUser: Hello?\n\nAssistant:" })
    );
}

#[test]
fn assistant_leaves_removed_agents_out_of_the_list() {
    let mut agent = json!({"agent_id":"a","display_name":"Mia","active":false,"retired_at":null});
    assert!(shown_agent(&agent).is_some());
    agent["retired_at"] = json!(123);
    assert!(shown_agent(&agent).is_none());
}

#[test]
fn a_model_waiting_for_space_is_not_downloading_yet() {
    let catalog = json!({"model_catalog_state": "verified", "capsules": [{
        "source": "signed-model-catalog", "cid": CID, "title": "Qwen",
        "model_runtime": {"preparation": {"state": "capacity_pending", "total_bytes": 100}}
    }]});
    let told = rows(&[], &local_models(&catalog), &[]);
    assert_eq!(told[0]["why"], "It is waiting for room on this Home");
    assert_eq!(told[0]["getting"], json!({"done":0, "of":0}));
    assert_eq!(told[0]["ready"], false);
}

#[tokio::test]
async fn an_unreachable_home_leaves_a_gap_in_the_list() {
    let (_dir, state, context, provides) = at_home().await;
    let status = |status: &str| {
        ok(json!({"offers": [], "remote_services": [
            {"status":status,"grant_id":"g"}
        ]}))
    };
    provides.says(
        "offers_list",
        vec![
            status(crate::carrier::SERVICE_PROVIDER_UNREACHABLE),
            status(super::super::gateway_model_remote::TRANSPORT_INTERRUPTED),
            status("reachable"),
        ],
    );
    let told = answer(&state, &context, "models", json!({})).await.unwrap();
    assert_eq!(told["other_away"], true);
    assert!(told.get("remote_services").is_none());
    let mut ask = question("another-home");
    ask["model"] = json!("remote:g:q");
    let why = answer(&state, &context, "begin", ask).await.unwrap_err();
    assert_eq!(why.said, "Another Home did not answer. Look again.");
    let told = answer(&state, &context, "models", json!({})).await.unwrap();
    assert!(told.get("other_away").is_none());
}
