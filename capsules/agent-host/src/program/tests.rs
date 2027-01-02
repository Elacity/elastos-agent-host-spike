use super::*;
use serde_json::{json, Value};

/// A Home for one agent: it keeps the journal, asks an owner who has decided
/// already, and answers a plan as the owner did.
struct TestHome {
    task: Option<String>,
    /// Why the task file does not open.
    task_fault: Option<&'static str>,
    /// Takes one step for each plan, as Homes did first.
    one_step: bool,
    /// Resources that the owner refuses.
    refuse: Vec<&'static str>,
    /// What the owner decides about each step, in order.
    decisions: Vec<&'static str>,
    answer: String,
    offers: Vec<&'static str>,
    stored: Option<Vec<u8>>,
    revision: u64,
    /// The next journal write lands and its answer is lost.
    lose_write_reply: bool,
    /// Somebody else writes the notes after the model answers.
    conflict_after_answer: bool,
    /// Why the model does not run.
    model_fault: Option<&'static str>,
    /// So many waits for a plan are refused first.
    waits_taken: usize,
    rights: Rights,
    asked: Vec<(String, String)>,
    invoked: Vec<(String, String)>,
    prompts: Vec<String>,
    plans: Vec<Value>,
    pages: Vec<Vec<Line>>,
    pauses: usize,
}

const RUN: &str = "run:sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

impl TestHome {
    fn new(task: &str, one_step: bool) -> Self {
        Self {
            task: Some(task.to_string()),
            task_fault: None,
            one_step,
            refuse: Vec::new(),
            decisions: Vec::new(),
            answer: "Socks, soap and a map.".to_string(),
            offers: vec![MODEL_OFFER],
            stored: None,
            revision: 0,
            lose_write_reply: false,
            conflict_after_answer: false,
            model_fault: None,
            waits_taken: 0,
            rights: Rights::default(),
            asked: Vec::new(),
            invoked: Vec::new(),
            prompts: Vec::new(),
            plans: Vec::new(),
            pages: Vec::new(),
            pauses: 0,
        }
    }

    fn write(&mut self, body: &[u8]) -> Value {
        if !self.prompts.is_empty() && std::mem::take(&mut self.conflict_after_answer) {
            self.revision += 1;
        }
        let body: Value = serde_json::from_slice(body).unwrap();
        let expected = match self.stored {
            None => json!({"create_only": true}),
            Some(_) => json!({"if_revision": format!("r{}", self.revision)}),
        };
        for (key, value) in expected.as_object().unwrap() {
            if &body[key] != value {
                return json!({"status": "error", "code": "revision_conflict"});
            }
        }
        self.stored = Some(serde_json::from_value(body["content"].clone()).unwrap());
        self.revision += 1;
        json!({"status": "ok", "data": {"revision": format!("r{}", self.revision)}})
    }

    fn plan_reply(&mut self, body: &[u8]) -> Value {
        let body: Value = serde_json::from_slice(body).unwrap();
        let id = body["request_id"].as_str().unwrap();
        let at: usize = id.strip_prefix("step-").unwrap().parse().unwrap();
        let steps = self.plans.last().unwrap()["steps"].as_array().unwrap();
        let first = self
            .plans
            .iter()
            .rev()
            .skip(1)
            .map(|plan| plan["steps"].as_array().unwrap().len());
        let own = at - first.sum::<usize>();
        assert!(own < steps.len(), "a step nobody handed in");
        let status = self.decisions.get(at).copied().unwrap_or("completed");
        if status == "pending" {
            return json!({"status": "pending", "message": "agent plan has no settled result"});
        }
        json!({"status": "ok", "data": {"schema": "elastos.agent-plan.result/v1", "status": status}})
    }

    fn journal(&self) -> Journal {
        decode_journal(self.stored.as_ref().expect("a stored journal"))
            .unwrap()
            .0
    }

    /// The conversation as it is stored, without the head.
    fn told(&self) -> Vec<(Role, String)> {
        let events = self.journal().events.into_iter().skip(1);
        events.map(|node| (node.role, node.text)).collect()
    }

