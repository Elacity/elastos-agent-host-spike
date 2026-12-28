//! An agent's plan of several steps, from the agent's call over the owner's card
//! to the file: Home reads the task, asks the model that the owner chose, and
//! writes the answer. Every approval drives the real Inbox route.

use super::*;
use crate::resource_bridge::{submit_agent_plan_for_test, BridgeContext};

const TASK: &str = "Write to the landlord: the heating is \"off\".";
const ANSWER: &str = "Dear landlord,\nour heating is off.\n";
const RUN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const ONLINE: &str = "model:openrouter";

/// A model provider with one model on the device and one at an outside service.
struct Model {
    requests: std::sync::Mutex<Vec<serde_json::Value>>,
    /// How a run ends. `None`: it goes on until somebody ends it.
    ends: std::sync::Mutex<Option<&'static str>>,
    /// The code with which the next runs are refused, one each.
    refusals: std::sync::Mutex<Vec<&'static str>>,
    refused: std::sync::Mutex<Option<serde_json::Value>>,
    /// How long it thinks before it says whether a run begins.
    thinks: std::sync::Mutex<std::time::Duration>,
    asked: tokio::sync::Notify,
    /// What stands behind the offer "chosen".
    behind: std::sync::Mutex<&'static str>,
}

impl Model {
    fn sent(&self, op: &str) -> Vec<serde_json::Value> {
        let requests = self.requests.lock().unwrap();
        let of_op = requests.iter().filter(|request| request["op"] == op);
        of_op.cloned().collect()
    }
}

#[async_trait::async_trait]
impl Provider for Model {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw request required".to_string()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["model"]
    }

    fn name(&self) -> &'static str {
        "plan-model"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.requests.lock().unwrap().push(request.clone());
        let offer = |id: &str| {
            json!({"id": id, "title": format!("Model {id}"), "operation": "text.generate",
                "input_schemas": [elastos_model_contract::TEXT_INPUT_V2_SCHEMA],
                "input_modalities": ["text/plain"], "output_modalities": ["text/plain"],
                "policy": {"input_bytes_limit": 65_536, "inline_output_bytes_limit": 65_536}})
        };
        let run = |status: &str| json!({"run_id": format!("run:sha256:{RUN}"), "status": status});
        let ends = *self.ends.lock().unwrap();
        // A refused run stays refused. The next one is another run.
        let refused = self.refused.lock().unwrap().take();
        let data = match request["op"].as_str().unwrap() {
            "offers_list" => json!({"offers": [offer("near"), offer("chosen"), offer(ONLINE)],
                "offer_revisions": {"near": "sha256:1", "chosen": *self.behind.lock().unwrap(),
                    ONLINE: "sha256:3"}}),
            "runs_create" => {
                let thinks = *self.thinks.lock().unwrap();
                self.asked.notify_one();
                tokio::time::sleep(thinks).await;
                let mut view = run("running");
                if let Some(code) = self.refusals.lock().unwrap().pop() {
                    view = run("failed");
                    view["terminal"] = json!({"status": "failed", "output": null,
                        "error": {"class": "rate_limited", "code": code, "message": "No."}});
                    *self.refused.lock().unwrap() = Some(view.clone());
                }
                view
            }
            "runs_get" if refused.is_some() => refused.unwrap(),
            "runs_cancel" => run("cancelled"),
            _ => {
                let mut view = run(ends.unwrap_or("running"));
                if ends == Some("completed") {
                    view["terminal"] = json!({"status": "completed", "output": {
                        "schema": "elastos.model.output.text/v1", "text": ANSWER}});
                }
                view
            }
        };
        Ok(json!({"status": "ok", "data": data}))
    }
}

struct Home {
    dir: tempfile::TempDir,
    app: Router,
    token: String,
    owner: String,
    proof: String,
    agent: String,
    model: Arc<Model>,
    ctx: BridgeContext,
}

fn step(scheme: &str, operation: &str, request: serde_json::Value) -> serde_json::Value {
    json!({"scheme": scheme, "operation": operation, "request": request})
}

