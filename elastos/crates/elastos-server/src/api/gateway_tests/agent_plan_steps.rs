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
    /// What a look at the events of a run finds. Null: it fails.
    events: std::sync::Mutex<serde_json::Value>,
    /// Whoever holds this keeps a new run from beginning.
    create: tokio::sync::Mutex<()>,
    asked: tokio::sync::Notify,
    /// What stands behind the offer "chosen".
    behind: std::sync::Mutex<&'static str>,
    /// Happens once, while the model is asked for this.
    meanwhile: std::sync::Mutex<Option<(&'static str, Meanwhile)>>,
}

type Meanwhile = Box<dyn FnOnce() + Send>;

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
        let happens = {
            let mut meanwhile = self.meanwhile.lock().unwrap();
            meanwhile.take_if(|(op, _)| request["op"] == *op)
        };
        if let Some((_, happens)) = happens {
            happens();
        }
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
                drop(self.create.lock().await);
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
            "runs_events" => {
                let mut events = self.events.lock().unwrap();
                if events.is_null() {
                    return Err(ProviderError::Provider("away".to_string()));
                }
                let page = events.clone();
                events["events"] = json!([]);
                page
            }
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
    state: GatewayState,
    /// The owner as their open Home has them.
    signed_in: TestPasskeyAuthority,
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
            events: std::sync::Mutex::new(json!({"events": [], "next_cursor": 0})),
            create: Default::default(),
            asked: Default::default(),
            behind: std::sync::Mutex::new("sha256:2"),
            meanwhile: Default::default(),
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
            app: gateway_router(state.clone()),
            state,
            token,
            owner: owner.principal_id.clone(),
            proof: owner.proof_binding_id.clone(),
            signed_in: owner,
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

    /// Home is locked and the agent does not end. `again`: then Home is opened.
    #[cfg(feature = "passphrase-unlock")]
    fn lock(&self, again: bool) -> Meanwhile {
        let dir = self.dir.path().to_path_buf();
        let book = self.ctx.plan_book.clone().unwrap();
        Box::new(move || {
            crate::HomeKeyVault::lock(&dir);
            book.lock().unwrap().mark_all_stopping();
            if again {
                crate::HomeKeyVault::unlock_for_test(&dir).unwrap();
            }
        })
    }

    /// The tokens that the agent's account holds for its questions.
    #[cfg(feature = "passphrase-unlock")]
    fn held(&self) -> u64 {
        let budget = self.ctx.model_budget.as_ref().unwrap();
        budget.account.held_for_test(&budget.agent)
    }

    fn status(&self, id: &str) -> String {
        let record = read_record(self.dir.path(), id);
        record["status"].as_str().unwrap().to_string()
    }

    fn note(&self) -> String {
        self.whole_note().text
    }

    fn whole_note(&self) -> super::gateway_inspect_actions::PlanNote {
        let notes = super::gateway_inspect_actions::agent_plan_notes(self.dir.path(), &self.owner);
        notes.get(&self.agent).unwrap().clone()
    }

    /// Waits until the owner reads this about the plan.
    async fn says(&self, words: &str, writing: Option<&str>) {
        let said = async {
            loop {
                let note = self.whole_note();
                if note.text == words && note.writing.as_deref() == writing {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), said)
            .await
            .unwrap_or_else(|_| panic!("{:?}", self.whole_note()));
    }
}