    fn last_text(&self) -> String {
        page_text(self.pages.last().unwrap())
    }
}

fn page_text(page: &[Line]) -> String {
    let lines = page.iter().map(|line| match line {
        Line::State(state, meaning) => format!("[{state}: {meaning}]"),
        Line::Text(text) => text.clone(),
        Line::Again => "<again>".to_string(),
    });
    lines.collect::<Vec<_>>().join("\n")
}

impl ResourceBus for TestHome {
    fn request_grant(
        &mut self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> Result<String, BusFailure> {
        assert!(!reason.is_empty());
        if let Some(grant) = self.rights.held(resource, action) {
            return Ok(grant.to_string());
        }
        self.asked.push((resource.to_string(), action.to_string()));
        if self.refuse.iter().any(|refused| resource.contains(refused)) {
            return Err(BusFailure::Denied);
        }
        let grant = format!("grant-{}", self.asked.len());
        self.rights.hold(resource, action, &grant);
        Ok(grant)
    }

    fn invoke(
        &mut self,
        resource: &str,
        operation: &str,
        body: &[u8],
        grant: &str,
    ) -> Result<Vec<u8>, BusFailure> {
        let action = match operation {
            "write" | "submit_agent_plan" => "write",
            "runs_create" => "execute",
            _ => "read",
        };
        assert_eq!(
            self.rights.held(resource, action),
            Some(grant),
            "{resource} {operation}"
        );
        self.invoked
            .push((resource.to_string(), operation.to_string()));
        let reply = match operation {
            "write" => {
                let reply = self.write(body);
                if std::mem::take(&mut self.lose_write_reply) {
                    return Err(BusFailure::Other);
                }
                reply
            }
            "read" => match &self.stored {
                Some(bytes) => json!({"status": "ok", "data": {
                    "content": {"b64": encode_base64(bytes)},
                    "revision": format!("r{}", self.revision)}}),
                None => json!({"status": "error", "code": "not_found"}),
            },
            "submit_agent_plan" => {
                if self.waits_taken > 0 {
                    self.waits_taken -= 1;
                    return Err(BusFailure::Other);
                }
                self.plan_reply(body)
            }
            "offers_list" => {
                let offers: Vec<_> = self.offers.iter().map(|id| json!({"id": id})).collect();
                json!({"status": "ok", "data": {"offers": offers}})
            }
            "runs_create" if self.model_fault.is_some() => {
                let why = self.model_fault.unwrap_or_default().to_string();
                return Err(BusFailure::DeniedMessage(why));
            }
            "runs_create" => {
                let body: Value = serde_json::from_slice(body).unwrap();
                self.prompts
                    .push(body["input"]["prompt"].as_str().unwrap().to_string());
                json!({"status": "ok", "data": {"run_id": RUN, "offer_id": body["offer_id"],
                    "status": "completed", "terminal": {"status": "completed",
                        "output": {"text": self.answer}}}})
            }
            other => panic!("{other} is not a call of this program"),
        };
        Ok(serde_json::to_vec(&reply).unwrap())
    }
}

impl Home for TestHome {
    fn show(&mut self, page: &[Line]) {
        self.pages.push(page.to_vec());
    }

    fn read_text(&mut self, resource: &str, grant: &str, max: usize) -> FileText {
        assert_eq!(resource, "localhost://UsersAI/self/Documents/task.txt");
        assert_eq!(self.rights.held(resource, "read"), Some(grant));
        assert_eq!(max, TASK_CAP);
        if let Some(why) = self.task_fault {
            return FileText::Failed(why.to_string());
        }
        self.task.clone().map_or(FileText::Missing, FileText::Text)
    }