/// Read the task, ask the model, write the draft.
fn task_plan() -> serde_json::Value {
    let mine = |name: &str| format!("localhost://UsersAI/self/Documents/{name}");
    json!({"steps": [
        step("localhost", "read", json!({"path": mine("task.txt")})),
        step("model", "ask", json!({"question": "Do what text 1 says.", "from_steps": [1]})),
        step("localhost", "write", json!({"path": mine("draft.md"), "content": {"from_step": 2}})),
    ]})
}

impl Home {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = agent_plan_dispatch_state(dir.path()).await;
        let registry = state.provider_registry.clone().unwrap();
        let model = Arc::new(Model {
            requests: Default::default(),
            ends: std::sync::Mutex::new(Some("completed")),
            refusals: Default::default(),
            refused: Default::default(),
            thinks: Default::default(),
            asked: Default::default(),
            behind: std::sync::Mutex::new("sha256:2"),
        });
        let provider = registry.register_sub_provider("model", model.clone());
        provider.await.unwrap();
        let owner = passkey_authority(dir.path());
        let agent = crate::agents::tests::plant_for_dispatch(
            dir.path(),
            &owner.principal_id,
            &owner.principal_id,
        );
        let token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
        let account = Arc::new(crate::model_budget::ModelBudget::new());
        account.bind_home(dir.path().to_path_buf());
        let key = crate::model_budget::AgentKey::for_test(&agent);
        account.open(&key, 1_000_000).unwrap();
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let manager = Arc::new(elastos_runtime::capability::CapabilityManager::new(
            Arc::new(elastos_runtime::capability::CapabilityStore::new()),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let pending = elastos_runtime::capability::pending::PendingRequestStore::new(audit);
        let bounds = [
            "localhost://UsersAI/self/Documents/*",
            "localhost://model/offers/sha256/*",
        ];
        let mut ctx = BridgeContext {
            provider_registry: registry,
            capability_manager: manager,
            pending_store: Arc::new(pending),
            capsule_id: "capsule:helper".to_string(),
            session_id: "session:helper".to_string(),
            principal_did: crate::agents::live_agent_did(dir.path(), &owner.principal_id, &agent)
                .unwrap(),
            principal_id: Some(agent.clone()),
            manifest_capabilities: bounds.map(Into::into).to_vec(),
            data_dir: Some(dir.path().to_path_buf()),
            launch: None,
            model_token_ceiling: Some(1_000_000),
            model_budget: Some(crate::resource_bridge::ModelDispatchBudget {
                agent: key,
                account,
                offers: Default::default(),
            }),
            stop: Some(Default::default()),
            host_state: None,
            plan_book: None,
        };
        crate::runtime::Runtime::bind_detached_plan_for_test(&mut ctx, "capsule:helper", &agent);
        let home = Self {
            app: gateway_router(state),
            token,
            owner: owner.principal_id,
            proof: owner.proof_binding_id,
            agent,
            model,
            ctx,
            dir,
        };
        home.write("task.txt", TASK);
        home.choose("chosen");
        home
    }

    fn object(&self, name: &str) -> (String, String, std::path::PathBuf) {
        let root = crate::auth::principal_stored_localhost_root(Some(self.dir.path()), &self.agent)
            .unwrap();
        let uri = format!("{root}/Documents/{name}");
        let path = elastos_common::localhost::rooted_localhost_fs_path(self.dir.path(), &uri);
        (root, uri, path.unwrap())
    }

    fn write(&self, name: &str, text: &str) {
        let (root, uri, path) = self.object(name);
        let (home, bytes) = (self.dir.path(), text.as_bytes());
        crate::auth::write_principal_root_object(home, &self.agent, &root, &uri, &path, bytes)
            .unwrap();
    }

    /// The text of a file of the agent, or none when there is no such file.
    fn read(&self, name: &str) -> Option<String> {
        let (root, uri, path) = self.object(name);
        path.exists().then(|| {
            let home = self.dir.path();
            let bytes =
                crate::auth::read_principal_root_object(home, &self.agent, &root, &uri, &path);
            String::from_utf8(bytes.unwrap()).unwrap()
        })
    }

    /// The owner chooses a model in Assistant, which saves its workspace.
    fn choose(&self, offer: &str) {
        let saved = |put| {
            GatewayState::bus_assistant_workspace(Some(self.dir.path()), Some(&self.owner), put)
                .unwrap()
        };
        let now = saved(None);
        saved(Some(json!({
            "schema": now["schema"], "if_revision": now["revision"],
            "migration_revision": now["migration_revision"],
            "document": {"v": 1, "liveOfferId": offer},
        })));
    }

    async fn submit(&self, plan: serde_json::Value) -> Vec<String> {
        let answer = submit_agent_plan_for_test(&self.ctx, &plan).await;
        let ids = answer["result"]["data"]["request_ids"].as_array();
        let ids = ids.unwrap_or_else(|| panic!("{answer}"));
        assert_eq!(answer["result"]["data"]["plan_id"], ids[0]);
        ids.iter().map(|id| id.as_str().unwrap().into()).collect()
    }

    /// Waits in Home, as the agent does, until this step has ended.
    async fn ended(&self, id: &str) -> serde_json::Value {
        loop {
            let ask = json!({ "request_id": id });
            let ask = submit_agent_plan_for_test(&self.ctx, &ask);
            let step = tokio::time::timeout(std::time::Duration::from_secs(60), ask)
                .await
                .expect("the step did not end");
            assert_eq!(step["type"], "resource_result", "{step}");
            if step["result"]["status"] != "pending" {
                return step["result"]["data"].clone();
            }
        }
    }

    /// The one card, once Home shows it. A step that was approved ends first.
    async fn card(&self) -> serde_json::Value {
        let shown = async {
            loop {
                let cards = agent_plan_cards(&self.app, &self.token).await;
                if let [card] = cards.as_slice() {
                    return card.clone();
                }
                assert!(cards.is_empty(), "{cards:?}");
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), shown)
            .await
            .expect("no card came")
    }

    fn passkey(&self, request: serde_json::Value) -> String {
        step_up_token_for_app_context(
            self.dir.path(),
            INBOX_CAPSULE_ID,
            &self.token,
            "agent_plan.approve",
            &request,
        )
    }

    async fn approve_all(&self, card: &serde_json::Value) -> (StatusCode, String) {
        let steps: Vec<_> = card["step_bindings"].as_array().unwrap().iter().collect();
        let ids: Vec<_> = steps.iter().map(|step| &step["request_id"]).collect();
        let passkey = self.passkey(json!({"request_id": ids[0], "steps": ids}));
        self.press_all(card, &passkey).await
    }

    async fn press_all(&self, card: &serde_json::Value, passkey: &str) -> (StatusCode, String) {
        let first = card["step_bindings"][0]["request_id"].as_str().unwrap();
        let body = json!({"action_id": format!("agent-plan-approve-all:{first}"),
            "request_binding": card["step_bindings"], "step_up_token": passkey});
        post_action(&self.app, &self.token, body).await
    }

    async fn approve_next(&self, card: &serde_json::Value) -> (StatusCode, String) {
        let binding = &card["request_binding"];
        let id = binding["request_id"].as_str().unwrap();
        let passkey = self.passkey(json!({ "request_id": id }));
        let body = approve_body(id, binding, Some(&passkey));
        post_action(&self.app, &self.token, body).await
    }

    /// Waits for this step's record. The program of a stopped agent hears no
    /// more of its steps, and its owner still does.
    async fn reaches(&self, id: &str, status: &str) {
        let reached = async {
            while self.status(id) != status {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), reached)
            .await
            .unwrap_or_else(|_| panic!("the step is {} and not {status}", self.status(id)));
    }

    fn status(&self, id: &str) -> String {
        let record = read_record(self.dir.path(), id);
        record["status"].as_str().unwrap().to_string()
    }

    fn note(&self) -> String {
        let notes = super::gateway_inspect_actions::agent_plan_notes(self.dir.path(), &self.owner);
        notes.get(&self.agent).unwrap().text.clone()
    }
}

#[tokio::test]
async fn one_yes_to_a_plan_reads_the_task_asks_the_chosen_model_and_writes_the_draft() {
    let home = Home::new().await;
    let ids = home.submit(task_plan()).await;
    assert_eq!(ids.len(), 3);
    assert_eq!(home.note(), "Step 1 of 3 waits for your answer in Inbox.");
    // One card for all three. Nothing was read, asked or written for it.
    let card = home.card().await;
    assert_eq!(card["step_bindings"].as_array().unwrap().len(), 3);
    assert_eq!(card["request_binding"], card["step_bindings"][0]);
    let body = card["body"].as_str().unwrap();
    let words = [
        "Step 1 of 3\nReads: \"Documents/task.txt\" in the agent's own folder\n",
        "Step 2 of 3\nAsks: the model \"Model chosen\" on your device\n",
        "Question: \"Do what text 1 says.\"\nSends the model: what step 1 finds\n",
        "Step 3 of 3\nWrites: \"Documents/draft.md\" in the agent's own folder.",
        "\nText: what step 2 finds\n",
    ];
    for words in words {
        assert!(body.contains(words), "{words}: {body}");
    }
    assert!(home.model.sent("runs_create").is_empty());
    assert_eq!(home.read("draft.md"), None);

    let (status, said) = home.approve_all(&card).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(said.contains("one after another"), "{said}");
    for id in &ids {
        let step = home.ended(id).await;
        assert_eq!(step["status"], "completed", "{step}");
        // The agent hears that a step worked, and not what it found.
        let heard = step.to_string();
        assert!(!heard.contains("landlord"), "{heard}");
        let kept = read_record(home.dir.path(), id).to_string();
        assert!(!kept.contains("landlord"), "{kept}");
    }
    assert_eq!(home.read("draft.md").as_deref(), Some(ANSWER));
    let runs = home.model.sent("runs_create");
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["offer_id"], "chosen");
    let prompt = runs[0]["input"]["messages"][0]["content"].as_str().unwrap();
    assert_eq!(prompt, format!("Do what text 1 says.\n\nText 1:\n{TASK}"));
    assert_eq!(home.note(), "Its plan is done, all 3 steps.");
}