/// The sealed Inbox gives the same two answers through Home's service: the next
/// step alone, and then all that are left with one passkey.
#[tokio::test]
async fn the_service_approves_the_next_step_and_then_the_rest_of_a_plan() {
    use super::gateway_inbox_service as service;
    let home = Home::new().await;
    let ids = home.submit(task_plan()).await;
    let person = &home.signed_in;
    let owner = HomeLaunchTokenContext::for_test(
        person.principal_id.clone(),
        person.session_id.clone(),
        Some(person.proof_binding_id.clone()),
        person.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    let (dir, inbox) = (home.dir.path(), INBOX_CAPSULE_ID);
    let page = projection_launch_token_for_authority_context(dir, inbox, person);
    for (answer, label, said) in [
        ("approve", "Approve only the next step", "this step"),
        ("approve-all", "Approve all 2 steps", "one after another"),
    ] {
        let params = json!({ "id": home.card().await["id"], "answer": answer });
        let question = service::question(&home.state, &owner, &params).await;
        let question = question.unwrap();
        assert_eq!(question.yes, label);
        let step = question.passkey.as_ref().unwrap();
        let passkey =
            step_up_token_for_app_context(dir, inbox, &page, step.operation, &step.request);
        let proof = service::Proof {
            token: &passkey,
            launch: &page,
        };
        let done = service::settle(&home.state, &owner, &params, Some(proof)).await;
        let done = done.unwrap();
        assert!(done.message.contains(said), "{}", done.message);
        if answer == "approve" {
            assert_eq!(home.ended(&ids[0]).await["status"], "completed");
            assert_eq!(home.status(&ids[1]), "pending");
        }
    }
    for id in &ids[1..] {
        assert_eq!(home.ended(id).await["status"], "completed");
    }
    assert_eq!(home.read("draft.md").as_deref(), Some(ANSWER));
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
    // The owner opens the result with one press.
    assert_eq!(home.whole_note().file.as_deref(), Some("draft.md"));
    assert_eq!(json!(home.whole_note())["plan_id"], ids[0]);
}

/// The owner sees that the model is busy with others, then the words as they
/// come. They are nowhere on disk, and nothing is left of them after a stop.
#[tokio::test]
async fn the_owner_reads_along_while_the_model_answers_a_plan() {
    let home = Home::new().await;
    *home.model.ends.lock().unwrap() = None;
    let looks = |page: serde_json::Value| *home.model.events.lock().unwrap() = page;
    looks(
        json!({"events": [{"sequence": 1, "kind": "waiting", "data": {}}], "next_cursor": 1, "ahead": 2}),
    );
    // The agent has another question open. That one is not the plan's.
    let binding = json!({"principal_id": "p", "session_id": "s", "capsule_id": "c", "grant_id": "g", "request_id": "r"});
    let open = json!({"status": "ok", "data": {"run_id": "run:other", "status": "running"}});
    let runs = home.ctx.stop.as_ref().unwrap().model_runs.clone();
    runs.track(
        &json!({ "runtime_binding": binding }),
        Arc::new(|_| Box::pin(async { None })),
        async { open },
        |answer| Some(answer.clone()),
    )
    .await
    .unwrap();
    assert_eq!(runs.open().len(), 1);
    let ids = home.submit(task_plan()).await;
    let on_its_way = home.model.create.lock().await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let at = |now: &str| format!("Home is at step 2 of 3. {now}");
    // The model has nothing to read yet.
    home.says(&at("Home sends the question to the model."), None)
        .await;
    drop(on_its_way);
    home.says(&at("The model answers other questions first."), None)
        .await;
    looks(json!({"events": [], "next_cursor": 1}));
    home.says(&at("The model reads the question."), None).await;
    looks(json!({"events": [], "next_cursor": 1, "live_text": "Dear"}));
    let writes = at("The model is writing its answer.");
    home.says(&writes, Some("Dear")).await;
    let text = |sequence: u64, text: &str| json!({"sequence": sequence, "kind": "text_delta", "data": {"text": text}});
    looks(json!({"events": [text(2, "Dear landlord")], "next_cursor": 2}));
    home.says(&writes, Some("Dear landlord")).await;
    // A look that fails says so, and the words stay.
    looks(serde_json::Value::Null);
    let unseen = at("Home cannot see at the moment how far the answer is.");
    home.says(&unseen, Some("Dear landlord")).await;
    looks(json!({"events": [], "next_cursor": 2, "live_text": ","}));
    home.says(&writes, Some("Dear landlord,")).await;
    let sent = home.model.sent("runs_events");
    assert!(sent.iter().all(|look| look["runtime_binding"].is_object()));
    // Each look asks for what comes after the one before.
    let mut after: Vec<_> = (sent.iter())
        .map(|look| look["after_sequence"].as_u64().unwrap())
        .collect();
    after.dedup();
    assert_eq!(after, [0, 1, 2]);
    let kept = read_record(home.dir.path(), &ids[1]).to_string();
    assert!(!kept.contains("Dear"), "{kept}");
    let note = home.whole_note();
    assert!(note.open && note.file.is_none(), "{note:?}");

    let stop = home.ctx.stop.as_ref().unwrap();
    stop.requested
        .store(true, std::sync::atomic::Ordering::Release);
    home.says(
        "Its plan ended at step 2 of 3: the agent was stopped.",
        None,
    )
    .await;
    assert!(
        crate::plan_answer::so_far(&ids[1]).is_none(),
        "words are left"
    );
    assert_eq!(home.read("draft.md"), None);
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
async fn a_changed_task_stops_before_the_model_and_the_write() {
    use sha2::{Digest, Sha256};

    let home = Home::new().await;
    let task = format!(
        "{} Save as draft.md.\n",
        "Write to the landlord. ".repeat(50)
    );
    let mut plan = task_plan();
    let hash = hex::encode(Sha256::digest(task.as_bytes()));
    plan["steps"][1]["request"]["task_sha256"] = json!(hash);
    home.write("task.txt", &task);
    let ids = home.submit(plan.clone()).await;
    home.write("task.txt", &task.replace("draft.md", "two.md"));
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(home.ended(&ids[2]).await["status"], "not_sent");
    assert!(home.model.sent("runs_create").is_empty());
    assert_eq!(home.read("draft.md"), None);

    home.write("task.txt", &task);
    let ids = home.submit(plan).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(home.ended(&ids[2]).await["status"], "completed");
    assert_eq!(home.model.sent("runs_create").len(), 1);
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

/// The lock can come while a step is on its way. Neither it nor a step after it
/// goes on, also when Home could not stop the agent.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_plan_that_runs_asks_and_writes_nothing_once_home_is_locked() {
    use crate::resource_bridge::PlanDispatchPoint::{AfterToken, BeforeCheck, InEffect};
    for (at, point) in [
        (0, AfterToken),
        (1, BeforeCheck),
        (1, AfterToken),
        (1, InEffect),
    ] {
        let home = Home::new().await;
        crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
        let ids = home.submit(task_plan()).await;
        let held = crate::resource_bridge::arm_plan_dispatch_hold(&ids[at], point);
        let (status, said) = home.approve_all(&home.card().await).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        held.entered.notified().await;
        crate::HomeKeyVault::lock(home.dir.path());
        held.release.notify_one();
        home.reaches(&ids[2], "not_sent").await;
        assert!(home.model.sent("runs_create").is_empty(), "{at} {point:?}");
        assert_eq!(home.status(&ids[at]), "refused", "{at} {point:?}");
        let note = format!("Its plan ended at step {} of 3: Home is locked.", at + 1);
        assert_eq!(home.note(), note, "{point:?}");
        assert!(!home.object("draft.md").2.exists(), "{at} {point:?}");
    }
}

/// A question that waits for a busy model is not asked again after a lock.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_lock_ends_the_wait_for_a_busy_model() {
    let home = Home::new().await;
    crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
    *home.model.refusals.lock().unwrap() = vec!["model_busy"];
    let ids = home.submit(task_plan()).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    home.model.asked.notified().await;
    crate::HomeKeyVault::lock(home.dir.path());
    home.reaches(&ids[2], "not_sent").await;
    assert_eq!(home.model.sent("runs_create").len(), 1);
    assert_eq!(
        home.note(),
        "Its plan ended at step 2 of 3: Home is locked."
    );
}

/// Home is locked while the model answers, the agent does not end, and Home is
/// open again before the answer is there. The yes was from before the lock.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_plan_from_before_a_lock_does_not_go_on_when_home_is_open_again() {
    let mut home = Home::new().await;
    let dir = home.dir.path().to_path_buf();
    crate::HomeKeyVault::unlock_for_test(&dir).unwrap();
    let runtime = bare_runtime(&dir).await;
    let session = home.ctx.capsule_id.clone();
    let manifest = crate::runtime::tests::component_manifest_json("helper");
    let handle = elastos_compute::CapsuleHandle {
        id: elastos_common::CapsuleId(session.clone()),
        manifest: serde_json::from_str(&manifest).unwrap(),
        args: Vec::new(),
    };
    runtime
        .register_capsule(crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: session.clone(),
            name: "helper".to_string(),
            status: crate::runtime::CAPSULE_RUNNING.to_string(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: Some(handle),
            session_id: session.clone(),
            principal: Some(home.agent.clone()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
    runtime.plant_activation_stop_for_test(&session);
    runtime.bind_plan_instance(&session, &home.agent);
    home.ctx.plan_book = Some(runtime.plan_book());
    let ids = home.submit(task_plan()).await;
    let answers = home.model.create.lock().await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    home.model.asked.notified().await;

    runtime.arm_failing_capsule_stop(&session);
    crate::HomeKeyVault::lock(&dir);
    assert!(!runtime.lock_active_home_state().await, "the agent ended");
    crate::HomeKeyVault::unlock_for_test(&dir).unwrap();
    drop(answers);
    home.reaches(&ids[2], "not_sent").await;
    assert_eq!(
        home.note(),
        "Its plan ended at step 2 of 3: the agent was stopped."
    );
    assert_eq!(home.read("draft.md"), None);
}

/// A step was let in, and before it does something Home is locked and opened
/// again. An ordinary stop waits for such a step. A lock ends it.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_step_that_was_let_in_before_a_lock_does_nothing_when_home_is_open_again() {
    use crate::resource_bridge::PlanDispatchPoint::InEffect;
    for at in 0..3 {
        let home = Home::new().await;
        crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
        let ids = home.submit(task_plan()).await;
        let held = crate::resource_bridge::arm_plan_dispatch_hold(&ids[at], InEffect);
        let (status, said) = home.approve_all(&home.card().await).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        held.entered.notified().await;
        home.lock(true)();
        held.release.notify_one();
        let last = if at == 2 { "refused" } else { "not_sent" };
        home.reaches(&ids[2], last).await;
        assert_eq!(home.status(&ids[at]), "refused", "{at}");
        let note = format!(
            "Its plan ended at step {} of 3: the agent was stopped.",
            at + 1
        );
        assert_eq!(home.note(), note);
        let asked = home.model.sent("runs_create").len();
        assert_eq!(asked, usize::from(at == 2), "{at}");
        assert_eq!(home.held() > 0, at == 2, "{at}: the account holds a run");
        assert_eq!(home.read("draft.md"), None, "{at}");
    }
}

/// The lock comes while Home asks which models there are. The question is not
/// sent, and the agent's account does not pay for it.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_lock_while_home_lists_the_models_costs_the_agent_nothing() {
    use crate::resource_bridge::PlanDispatchPoint::InEffect;
    for (again, why) in [(false, "Home is locked"), (true, "the agent was stopped")] {
        let home = Home::new().await;
        crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
        let ids = home.submit(task_plan()).await;
        let held = crate::resource_bridge::arm_plan_dispatch_hold(&ids[1], InEffect);
        let (status, said) = home.approve_all(&home.card().await).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        held.entered.notified().await;
        *home.model.meanwhile.lock().unwrap() = Some(("offers_list", home.lock(again)));
        held.release.notify_one();
        home.reaches(&ids[2], "not_sent").await;
        assert!(home.model.meanwhile.lock().unwrap().is_none());
        assert!(home.model.sent("runs_create").is_empty(), "{again}");
        assert_eq!(home.held(), 0, "{again}");
        let note = format!("Its plan ended at step 2 of 3: {why}.");
        assert_eq!(home.note(), note);
    }
}

/// The model ends its answer in the moment of the lock. The answer is not used,
/// and Home does not ask about a next step with it.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn an_answer_that_comes_with_a_lock_opens_no_next_card() {
    for (again, why) in [(false, "Home is locked"), (true, "the agent was stopped")] {
        let home = Home::new().await;
        crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
        let ids = home.submit(task_plan()).await;
        for at in 0..2 {
            if at == 1 {
                *home.model.meanwhile.lock().unwrap() = Some(("runs_get", home.lock(again)));
            }
            let (status, said) = home.approve_next(&home.card().await).await;
            assert_eq!(status, StatusCode::OK, "{said}");
        }
        home.reaches(&ids[2], "not_sent").await;
        assert!(home.model.meanwhile.lock().unwrap().is_none());
        assert_eq!(home.status(&ids[1]), "failed", "{again}");
        let note = format!("Its plan ended at step 2 of 3: {why}.");
        assert_eq!(home.note(), note);
    }
}

