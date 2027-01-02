//! What the model has written by now for a question of an agent's plan.
//!
//! The owner of the agent reads it while the answer comes. It is in the memory of
//! this process only, and gone when the wait for the answer ends. The plan
//! itself uses the finished answer.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use elastos_runtime::capability::CapabilityToken;
use elastos_runtime::provider::ProviderRegistry;
use serde_json::Value;

use crate::model_runs::ModelRuns;
use crate::resource_bridge::{answer_plan_question, model_runs_of, BridgeContext};

/// How far an answer is, as the last look found it.
#[derive(Clone, Default)]
pub(crate) struct SoFar {
    /// How many other questions the model answers first. `None`: no look has
    /// found the question at the model yet.
    ahead: Option<u64>,
    /// The words of the model, for the owner.
    pub(crate) words: String,
    /// The newest look failed. The rest is what was known before.
    unseen: bool,
}

impl SoFar {
    /// What the owner reads about it.
    pub(crate) fn says(&self) -> &'static str {
        match (self.unseen, self.ahead, self.words.is_empty()) {
            (true, ..) => say!("server.home_cannot_see_at_the_moment_how_far_the"),
            (_, None, _) => say!("server.home_sends_the_question_to_the_model"),
            (_, Some(0), true) => say!("server.the_model_reads_the_question"),
            (_, Some(0), false) => say!("server.the_model_is_writing_its_answer"),
            _ => say!("server.the_model_answers_other_questions_first"),
        }
    }
}

/// By the step that asks.
fn all() -> MutexGuard<'static, BTreeMap<String, SoFar>> {
    static ANSWERS: Mutex<BTreeMap<String, SoFar>> = Mutex::new(BTreeMap::new());
    ANSWERS.lock().unwrap_or_else(|error| error.into_inner())
}

/// How far the answer to this step's question is. `None`: Home waits for none.
pub(crate) fn so_far(step: &str) -> Option<SoFar> {
    all().get(step).cloned()
}

/// Ends with the wait for the answer, however that ends.
struct Kept(String);

impl Drop for Kept {
    fn drop(&mut self) {
        all().remove(&self.0);
    }
}

/// Asks the question of this step and waits for the answer. Meanwhile its owner
/// can read how far it is.
pub(crate) async fn ask(
    ctx: &BridgeContext,
    step: &str,
    request: &Value,
    token: &CapabilityToken,
) -> Value {
    let answer = answer_plan_question(ctx, request, token);
    let Some(runs) = model_runs_of(ctx) else {
        return answer.await;
    };
    all().insert(step.to_string(), Default::default());
    let _kept = Kept(step.to_string());
    let others = runs
        .open()
        .iter()
        .map(|run| run["run_id"].clone())
        .collect();
    tokio::select! {
        answer = answer => answer,
        never = read_along(step, &runs, others, &ctx.provider_registry) => match never {},
    }
}

/// Looks once a second. The question is the one run that the agent did not have
/// before it.
async fn read_along(
    step: &str,
    runs: &ModelRuns,
    others: Vec<Value>,
    registry: &ProviderRegistry,
) -> std::convert::Infallible {
    let (mut run, mut after, mut recorded) = (Value::Null, 0, String::new());
    loop {
        let mut open = runs.open();
        open.retain(|run| !others.contains(&run["run_id"]));
        if let [open] = open.as_slice() {
            if open["run_id"] != run {
                (run, after, recorded) = (open["run_id"].clone(), 0, String::new());
            }
            let mut look = open.clone();
            look["op"] = "runs_events".into();
            look["after_sequence"] = after.into();
            let page = registry.send_raw("model", &look).await.unwrap_or_default();
            let page = &page["data"];
            if let Some(events) = page["events"].as_array() {
                for event in events {
                    if event["kind"] == "text_delta" {
                        recorded += event["data"]["text"].as_str().unwrap_or_default();
                    }
                }
                after = page["next_cursor"].as_u64().unwrap_or(after);
                let found = SoFar {
                    ahead: Some(page["ahead"].as_u64().unwrap_or_default()),
                    words: recorded.clone() + page["live_text"].as_str().unwrap_or_default(),
                    unseen: false,
                };
                all().insert(step.to_string(), found);
            } else {
                // A look that failed takes nothing away, and it says so.
                all().entry(step.to_string()).or_default().unseen = true;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