#[tokio::test]
async fn the_owner_can_allow_one_step_after_another_and_sees_each_text_first() {
    let home = Home::new().await;
    let ids = home.submit(task_plan()).await;
    let first = home.card().await;
    let (status, said) = home.approve_next(&first).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(said.contains("then asks you about the next one"), "{said}");
    assert_eq!(home.ended(&ids[0]).await["status"], "completed");
    // The next card has the text that goes to the model, and the two steps left.
    let second = home.card().await;
    let body = second["body"].as_str().unwrap();
    assert!(body.starts_with("Step 2 of 3\n"), "{body}");
    assert!(
        body.contains(&format!("Sends the model: {TASK:?}")),
        "{body}"
    );
    assert_eq!(second["step_bindings"].as_array().unwrap().len(), 2);
    assert!(home.model.sent("runs_create").is_empty());
    // The first card is out of date, and the last step cannot go first.
    let (status, _) = home.approve_all(&first).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut early = second.clone();
    early["request_binding"] = second["step_bindings"][1].clone();
    let (status, said) = home.approve_next(&early).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(said.contains("the one before it is not done"), "{said}");
    assert_eq!(home.status(&ids[1]), "pending");

    let (status, said) = home.approve_next(&second).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(said.contains("then asks you about the next one"), "{said}");
    assert_eq!(home.ended(&ids[1]).await["status"], "completed");
    let third = home.card().await;
    let body = third["body"].as_str().unwrap();
    assert!(body.contains(&format!("Text: {ANSWER:?}")), "{body}");
    assert!(third["step_bindings"].is_null(), "{third}");
    assert_eq!(home.read("draft.md"), None);
    let (status, said) = home.approve_next(&third).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    // No step is left, so Home does not promise another question.
    assert!(said.contains("Home does this step, the last one"), "{said}");
    assert!(!said.contains("next"), "{said}");
    assert_eq!(home.ended(&ids[2]).await["status"], "completed");
    assert_eq!(home.read("draft.md").as_deref(), Some(ANSWER));
}