/// The step was done, and Home is locked before it asks about the next one.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn no_next_card_is_opened_for_a_plan_that_a_lock_has_ended() {
    use crate::resource_bridge::PlanDispatchPoint::BeforeSettle;
    for again in [false, true] {
        let home = Home::new().await;
        crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
        let ids = home.submit(task_plan()).await;
        let held = crate::resource_bridge::arm_plan_dispatch_hold(&ids[0], BeforeSettle);
        let (status, said) = home.approve_next(&home.card().await).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        held.entered.notified().await;
        home.lock(again)();
        held.release.notify_one();
        home.reaches(&ids[2], "instance ended").await;
        assert_eq!(home.status(&ids[0]), "completed");
        assert_eq!(home.status(&ids[1]), "instance ended", "{again}");
        assert_eq!(
            home.note(),
            "Its plan ended at step 2 of 3: the agent was stopped."
        );
    }
}

/// The step was done, and Home can no longer send the next one: its agent ended
/// and the record could not be closed, or the Runtime of the plan is gone. A card
/// would take a passkey for nothing.
#[tokio::test]
async fn no_next_card_is_opened_for_a_step_that_home_can_no_longer_send() {
    use crate::resource_bridge::{self as bridge, PlanDispatchPoint::BeforeSettle};
    for agent_ended in [true, false] {
        let home = Home::new().await;
        let ids = home.submit(task_plan()).await;
        let held = bridge::arm_plan_dispatch_hold(&ids[0], BeforeSettle);
        let (status, said) = home.approve_next(&home.card().await).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        held.entered.notified().await;
        if agent_ended {
            let session = &home.ctx.capsule_id;
            let book = home.ctx.plan_book.as_ref().unwrap();
            book.lock().unwrap().close_for_test(session);
            bridge::forget_agent_plan_dispatch_authority(Some(home.dir.path()), session);
        } else {
            let mut gone = home.ctx.clone();
            gone.provider_registry = Arc::default();
            let next = &task_plan()["steps"][1];
            bridge::retain_agent_plan_dispatch_authority(&ids[1], &home.owner, &gone, next)
                .unwrap();
        }
        held.release.notify_one();
        home.reaches(&ids[2], "instance ended").await;
        assert_eq!(home.status(&ids[0]), "completed", "{agent_ended}");
        assert_eq!(home.status(&ids[1]), "instance ended", "{agent_ended}");
        let cards = agent_plan_cards(&home.app, &home.token).await;
        assert!(cards.is_empty(), "{agent_ended}: {cards:?}");
        assert_eq!(
            home.note(),
            "Its plan ended at step 2 of 3: the agent was stopped."
        );
    }
}