    fn submit(&mut self, body: &[u8], grant: &str) -> Result<Vec<u8>, String> {
        assert_eq!(self.rights.held(PLANS, "write"), Some(grant));
        let plan: Value = serde_json::from_slice(body).unwrap();
        let steps = plan["steps"].as_array().unwrap().clone();
        for step in &steps {
            // Home shows a step whole or refuses it.
            assert!(
                step.to_string().len() <= 704,
                "{} bytes",
                step.to_string().len()
            );
        }
        if self.one_step && steps.len() != 1 {
            return Err("agent plan must carry exactly one step".into());
        }
        let before: usize = self
            .plans
            .iter()
            .map(|plan| plan["steps"].as_array().unwrap().len())
            .sum();
        self.plans.push(plan);
        let ids: Vec<_> = (before..before + steps.len())
            .map(|at| format!("step-{at}"))
            .collect();
        let data = if steps.len() == 1 {
            json!({"status": "pending", "request_id": ids[0], "request": steps[0]})
        } else {
            json!({"status": "pending", "plan_id": ids[0], "request_ids": ids, "steps": steps})
        };
        Ok(serde_json::to_vec(&json!({"status": "ok", "data": data})).unwrap())
    }

    fn pause(&mut self) {
        self.pauses += 1;
    }
}

/// One start of the agent, up to the screen that stays.
fn run(home: &mut TestHome) -> Option<Agent> {
    let (agent, page) = match begin(home) {
        Ok(mut agent) => {
            let page = agent.work(home);
            (Some(agent), page)
        }
        Err(page) => (None, page),
    };
    home.show(&page);
    agent
}

fn asks(home: &TestHome) -> Vec<(&str, &str)> {
    let pairs = home.asked.iter();
    pairs
        .map(|(resource, action)| (resource.as_str(), action.as_str()))
        .collect()
}

const NOTES: &str = "localhost://UsersAI/self/.AppData/Agents/agent-host/tasks/main/journal";
const TASK_FILE: &str = "localhost://UsersAI/self/Documents/task.txt";

#[test]
fn a_task_becomes_one_approved_document_on_a_home_that_takes_one_step() {
    let mut home = TestHome::new("Write a packing list for Lisbon into packing.md.", true);
    run(&mut home).unwrap();
    let runs = format!(
        "localhost://model/offers/sha256/{}/runs",
        hex_digest(&sha256(MODEL_OFFER.as_bytes()))
    );
    assert_eq!(
        asks(&home),
        [
            (NOTES, "write"),
            (NOTES, "read"),
            ("localhost://inspect/submit_agent_plan", "write"),
            (TASK_FILE, "read"),
            ("localhost://model/offers", "read"),
            (runs.as_str(), "execute"),
        ]
    );
    let bytes = "Socks, soap and a map.".as_bytes();
    assert_eq!(
        home.plans,
        [
            json!({"steps": [{"scheme": "localhost", "operation": "write", "request": {
            "path": "localhost://UsersAI/self/Documents/packing.md", "content": bytes}}]})
        ]
    );
    assert!(
        home.prompts[0].ends_with("The task:\nWrite a packing list for Lisbon into packing.md.")
    );
    let last = home.last_text();
    assert!(last.starts_with("[Done: the document is there]"), "{last}");
    assert!(
        last.contains("packing.md is written") && last.ends_with("<again>"),
        "{last}"
    );
    // The agent itself writes nothing but its own notes.
    let writes = home
        .invoked
        .iter()
        .filter(|(_, operation)| operation == "write");
    assert!(writes.into_iter().all(|(resource, _)| resource == NOTES));
    let told = home.told();
    assert_eq!(
        told[0],
        (
            Role::User,
            "Write a packing list for Lisbon into packing.md.".into()
        )
    );
    assert_eq!(told[1], (Role::Assistant, "Socks, soap and a map.".into()));
    assert_eq!(told[2].0, Role::ToolResult);
}

#[test]
fn a_home_that_takes_several_steps_asks_the_model_itself() {
    let mut home = TestHome::new("Write a packing list for Lisbon.", false);
    run(&mut home).unwrap();
    let asked: Vec<_> = asks(&home)
        .into_iter()
        .map(|(resource, _)| resource)
        .collect();
    assert_eq!(
        asked,
        [NOTES, NOTES, PLANS, TASK_FILE],
        "no right for a model is needed"
    );
    let steps = home.plans[0]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(
        (&steps[0]["scheme"], &steps[0]["operation"]),
        (&json!("model"), &json!("ask"))
    );
    let question = steps[0]["request"]["question"].as_str().unwrap();
    assert!(
        question.ends_with("The task:\nWrite a packing list for Lisbon."),
        "{question}"
    );
    assert_eq!(steps[0]["request"].get("from_steps"), None);
    assert_eq!(
        steps[1]["request"],
        json!({
        "path": "localhost://UsersAI/self/Documents/answer.md", "content": {"from_step": 1}})
    );
    assert!(home.prompts.is_empty());
    assert!(home.last_text().contains("answer.md is written"));
}

#[test]
fn the_plan_keeps_report_names_in_the_question_and_writes_a_separate_draft() {
    for (request, name) in [
        ("Write a summary of sales.md.", "answer.md"),
        ("Summarize sales.md", "answer.md"),
        ("Write a summary of answer.md.", "summary.md"),
        (
            "Write a summary of the reports in sales.md and costs.txt",
            "answer.md",
        ),
        (
            "Compare sales.md to costs.txt and save the result to q4.md",
            "q4.md",
        ),
    ] {
        let mut home = TestHome::new(request, false);
        run(&mut home).unwrap();
        let steps = &home.plans[0]["steps"];
        let question = steps[0]["request"]["question"].as_str().unwrap();
        assert!(question.ends_with(request));
        assert_eq!(steps[1]["request"]["path"], format!("{DOCUMENTS}{name}"));
    }
}

#[test]
fn a_long_task_is_read_by_a_step_of_its_own() {
    let task = format!(
        "{} Save it as notes.txt.",
        "Tell me about the river. ".repeat(60)
    );
    let mut home = TestHome::new(&task, false);
    run(&mut home).unwrap();
    let steps = home.plans[0]["steps"].as_array().unwrap();
    assert_eq!(
        steps[0],
        json!({"scheme": "localhost", "operation": "read",
        "request": {"path": TASK_FILE}})
    );
    assert_eq!(steps[1]["request"]["from_steps"], json!([1]));
    let bound = &steps[1]["request"]["task_sha256"];
    assert_eq!(bound, &json!(hex_digest(&sha256(task.as_bytes()))));
    let changed = task.replace("notes.txt", "two.md");
    assert_ne!(bound, &json!(hex_digest(&sha256(changed.as_bytes()))));
    assert_eq!(
        steps[2]["request"],
        json!({
        "path": "localhost://UsersAI/self/Documents/notes.txt", "content": {"from_step": 2}})
    );
    assert_eq!(steps.len(), 3);
}

#[test]
fn the_screen_and_the_notes_say_how_a_plan_ended() {
    for (outcome, says, not_written) in [
        ("completed", "is written", false),
        ("denied", "You said no", true),
        ("expired", "Nobody answered", true),
        ("instance ended", "ended my plan before it ran", true),
        ("not_sent", "ended my plan before it ran", true),
        ("failed", "did not work", true),
        ("unknown", "could not say whether", false),
        ("unresolved", "could not say whether", false),
    ] {
        let mut home = TestHome::new("Write to Ana in letter.txt", true);
        home.decisions = vec![outcome];
        run(&mut home).unwrap();
        let last = home.last_text();
        assert!(last.contains(says), "{outcome}: {last}");
        assert_eq!(
            last.contains("was not written"),
            not_written,
            "{outcome}: {last}"
        );
        assert_eq!(
            last.contains("[Done"),
            outcome == "completed",
            "{outcome}: {last}"
        );
        let noted = home.told().pop().unwrap();
        assert_eq!(noted.0, Role::ToolResult);
        assert!(noted.1.contains(says), "{outcome}: {}", noted.1);
    }
}

#[test]
fn a_plan_ends_with_its_first_step_that_did_not_work() {
    let mut home = TestHome::new("Write to Ana", false);
    home.decisions = vec!["denied", "not_sent"];
    run(&mut home).unwrap();
    assert!(home.last_text().contains("You said no"));
    let mut home = TestHome::new("Write to Ana", false);
    home.decisions = vec!["completed", "failed"];
    run(&mut home).unwrap();
    assert!(home.last_text().contains("did not work"));
}

#[test]
fn an_owner_who_does_not_answer_is_waited_for_and_then_told() {
    let mut home = TestHome::new("Write to Ana", true);
    home.decisions = vec!["pending"];
    run(&mut home).unwrap();
    let waits = home
        .invoked
        .iter()
        .filter(|(_, operation)| operation == "submit_agent_plan");
    assert_eq!(waits.count(), 2 * PLAN_DECISION_PARKS);
    assert!(home.last_text().contains("Nobody answered"));

    // Two other agents wait already. This one tries again until there is room.
    let mut home = TestHome::new("Write to Ana", true);
    home.waits_taken = 3;
    run(&mut home).unwrap();
    assert_eq!(home.pauses, 3);
    assert!(home.last_text().contains("is written"));
    let mut home = TestHome::new("Write to Ana", true);
    home.waits_taken = usize::MAX;
    run(&mut home).unwrap();
    assert_eq!(home.pauses, WAIT_AGAIN);
    assert!(home.last_text().contains("could not say whether"));
}

#[test]
fn nothing_goes_on_without_a_right_that_the_owner_refused() {
    // No notes: no other question, no call, and no button that would do nothing.
    let mut home = TestHome::new("Write to Ana", true);
    home.refuse = vec![".AppData"];
    assert!(run(&mut home).is_none());
    assert_eq!(asks(&home), [(NOTES, "write"), (NOTES, "read")]);
    assert!(home.invoked.is_empty() && home.stored.is_none());
    assert!(!home.last_text().contains("<again>"));

    for (refused, says) in [
        ("submit_agent_plan", "show you a plan"),
        ("task.txt", "read my task"),
        ("model/offers", "right to ask the AI model"),
    ] {
        let mut home = TestHome::new("Write to Ana", true);
        home.refuse = vec![refused];
        run(&mut home).unwrap();
        assert!(home.asked.last().unwrap().0.contains(refused));
        assert!(
            home.plans.is_empty() && home.prompts.is_empty(),
            "{refused}"
        );
        let last = home.last_text();
        assert!(
            last.contains(says) && last.contains("<again>"),
            "{refused}: {last}"
        );
    }
}

#[test]
fn an_agent_without_a_task_or_without_a_model_says_what_to_do() {
    for task in [None, Some(" \n ".to_string())] {
        let mut home = TestHome::new("", true);
        home.task = task;
        run(&mut home).unwrap();
        assert!(home.last_text().contains("I have no task yet"));
        assert!(home.plans.is_empty());
        assert!(home.told().is_empty(), "nothing to note");
    }
    let mut home = TestHome::new("Write to Ana", true);
    home.task_fault = Some("Unlock Home to use these files.");
    run(&mut home).unwrap();
    assert!(home
        .last_text()
        .contains("I could not read my task: Unlock Home"));
    let mut home = TestHome::new("Write to Ana", true);
    home.offers.clear();
    run(&mut home).unwrap();
    assert!(home
        .last_text()
        .contains("Connect OpenRouter in System under Models"));
    assert!(home.plans.is_empty());
}

#[test]
fn a_model_that_does_not_run_is_told_in_words_and_no_plan_is_handed_in() {
    for (fault, says) in [
        (
            "model_budget_exceeded: run needs 40 tokens; 3 of 9 held",
            "used up my share of the AI model",
        ),
        (
            "The owner has not allowed this model.",
            "The owner has not allowed this model.",
        ),
        (
            "An agent's hosted run needs its stored owner to be an admin with a current approval of this offer.",
            "you have not allowed it for this. Look in System under Models",
        ),
    ] {
        let mut home = TestHome::new("Write to Ana", true);
        home.model_fault = Some(fault);
        run(&mut home).unwrap();
        assert!(home.last_text().contains(says), "{}", home.last_text());
        assert!(home.plans.is_empty());
        assert_eq!(home.told().last().unwrap().1, "The model gave no answer.");
    }
}

#[test]
fn a_second_task_in_the_same_run_asks_for_no_right_again_and_knows_the_first() {
    let mut home = TestHome::new("Write a packing list into packing.md", true);
    let mut agent = run(&mut home).unwrap();
    let asked = home.asked.len();
    home.task = Some("Make packing.md shorter".into());
    home.answer = "Socks.".into();
    let page = agent.work(&mut home);
    assert_eq!(home.asked.len(), asked);
    assert_eq!(home.plans.len(), 2);
    assert!(page_text(&page).contains("packing.md is written"));
    let prompt = &home.prompts[1];
    assert!(
        prompt.contains(
            "Person: Write a packing list into packing.md\nYou: Socks, soap and a map.\n"
        ),
        "{prompt}"
    );
    assert!(prompt.ends_with("The task:\nMake packing.md shorter"));
}

#[test]
fn a_new_start_reads_the_notes_of_the_last_one() {
    let mut home = TestHome::new("Write a packing list into packing.md", true);
    run(&mut home).unwrap();
    home.rights = Rights::default();
    home.task = Some("Now in French".into());
    run(&mut home).unwrap();
    assert!(home.prompts[1].contains("You: Socks, soap and a map."));
    assert_eq!(
        home.told()
            .iter()
            .filter(|(role, _)| *role == Role::User)
            .count(),
        2
    );
}

#[test]
fn a_run_that_was_cut_off_is_noted_by_the_next_one() {
    let mut home = TestHome::new("Write to Ana", true);
    let mut agent = begin(&mut home).ok().unwrap();
    admit_user(&mut agent.journal, "Write to Ana");
    admit_assistant(&mut agent.journal, "Dear Ana");
    assert!(agent.store(&mut home));
    drop(agent);
    home.rights = Rights::default();
    run(&mut home).unwrap();
    let prompt = &home.prompts[0];
    assert!(
        prompt.contains(&format!("You: Dear Ana\nHome: {LOST}\n")),
        "{prompt}"
    );
}

#[test]
fn notes_of_an_older_kind_stay_as_they_are_and_the_owner_reads_why() {
    let mut home = TestHome::new("Write to Ana", true);
    let mut old = JOURNAL_MAGIC.to_vec();
    old.extend_from_slice(&1u16.to_le_bytes());
    old.extend_from_slice(&[0; 90]);
    home.stored = Some(old.clone());
    home.revision = 4;
    assert!(run(&mut home).is_none());
    assert!(home
        .last_text()
        .contains("journal format 1 not supported; start a new task"));
    assert_eq!((home.stored.unwrap(), home.revision), (old, 4));
    assert_eq!(
        home.asked.len(),
        2,
        "it stops before it asks to hand in a plan"
    );
}

#[test]
fn a_lost_answer_to_a_write_is_looked_up_and_not_written_twice() {
    let mut home = TestHome::new("Write to Ana", true);
    let mut agent = begin(&mut home).ok().unwrap();
    home.lose_write_reply = true;
    let writes = |home: &TestHome| home.invoked.iter().filter(|(_, op)| op == "write").count();
    let before = writes(&home);
    assert!(agent.store(&mut home));
    assert_eq!(writes(&home), before + 1);
    assert!(
        agent.store(&mut home),
        "the next write names the revision that was found"
    );
}

#[test]
fn a_plan_is_not_shown_as_waiting_when_the_notes_were_not_stored() {
    for one_step in [false, true] {
        let mut home = TestHome::new("Write to Ana", one_step);
        let mut agent = begin(&mut home).ok().unwrap();
        home.revision += 1; // Somebody else wrote the notes.
        let page = page_text(&agent.work(&mut home));
        assert!(page.contains("My notes could not be stored"), "{page}");
        assert!(home.plans.is_empty() && home.prompts.is_empty());
        assert!(!home
            .invoked
            .iter()
            .any(|(_, operation)| operation == "submit_agent_plan"));
        let retry = page_text(&agent.work(&mut home));
        assert!(retry.contains("is written"), "{retry}");
        assert_eq!(home.plans.len(), 1);
        assert_eq!(home.prompts.len(), usize::from(one_step));
        let told = home.told();
        let tasks = told.iter().filter(|(role, _)| *role == Role::User);
        assert_eq!(tasks.count(), 1);
    }
}

#[test]
fn a_one_step_plan_waits_for_the_answer_to_be_stored() {
    let mut home = TestHome::new("Write to Ana", true);
    let mut agent = begin(&mut home).ok().unwrap();
    home.conflict_after_answer = true;
    let page = page_text(&agent.work(&mut home));
    assert_eq!(home.prompts.len(), 1);
    assert!(page.contains("My notes could not be stored"), "{page}");
    assert!(home.plans.is_empty());
    assert_eq!(home.told(), [(Role::User, "Write to Ana".into())]);

    home.answer = "Dear Ana".into();
    let retry = page_text(&agent.work(&mut home));
    assert!(retry.contains("is written"), "{retry}");
    assert_eq!(home.prompts.len(), 2);
    assert!(home.prompts[1].contains(LOST));
    assert_eq!(home.plans.len(), 1);
    assert_eq!(
        home.plans[0]["steps"][0]["request"]["content"],
        json!(b"Dear Ana")
    );
}

#[test]
fn a_document_gets_the_name_that_the_task_gives() {
    for (task, name) in [
        ("Write it into letter.md.", "letter.md"),
        ("Save as „Liste-2.TXT“, please", "Liste-2.TXT"),
        ("Read task.txt and write plan.txt", "plan.txt"),
        ("Übersicht in übersicht.md", "übersicht.md"),
        ("Write ../../secret.md", "secret.md"),
        ("Write .md", "answer.md"),
        ("Write notes.pdf", "answer.md"),
        ("What is 3.14?", "answer.md"),
        (
            "Summarise the two-turn conversation in your journal",
            "session-summary.txt",
        ),
        (
            "List the three questions a booking needs",
            "booking-questions.txt",
        ),
        (
            "Summarize q4-sales.txt and q4-costs.txt into summary.md",
            "summary.md",
        ),
        ("Summarize q4-sales.txt and q4-costs.txt", "answer.md"),
        ("Compare sales.md to costs.md", "answer.md"),
        (
            "Summarize the reports in sales.md and costs.md",
            "answer.md",
        ),
        ("Summarize sales.md", "answer.md"),
        ("Write summary.md from sales.md and costs.md", "summary.md"),
        (
            "Read sales.md and costs.md. Save as q4-sales.md",
            "q4-sales.md",
        ),
        ("Read sales.md and costs.md. Save as sales.md", "answer.md"),
        ("Read answer.md and costs.md", "summary.md"),
        ("Read answer.md and summary.md", "answer-2.md"),
        ("Read sales.md and save as SALES.md", "answer.md"),
    ] {
        assert_eq!(document_name(task), name, "{task}");
        assert!(document_in_own_root(&format!("{DOCUMENTS}{name}")));
    }
    let long = format!("{}.md", "a".repeat(80));
    assert_eq!(document_name(&long), "answer.md");
}

#[test]
fn an_answer_that_is_too_long_for_a_one_step_plan_is_cut_after_a_word_and_noted() {
    let mut home = TestHome::new("Write to Ana", true);
    home.answer = "Dear Ana, 'tis a long letter. "
        .repeat(40)
        .trim()
        .to_string();
    run(&mut home).unwrap();
    let content: Vec<u8> =
        serde_json::from_value(home.plans[0]["steps"][0]["request"]["content"].clone()).unwrap();
    let written = String::from_utf8(content).unwrap();
    let start = written.strip_suffix('…').expect("a mark");
    assert!(
        home.answer.starts_with(start) && home.answer[start.len()..].starts_with(' '),
        "{start}"
    );
    assert!(start.len() > 100, "{start}");
    let told = home.told();
    assert_eq!(told[1].1, home.answer, "the notes have all of it");
    assert!(told[2].1.contains("Only the beginning"));
    let limit = short_document(&format!("{DOCUMENTS}answer.md"));
    assert!((100..200).contains(&limit), "{limit}");
    assert!(home.prompts[0].contains(&format!("at most {limit} characters")));
}

#[test]
fn many_tasks_leave_the_notes_small_and_readable() {
    let mut home = TestHome::new("start", false);
    let mut agent = run(&mut home).unwrap();
    for number in 0..400 {
        home.task = Some(format!("Task {number}: {}", "about a river. ".repeat(30)));
        agent.work(&mut home);
        let size = home.stored.as_ref().unwrap().len();
        assert!(size < 2 * TIDY_AT, "{number}: {size}");
        assert!(home.last_text().contains("is written") || home.pages.len() > 1);
    }
    let told = home.told();
    let list = &told
        .iter()
        .find(|(_, text)| text.starts_with(RECAP_HEAD))
        .unwrap()
        .1;
    assert!(list.len() <= RECAP_CAP);
    let numbers: Vec<usize> = list
        .lines()
        .filter_map(|line| {
            line.strip_prefix("- Task ")?
                .split(':')
                .next()?
                .parse()
                .ok()
        })
        .collect();
    assert!(
        numbers.len() > 5 && numbers.windows(2).all(|pair| pair[0] + 1 == pair[1]),
        "{numbers:?}"
    );
    assert!(told.last().unwrap().1.contains("is written"));
    assert!(home.journal().steps.len() < 10);
}

#[test]
fn a_path_in_an_old_task_does_not_stop_the_notes_from_being_shortened() {
    let mut journal = empty_journal();
    admit_system(&mut journal, SYSTEM_HEAD, true);
    for text in [
        "/etc/passwd",
        "a \\ b",
        "x /../ y",
        SYSTEM_HEAD,
        "Write to Ana",
    ] {
        admit_user(&mut journal, text);
        admit_assistant(&mut journal, &"long ".repeat(50));
    }
    let list = recap(&journal);
    assert_eq!(list.lines().last(), Some("- Write to Ana"));
    assert!(!host_path(&list) && !list.contains(SYSTEM_HEAD), "{list}");
    assert!(compact(&mut journal, &list));
}

#[test]
fn a_question_is_asked_again_until_it_is_answered_or_eight_times() {
    let mut left = 3;
    let answer = patient(|| {
        left -= 1;
        if left == 0 {
            Ok("g".into())
        } else {
            Err(BusFailure::Other)
        }
    });
    assert_eq!((answer, left), (Ok("g".into()), 0));
    let mut asked = 0;
    let answer = patient(|| {
        asked += 1;
        Err(BusFailure::Other)
    });
    assert_eq!(
        (answer, asked),
        (Err(BusFailure::DeniedMessage(NOBODY_ANSWERED.into())), 8)
    );
    let mut asked = 0;
    let answer = patient(|| {
        asked += 1;
        Err(BusFailure::Denied)
    });
    assert_eq!((answer, asked), (Err(BusFailure::Denied), 1));
}

#[test]
fn a_right_is_held_until_home_takes_it_back() {
    let mut rights = Rights::default();
    rights.hold("a", "read", "g1");
    rights.hold("a", "write", "g2");
    assert_eq!(
        (rights.held("a", "read"), rights.held("b", "read")),
        (Some("g1"), None)
    );
    rights.forget("g1");
    assert_eq!(
        (rights.held("a", "read"), rights.held("a", "write")),
        (None, Some("g2"))
    );
}

#[test]
fn base64_reads_back_as_the_same_bytes() {
    for bytes in [&b""[..], b"a", b"ab", b"abc", &[0, 255, 254, 1, 62, 63]] {
        assert_eq!(
            decode_standard_base64(&encode_base64(bytes)).unwrap(),
            bytes
        );
    }
    assert_eq!(encode_base64(b"EAHJ"), "RUFISg==");
}

#[test]
fn an_answer_about_another_plan_is_not_waited_for() {
    let plan = json!({"steps": [{"a": 1}]});
    let good = json!({"data": {"status": "pending", "request_id": "x", "request": {"a": 1}}});
    assert_eq!(step_ids(&good, &plan).unwrap(), ["x"]);
    for wrong in [
        json!({"data": {"status": "pending", "request_id": "x", "request": {"a": 2}}}),
        json!({"data": {"status": "denied", "request_id": "x", "request": {"a": 1}}}),
        json!({"data": {"status": "pending", "request": {"a": 1}}}),
        json!({"data": {"status": "pending", "request_ids": ["x", "y"]}}),
        json!({}),
    ] {
        assert!(step_ids(&wrong, &plan).is_err(), "{wrong}");
    }
}