#[tokio::test]
async fn a_plan_ends_with_the_first_step_that_does_not_work() {
    let home = Home::new().await;
    *home.model.ends.lock().unwrap() = Some("failed");
    let ids = home.submit(task_plan()).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(home.ended(&ids[2]).await["status"], "not_sent");
    assert_eq!(home.status(&ids[1]), "failed");
    assert_eq!(home.read("draft.md"), None);
    assert_eq!(
        home.note(),
        "Its plan ended at step 2 of 3: the model could not answer."
    );
    // The same for a task that is not there.
    std::fs::remove_file(home.object("task.txt").2).unwrap();
    let ids = home.submit(task_plan()).await;
    home.approve_all(&home.card().await).await;
    assert_eq!(home.ended(&ids[2]).await["status"], "not_sent");
    assert_eq!(home.model.sent("runs_create").len(), 1);
    assert_eq!(
        home.note(),
        "Its plan ended at step 1 of 3: Home could not read the file."
    );
}

/// The model on this computer gives one answer at a time. Its owner can be
/// talking to it in Assistant when the agent's question comes.
#[tokio::test]
async fn a_question_waits_while_the_model_answers_somebody_else() {
    let home = Home::new().await;
    *home.model.refusals.lock().unwrap() = vec!["model_busy", "model_busy"];
    let ids = home.submit(task_plan()).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(home.ended(&ids[2]).await["status"], "completed");
    assert_eq!(home.read("draft.md").as_deref(), Some(ANSWER));
    assert_eq!(home.note(), "Its plan is done, all 3 steps.");
    // The provider keeps a refusal under its id, so each try has its own.
    let runs = home.model.sent("runs_create");
    let mut tries: Vec<_> = runs
        .iter()
        .map(|run| run["runtime_binding"]["request_id"].to_string())
        .collect();
    tries.sort();
    tries.dedup();
    assert_eq!((runs.len(), tries.len()), (3, 3), "{tries:?}");
    // The owner's yes was for one run, and one run is counted.
    let budget = home.ctx.model_budget.as_ref().unwrap();
    let once = budget.account.held_for_test(&budget.agent);
    let ids = home.submit(task_plan()).await;
    home.approve_all(&home.card().await).await;
    assert_eq!(home.ended(&ids[2]).await["status"], "completed");
    assert_eq!(budget.account.held_for_test(&budget.agent), 2 * once);
}