/// A step that deletes a file waits until Library has moved another one. Home is
/// locked and opened again in that time.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_step_that_waits_for_a_move_in_library_ends_with_a_lock() {
    use crate::resource_bridge::PlanDispatchPoint::InEffect;
    for locks in [false, true] {
        let mut home = Home::new().await;
        let (state, calls) = agent_plan_dispatch_state(home.dir.path()).await;
        home.state = state;
        home.ctx.provider_registry = home.state.provider_registry.clone().unwrap();
        crate::HomeKeyVault::unlock_for_test(home.dir.path()).unwrap();
        let path = "localhost://UsersAI/self/Documents/task.txt";
        let delete = step("localhost", "delete", json!({ "path": path }));
        let plan = json!({"steps": [delete]});
        let answer = submit_agent_plan_for_test(&home.ctx, &plan).await;
        let id = answer["result"]["data"]["request_id"].as_str();
        let id = id.unwrap_or_else(|| panic!("{answer}"));
        let held = crate::resource_bridge::arm_plan_dispatch_hold(id, InEffect);
        let moves = crate::library::no_move_during("delete", &home.object("task.txt").1).await;
        assert!(moves.is_some());
        set_approved(home.dir.path(), id);
        let deletes = tokio::spawn({
            let (state, owner, id) = (home.state.clone(), home.owner.clone(), id.to_string());
            async move {
                let owner = dispatch_context(&owner);
                super::gateway_inspect_actions::dispatch_approved_agent_plan(&state, &owner, &id)
                    .await
            }
        });
        held.entered.notified().await;
        held.release.notify_one();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!deletes.is_finished(), "{}", home.status(id));
        if locks {
            home.lock(true)();
        }
        drop(moves);
        let _ = deletes.await.unwrap();
        let sent = calls.lock().await.len();
        assert_eq!(sent, usize::from(!locks), "{}", home.status(id));
        let ended = if locks { "refused" } else { "completed" };
        assert_eq!(home.status(id), ended);
    }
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

