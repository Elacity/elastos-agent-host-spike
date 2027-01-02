//! Helper: an agent that does one written task with the model its owner chose.
//!
//! It hands in a plan and waits. Home shows the plan to the owner, does the
//! steps that the owner approves, and passes what one step finds to the next.
//! So this program reads no file, asks no model and writes nothing itself.
wit_bindgen::generate!({
    path: ["../../elastos/wit/packages/core-0.1"],
    inline: "package elastos:helper-app; world app { include elastos:core/core@0.1.0; }",
    world: "elastos:helper-app/app",
    generate_all,
});

use elastos::core::handles::{self, Grant};
use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::core::{providers, random};
use exports::elastos::core::lifecycle::Event;
use serde_json::{json, Value};

const PLANS: &str = "localhost://inspect/submit_agent_plan";
const FOLDER: &str = "localhost://UsersAI/self/Documents";
const QUESTION: &str = "Text 1 is a task from the person you work for. Do it. Answer with the \
    finished text only, in the language of the task, in at most 300 words.";
const PIECE: usize = 16 * 1024;
const MOST_BYTES: usize = 256 * 1024;

struct Program;

/// Read the task, ask the owner's model, write what it answers.
fn plan(draft: &str) -> Value {
    json!({ "steps": [
        {"scheme": "localhost", "operation": "read",
            "request": {"path": format!("{FOLDER}/task.txt")}},
        {"scheme": "model", "operation": "ask",
            "request": {"question": QUESTION, "from_steps": [1]}},
        {"scheme": "localhost", "operation": "write",
            "request": {"path": format!("{FOLDER}/{draft}"), "content": {"from_step": 2}}},
    ]})
}

/// A new name each time, so that no earlier draft is replaced. An app's clock
/// does not know the date, so the name does not say one.
fn draft_name(chance: &[u8]) -> String {
    let letters = chance.iter().map(|byte| char::from(b'a' + byte % 26));
    format!("draft-{}.md", letters.collect::<String>())
}

/// The ids of the plan's steps, in order.
fn step_ids(answer: &Value) -> Vec<String> {
    let ids = answer["data"]["request_ids"].as_array();
    let ids = ids.into_iter().flatten().filter_map(Value::as_str);
    ids.map(str::to_string).collect()
}

/// `None` while the step has not ended, then whether it worked.
fn step_worked(answer: &Value) -> Option<bool> {
    (answer["status"] != "pending").then(|| answer["data"]["status"] == "completed")
}

async fn call(grant: &Grant, params: &Value) -> Result<Value, BusError> {
    let request = InvokeRequest {
        resource: PLANS.into(),
        operation: "submit_agent_plan".into(),
        on: grant,
        params: params.to_string().into_bytes(),
    };
    let (_, mut stream, ending) = providers::invoke(request, None).await?;
    let mut bytes = Vec::new();
    loop {
        let (result, piece) = stream.read(Vec::with_capacity(PIECE)).await;
        bytes.extend_from_slice(&piece);
        if bytes.len() > MOST_BYTES {
            return Err(BusError::Invalid("the answer is too long".into()));
        }
        match result {
            wit_bindgen::StreamResult::Complete(_) => {}
            wit_bindgen::StreamResult::Dropped => break,
            wit_bindgen::StreamResult::Cancelled => {
                return Err(BusError::Unavailable("the answer was cut short".into()));
            }
        }
    }
    ending.await?;
    serde_json::from_slice(&bytes).map_err(|_| BusError::Invalid("the answer is not JSON".into()))
}

impl exports::elastos::core::lifecycle::Guest for Program {
    async fn run(_events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let why = "show you a plan before it does anything".to_string();
        let grant = handles::request(PLANS.into(), vec!["write".into()], why).await?;
        let draft = draft_name(&random::fill(8));
        let answer = call(&grant, &plan(&draft)).await?;
        // Home holds each question until the step has ended or half a minute
        // is over. Home also ends a step that nobody answers.
        for id in step_ids(&answer) {
            loop {
                let step = call(&grant, &json!({ "request_id": id })).await?;
                match step_worked(&step) {
                    None => {}
                    Some(true) => break,
                    Some(false) => return Ok(()),
                }
            }
        }
        Ok(())
    }
}
export!(Program);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_reads_the_task_asks_the_model_and_writes_one_new_draft() {
        let plan = plan("draft-abcdefgh.md");
        let steps = plan["steps"].as_array().unwrap();
        let does: Vec<_> = steps
            .iter()
            .map(|step| step["operation"].as_str().unwrap())
            .collect();
        assert_eq!(does, ["read", "ask", "write"]);
        assert_eq!(steps[1]["request"]["from_steps"], json!([1]));
        assert_eq!(steps[2]["request"]["content"], json!({"from_step": 2}));
        for at in [0, 2] {
            let path = steps[at]["request"]["path"].as_str().unwrap();
            assert!(
                path.starts_with("localhost://UsersAI/self/Documents/"),
                "{path}"
            );
        }
        // Home shows a step whole or refuses it, so each has to stay short.
        for step in steps {
            assert!(step.to_string().len() < 400, "{step}");
        }
    }

    #[test]
    fn a_draft_has_a_name_of_its_own() {
        assert_eq!(draft_name(&[0, 1, 25, 26, 255, 77]), "draft-abzavz.md");
    }

    #[test]
    fn it_waits_for_a_step_and_stops_after_one_that_did_not_work() {
        let answer = json!({"status": "ok", "data": {"request_ids": ["a", "b"]}});
        assert_eq!(step_ids(&answer), ["a", "b"]);
        assert_eq!(
            step_worked(&json!({"status": "pending", "message": "x"})),
            None
        );
        let ended = |how: &str| json!({"status": "ok", "data": {"status": how}});
        assert_eq!(step_worked(&ended("completed")), Some(true));
        for how in ["denied", "failed", "not_sent", "instance ended", "expired"] {
            assert_eq!(step_worked(&ended(how)), Some(false), "{how}");
        }
    }
}