#[tokio::test]
async fn a_stop_ends_the_wait_for_a_busy_model() {
    let home = Home::new().await;
    *home.model.refusals.lock().unwrap() = vec!["model_busy"; 100];
    let ids = home.submit(task_plan()).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    home.model.asked.notified().await;
    let stop = home.ctx.stop.as_ref().unwrap();
    stop.requested
        .store(true, std::sync::atomic::Ordering::Release);
    home.reaches(&ids[2], "not_sent").await;
    assert_eq!(
        home.note(),
        "Its plan ended at step 2 of 3: the agent was stopped."
    );
}

#[tokio::test]
async fn the_owner_reads_what_kept_the_model_from_answering() {
    let home = Home::new().await;
    let memory = "this computer had too little free memory for the model. \
        Close other apps, then start the agent again";
    for (code, why) in [
        ("model_memory_unavailable", memory),
        ("model_memory_critical", memory),
        ("backend_timeout", "the model gave no answer in time"),
        ("backend_failed", "the model could not answer"),
    ] {
        *home.model.refusals.lock().unwrap() = vec![code];
        let ids = home.submit(task_plan()).await;
        home.approve_all(&home.card().await).await;
        assert_eq!(home.ended(&ids[2]).await["status"], "not_sent");
        assert_eq!(
            home.note(),
            format!("Its plan ended at step 2 of 3: {why}.")
        );
    }
}