/// The card says that file text leaves this Home, also the card that comes
/// after the owner approved only the step that reads the file.
#[tokio::test]
async fn every_card_says_that_file_text_leaves_this_home() {
    let home = Home::new().await;
    let dir = home.dir.path();
    let root = crate::auth::principal_stored_localhost_root(Some(dir), &home.owner).unwrap();
    let uri = format!("{root}/Documents/report-a.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(dir, &home.owner, &root, &uri, &path, b"Sales rose.")
        .unwrap();
    let until = (crate::auth::now_ts() + 600) * 1_000;
    crate::api::plant_offer_approval(dir, ONLINE, &home.proof, until);
    home.choose(ONLINE);
    let mut plan = task_plan();
    plan["steps"][0]["request"]["path"] = json!("localhost://Users/self/Documents/report-a.txt");
    let ids = home.submit(plan).await;
    let card = home.card().await;
    let body = card["body"].as_str().unwrap();
    assert!(
        body.contains(r#"Reads: "report-a.txt" in Documents"#),
        "{body}"
    );
    assert!(body.contains("This text leaves this Home."), "{body}");
    let (status, said) = home.approve_next(&card).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(home.ended(&ids[0]).await["status"], "completed");
    let card = home.card().await;
    let body = card["body"].as_str().unwrap();
    assert!(body.starts_with("Step 2 of 3"), "{body}");
    assert!(body.contains("This text leaves this Home."), "{body}");
}

#[tokio::test]
async fn a_model_on_this_home_gets_file_text_without_those_words() {
    let home = Home::new().await;
    home.submit(task_plan()).await;
    let body = home.card().await["body"].to_string();
    assert!(!body.contains("leaves this Home"), "{body}");
}

#[tokio::test]
async fn a_plan_with_an_owners_file_is_one_that_its_card_says_in_full() {
    let home = Home::new().await;
    let owner = "localhost://Users/self/Documents/report-a.txt";
    for plan in [
        json!({"steps": [step("localhost", "read", json!({"path": owner, "offset": 2}))]}),
        json!({"steps": [
            step("localhost", "read", json!({"path": owner})),
            step("availability", "status", json!({})),
        ]}),
    ] {
        let refused = submit_agent_plan_for_test(&home.ctx, &plan).await;
        assert_eq!(refused["code"], "submit_agent_plan_refused", "{refused}");
    }
    assert!(agent_plan_cards(&home.app, &home.token).await.is_empty());
}

const OWNERS: &str = "localhost://Users/self/Documents/report-a.txt";
const SECRET: &str = "The vault code is 4417-orchid.";

fn plant_owners(home: &Home, text: &str) {
    let dir = home.dir.path();
    let root = crate::auth::principal_stored_localhost_root(Some(dir), &home.owner).unwrap();
    let uri = format!("{root}/Documents/report-a.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(dir, &home.owner, &root, &uri, &path, text.as_bytes())
        .unwrap();
}

fn owners_plan() -> serde_json::Value {
    let mut plan = task_plan();
    plan["steps"][0]["request"]["path"] = json!(OWNERS);
    plan["steps"].as_array_mut().unwrap().push(step(
        "localhost",
        "write",
        json!({"path": "localhost://UsersAI/self/Documents/copy.txt", "content": {"from_step": 1}}),
    ));
    plan
}

#[tokio::test]
async fn a_plan_of_steps_keeps_the_text_of_an_owners_file_off_the_disk() {
    use super::files::assert_nowhere;
    use sha2::Digest as _;
    let home = Home::new().await;
    let dir = home.dir.path();
    plant_owners(&home, SECRET);
    *home.model.refusals.lock().unwrap() = vec!["model_busy"];
    let ids = home.submit(owners_plan()).await;
    for id in &ids {
        assert!(read_record(dir, id)["owner_files"].is_object());
    }
    let (status, said) = home.approve_next(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let ended = home.ended(&ids[0]).await;
    assert_eq!(ended["status"], "completed", "{ended}");
    assert_eq!(
        ended["dispatch_result"],
        json!({"status": "ok", "data": {"size": SECRET.len()}})
    );
    let card = home.card().await;
    assert!(card["body"].as_str().unwrap().contains(SECRET), "{card}");
    let shown = read_record(dir, &ids[1])["part"]["shown"]["1"].clone();
    assert!(shown.is_string());
    assert_ne!(
        shown,
        json!(hex::encode(sha2::Sha256::digest(SECRET.as_bytes())))
    );
    assert_nowhere(dir, SECRET);
    let (status, said) = home.approve_all(&card).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    for id in &ids {
        assert_eq!(home.ended(id).await["status"], "completed");
    }
    assert_eq!(home.read("copy.txt").as_deref(), Some(SECRET));
    assert_eq!(home.read("draft.md").as_deref(), Some(ANSWER));
    let asked = home.model.sent("runs_create");
    assert_eq!(asked.len(), 2);
    for run in asked {
        let id = run["runtime_binding"]["request_id"].as_str().unwrap();
        assert!(elastos_model_contract::is_private_model_request(id), "{id}");
    }
    assert_nowhere(dir, SECRET);
    assert_nowhere(dir, "our heating is off.");
}

#[tokio::test]
async fn a_plan_of_steps_keeps_the_text_off_the_disk_after_a_fault_and_a_restart() {
    use super::files::assert_nowhere;
    let home = Home::new().await;
    let dir = home.dir.path();
    plant_owners(&home, SECRET);
    let ids = home.submit(owners_plan()).await;
    super::gateway_inspect_actions::arm_plan_settle_faults(dir, &ids[2], "record", 3);
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    home.reaches(&ids[3], "not_sent").await;
    assert_nowhere(dir, SECRET);
    assert_nowhere(dir, "our heating is off.");
    // As an older Home left such a plan.
    for id in &ids {
        let mut record = read_record(dir, id);
        record.as_object_mut().unwrap().remove("owner_files");
        if id == &ids[1] {
            record["result"]["data"] = json!({"text": SECRET});
            record["part"]["shown"] = json!({"1": "a".repeat(64)});
        }
        write_record(dir, id, &record);
    }
    super::settle(dir);
    assert_nowhere(dir, SECRET);
    for id in &ids {
        assert!(read_record(dir, id)["owner_files"].is_object());
    }
    assert!(read_record(dir, &ids[1])["part"]["shown"].is_null());
}

#[tokio::test]
async fn a_later_file_replaced_before_or_during_the_run_ends_the_plan() {
    let home = Home::new().await;
    plant_owners(&home, SECRET);
    let later = || {
        json!({"steps": [
            step("localhost", "read", json!({"path": "localhost://UsersAI/self/Documents/task.txt"})),
            step("model", "ask", json!({"question": "Do what text 1 says.", "from_steps": [1]})),
            step("localhost", "write", json!({"path": OWNERS, "content": {"from_step": 2}})),
        ]})
    };
    let ids = home.submit(later()).await;
    let card = home.card().await;
    plant_owners(&home, "Another text.");
    let (status, said) = home.approve_all(&card).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains("This file was replaced or changed"), "{said}");
    for id in &ids {
        assert_eq!(home.status(id), "pending");
    }
    let (status, said) = home.approve_next(&card).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains("This file was replaced or changed"), "{said}");

    let home = Home::new().await;
    let dir = home.dir.path();
    plant_owners(&home, SECRET);
    let ids = home.submit(later()).await;
    let root = crate::auth::principal_stored_localhost_root(Some(dir), &home.owner).unwrap();
    let uri = format!("{root}/Documents/report-a.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    let (home_dir, owner) = (dir.to_path_buf(), home.owner.clone());
    *home.model.meanwhile.lock().unwrap() = Some((
        "runs_create",
        Box::new(move || {
            crate::auth::write_principal_root_object(
                &home_dir, &owner, &root, &uri, &path, b"New.",
            )
            .unwrap();
        }),
    ));
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let ended = home.ended(&ids[2]).await;
    assert_eq!(
        ended["dispatch_result"]["code"], "plan_file_replaced",
        "{ended}"
    );
    home.says(
        "Its plan ended at step 3 of 3: the file was replaced or changed after the plan was made.",
        None,
    )
    .await;
}

#[tokio::test]
async fn a_plan_of_steps_says_that_a_file_of_the_owner_is_not_there() {
    let home = Home::new().await;
    plant_owners(&home, SECRET);
    let mut plan = task_plan();
    plan["steps"][0]["request"]["path"] = json!("localhost://Users/self/Documents/report-b.txt");
    let ids = home.submit(plan).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let ended = home.ended(&ids[0]).await;
    assert_eq!(
        ended["dispatch_result"]["code"], "plan_file_not_there",
        "{ended}"
    );
    assert_eq!(home.ended(&ids[2]).await["status"], "not_sent");
    assert!(home.model.sent("runs_create").is_empty());
    assert_eq!(
        home.note(),
        "Its plan ended at step 1 of 3: the file is not there."
    );

    let home = Home::new().await;
    plant_owners(&home, SECRET);
    let mut plan = task_plan();
    plan["steps"][2]["request"]["path"] = json!("localhost://Users/self/Documents/new/note.txt");
    let ids = home.submit(plan).await;
    let (status, said) = home.approve_all(&home.card().await).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let ended = home.ended(&ids[2]).await;
    assert_eq!(
        ended["dispatch_result"]["code"], "plan_file_not_there",
        "{ended}"
    );
    assert_eq!(
        home.note(),
        "Its plan ended at step 3 of 3: the file is not there."
    );
}