/// The last try can begin inside the time of a step and be refused after it.
#[tokio::test]
async fn the_owner_reads_that_the_model_was_busy_all_the_time() {
    let home = Home::new().await;
    let thinks = std::time::Duration::from_secs(35);
    *home.model.thinks.lock().unwrap() = thinks;
    *home.model.refusals.lock().unwrap() = vec!["model_busy"; 100];
    let ids = home.submit(task_plan()).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    // Three tries of 35 seconds, with 1 and 2 seconds between them. The clock
    // stands still only while nothing but these waits is left.
    home.model.asked.notified().await;
    tokio::time::pause();
    home.model.asked.notified().await;
    home.model.asked.notified().await;
    tokio::time::advance(thinks).await;
    tokio::time::resume();
    home.reaches(&ids[2], "not_sent").await;
    assert_eq!(home.model.sent("runs_create").len(), 3);
    assert_eq!(home.status(&ids[1]), "failed");
    assert_eq!(
        home.note(),
        "Its plan ended at step 2 of 3: the model was busy with other answers all the time."
    );
}

#[tokio::test]
async fn a_stop_ends_the_answer_that_is_under_way_and_the_steps_after_it() {
    let home = Home::new().await;
    *home.model.ends.lock().unwrap() = None;
    let ids = home.submit(task_plan()).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    home.model.asked.notified().await;
    assert_eq!(home.status(&ids[1]), "dispatching");
    let stop = home.ctx.stop.as_ref().unwrap();
    stop.requested
        .store(true, std::sync::atomic::Ordering::Release);
    home.reaches(&ids[2], "not_sent").await;
    assert_eq!(home.model.sent("runs_cancel").len(), 1);
    assert_eq!(
        home.note(),
        "Its plan ended at step 2 of 3: the agent was stopped."
    );
    assert_eq!(home.model.sent("runs_create").len(), 1);
    assert_eq!(home.read("draft.md"), None);
}

#[tokio::test]
async fn a_changed_card_or_a_passkey_for_less_starts_nothing() {
    let home = Home::new().await;
    let ids = home.submit(task_plan()).await;
    let card = home.card().await;
    // A passkey for the first step is not one for the plan.
    let one = home.passkey(json!({ "request_id": ids[0] }));
    let (status, _) = home.press_all(&card, &one).await;
    assert_ne!(status, StatusCode::OK);
    assert!(ids.iter().all(|id| home.status(id) == "pending"));
    // A card that leaves a step out does not show the plan.
    let mut short = card.clone();
    short["step_bindings"].as_array_mut().unwrap().pop();
    let (status, said) = home.approve_all(&short).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(said.contains("the plan has changed since"), "{said}");
    assert!(ids.iter().all(|id| home.status(id) == "pending"));
    // The last step changed after the card was drawn: the whole plan ends.
    let mut record = read_record(home.dir.path(), &ids[2]);
    record["request"]["request"]["path"] = json!("localhost://UsersAI/self/Documents/other.md");
    write_record(home.dir.path(), &ids[2], &record);
    let (status, said) = home.approve_all(&card).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
    assert_eq!(home.status(&ids[2]), "stale");
    assert_eq!(home.status(&ids[0]), "not_sent");
    assert!(home.model.sent("runs_create").is_empty());
}

#[tokio::test]
async fn a_no_ends_the_plan_and_a_plan_without_a_model_says_what_to_do() {
    let home = Home::new().await;
    let ids = home.submit(task_plan()).await;
    let body = json!({ "action_id": format!("agent-plan-deny-request:{}", ids[0]) });
    let (status, said) = post_action(&home.app, &home.token, body).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(ids.iter().all(|id| home.status(id) == "denied"));
    assert_eq!(home.note(), "Its plan ended at step 1 of 3: you said no.");

    home.choose("gone");
    let refused = submit_agent_plan_for_test(&home.ctx, &task_plan()).await;
    assert_eq!(refused["code"], "submit_agent_plan_refused", "{refused}");
    assert!(home.note().contains("Open Assistant and choose a model."));
    // An app whose signed list has other models only gets no card for this one.
    home.choose("chosen");
    let mut narrow = home.ctx.clone();
    narrow.manifest_capabilities = vec![
        "localhost://UsersAI/self/Documents/*".into(),
        "localhost://model/offers/sha256/aaaa/runs".into(),
    ];
    let refused = submit_agent_plan_for_test(&narrow, &task_plan()).await;
    assert_eq!(refused["code"], "submit_agent_plan_refused", "{refused}");
    assert!(home.note().contains("may not ask the model you chose"));
    assert!(agent_plan_cards(&home.app, &home.token).await.is_empty());
    // Without a choice it is the first model on the owner's device.
    home.choose("");
    home.submit(task_plan()).await;
    let body = home.card().await["body"].to_string();
    assert!(body.contains("Model near"), "{body}");
}

/// The limits of a plan with one step hold for each step, and together for all.
#[tokio::test]
async fn the_steps_of_a_plan_count_one_by_one() {
    let home = Home::new().await;
    let write = |name: usize| {
        let path = format!("localhost://UsersAI/self/Documents/{name}.md");
        step(
            "localhost",
            "write",
            json!({"path": path, "content": [120]}),
        )
    };
    let writes = |many: usize| json!({ "steps": (0..many).map(write).collect::<Vec<_>>() });
    let refused = async |plan: serde_json::Value| {
        let answer = submit_agent_plan_for_test(&home.ctx, &plan).await;
        assert_eq!(answer["code"], "submit_agent_plan_refused", "{answer}");
        answer["message"].as_str().unwrap().to_string()
    };
    assert!(refused(writes(9)).await.contains("1 to 8 steps"));
    assert!(refused(json!({ "steps": [] })).await.contains("1 to 8"));
    let mut long = writes(2);
    long["steps"][1]["request"]["content"] = json!(vec![120; 400]);
    assert!(refused(long).await.contains("refused rather than cut"));
    assert!(!home.dir.path().join("inspect-actions").exists());
    home.submit(writes(6)).await;
    assert!(refused(writes(3)).await.contains("8 open agent plans"));
    home.submit(writes(2)).await;
}

/// In another window the owner puts another model behind the same name, after
/// the card was drawn. The yes was for the one that stood there: the new one
/// gets no text, and the agent's account pays nothing.
#[tokio::test]
async fn a_yes_to_a_model_is_not_one_to_what_takes_its_place() {
    for step_by_step in [false, true] {
        let home = Home::new().await;
        let ids = home.submit(task_plan()).await;
        let mut card = home.card().await;
        if step_by_step {
            home.approve_next(&card).await;
            assert_eq!(home.ended(&ids[0]).await["status"], "completed");
            card = home.card().await;
        }
        *home.model.behind.lock().unwrap() = "sha256:9";
        let (status, said) = home.approve_all(&card).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert_eq!(home.ended(&ids[2]).await["status"], "not_sent");
        assert!(home.model.sent("runs_create").is_empty());
        assert_eq!(home.status(&ids[1]), "refused");
        assert_eq!(
            home.note(),
            "Its plan ended at step 2 of 3: the model or its settings changed since this plan was made. Look at the plan again."
        );
        let budget = home.ctx.model_budget.as_ref().unwrap();
        assert_eq!(budget.account.held_for_test(&budget.agent), 0);
        // The next plan names what stands there now.
        home.submit(task_plan()).await;
        let (status, said) = home.approve_all(&home.card().await).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        home.model.asked.notified().await;
        let runs = home.model.sent("runs_create");
        assert_eq!(runs[0]["expected_execution_binding_hash"], "sha256:9");
    }
}

/// Without a permission for the online model no plan is put before the owner,
/// who would give a passkey for one that ends at its question. They read where
/// the permission comes from.
#[tokio::test]
async fn a_plan_for_an_online_model_waits_for_its_permission_first() {
    let home = Home::new().await;
    home.choose(ONLINE);
    let refused = submit_agent_plan_for_test(&home.ctx, &task_plan()).await;
    assert_eq!(refused["code"], "submit_agent_plan_refused", "{refused}");
    let note = home.note();
    assert!(note.contains("no permission from you"), "{note}");
    assert!(note.contains("allow it in Inbox"), "{note}");
    assert!(agent_plan_cards(&home.app, &home.token).await.is_empty());

    let until = (crate::auth::now_ts() + 600) * 1_000;
    crate::api::plant_offer_approval(home.dir.path(), ONLINE, &home.proof, until);
    home.submit(task_plan()).await;
    let body = home.card().await["body"].to_string();
    assert!(body.contains("Model model:openrouter"), "{body}");
}
