//! What the agent does for its owner, from the task to the written document.
//!
//! The owner writes a task into the agent's own `Documents/task.txt` and starts
//! the agent. The agent asks for each right that it needs, reads the task,
//! hands in one plan, waits for the owner's decision and says how it ended. It
//! keeps a journal, so a later task can say "make it shorter". It writes no
//! document itself: a document comes only from a plan that the owner approved.
//!
//! Everything goes through [`Home`]. This file has no binding to the interface,
//! so its tests run on any computer; `bus.rs` joins it to Home.

use super::*;

/// The folder that the owner and the agent share.
pub(crate) const DOCUMENTS: &str = "localhost://UsersAI/self/Documents/";
/// Where the owner writes the task. Home lets no other page of the owner's
/// write into the agent's folder, and the agent may read nothing else there.
const TASK: &str = "task.txt";
/// The most bytes that Home takes for a task.
pub(crate) const TASK_CAP: usize = 16 * 1024;
pub(crate) const PLANS: &str = "localhost://inspect/submit_agent_plan";
/// The one journal of this agent. It is a conversation, not one task's record.
const JOURNAL_TASK: &str = "main";
/// Earlier lines that go to the model with a new task, and how long each is.
const TAIL_LINES: usize = 4;
const TAIL_LINE_CHARS: usize = 600;
/// A journal longer than this is shortened before the next task.
const TIDY_AT: usize = 48 * 1024;
const RECAP_CAP: usize = 2000;
const RECAP_HEAD: &str = "Earlier tasks, oldest first:";

const INSTRUCTIONS: &str = "You write one document for the person you work for. Answer with the \
     finished text of that document and nothing else, in the language of the task.";
/// For a task that is too long for one step of a plan: Home reads it there.
const LONG_TASK: &str = "Text 1 is the task of the person you work for. Do it. Answer with the \
     finished text of one document and nothing else, in the language of the task.";
const LOST: &str = "The run ended before Home said whether this was written.";
const NOBODY_ANSWERED: &str = "nobody answered in Inbox";
/// How often a wait that Home could not take is tried again.
const WAIT_AGAIN: usize = 60;

/// What the agent's screen says. `bus.rs` turns it into blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// One word for the state, and what that means.
    State(&'static str, &'static str),
    Text(String),
    /// The person can start the next task.
    Again,
}

/// The answer to a read of one text file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileText {
    Text(String),
    Missing,
    Failed(String),
}

/// What Home does for this program, beside the calls of the journal.
pub(crate) trait Home: ResourceBus {
    /// Show the whole screen. A screen that Home refuses changes nothing else.
    fn show(&mut self, page: &[Line]);

    fn read_text(&mut self, resource: &str, grant: &str, max: usize) -> FileText;

    /// Hand in a plan. A refusal comes back in Home's own words.
    fn submit(&mut self, body: &[u8], grant: &str) -> Result<Vec<u8>, String>;

    /// A few seconds, before the same question again.
    fn pause(&mut self);
}

/// Asks the owner for one right. Home waits half a minute for the answer, and
/// a new question then stands in for the old one, for about four minutes.
pub(crate) fn patient(
    mut once: impl FnMut() -> Result<String, BusFailure>,
) -> Result<String, BusFailure> {
    for _ in 0..8 {
        match once() {
            Err(BusFailure::Other) => {}
            answer => return answer,
        }
    }
    Err(BusFailure::DeniedMessage(NOBODY_ANSWERED.into()))
}

/// The rights that this run holds, so that it asks its owner once for each.
#[derive(Default)]
pub(crate) struct Rights(Vec<(String, String, String)>);

impl Rights {
    pub(crate) fn held(&self, resource: &str, action: &str) -> Option<&str> {
        let same = |right: &&(String, String, String)| right.0 == resource && right.1 == action;
        self.0.iter().find(same).map(|right| right.2.as_str())
    }

    pub(crate) fn hold(&mut self, resource: &str, action: &str, grant: &str) {
        self.0.push((resource.into(), action.into(), grant.into()));
    }

    /// Home took this right back, or refused a call that used it.
    pub(crate) fn forget(&mut self, grant: &str) {
        self.0.retain(|right| right.2 != grant);
    }
}

/// Base64 for the one reply that the journal reads as JSON.
pub(crate) fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut bits = [0u8; 4];
        bits[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(bits);
        for (place, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            let letter = ALPHABET[(bits >> shift & 63) as usize];
            out.push(if place > chunk.len() {
                '='
            } else {
                letter.into()
            });
        }
    }
    out
}

/// The agent while it runs.
pub(crate) struct Agent {
    journal: Journal,
    cursor: JournalCursor,
    grants: JournalGrants,
}

/// Why a task ended here. The text is for the owner.
type Ended = Vec<Line>;

fn said(state: &'static str, meaning: &'static str, text: impl Into<String>) -> Ended {
    vec![Line::State(state, meaning), Line::Text(text.into())]
}

fn stopped_early(text: impl Into<String>) -> Ended {
    said("Not done", "nothing was written", text)
}

fn no_right(what: &str) -> Ended {
    stopped_early(format!(
        "I did not get the right to {what}. Nothing was written. Press the button, and I ask again."
    ))
}

/// Start: ask for the journal, then store or read it back. `Err` is a state in
/// which this agent can do no task, in the words that its owner reads.
pub(crate) fn begin(home: &mut impl Home) -> Result<Agent, Ended> {
    let mut journal = empty_journal();
    admit_system(&mut journal, SYSTEM_HEAD, true);
    let fault = |why: &str| {
        said(
            "Stopped",
            "a fault",
            format!("My notes did not open: {why}."),
        )
    };
    let mut cursor = journal_cursor("agent-host", JOURNAL_TASK).map_err(fault)?;
    home.show(&said(
        "Waiting for you",
        "a question in Inbox",
        "I would like to keep notes in my own folder, and to read them again. Please answer in Inbox.",
    ));
    let grants = request_journal_grants(home, &mut journal, &cursor);
    if grants.write.is_none() || grants.read.is_none() {
        let home_said = match grants.write_reason.or(grants.read_reason) {
            None | Some("grant denied") => String::new(),
            Some(why) => format!(" Home said: {why}."),
        };
        return Err(said(
            "Stopped",
            "a right is missing",
            format!(
                "Without my notes I start no task.{home_said} Stop me and start me again if you change your mind."
            ),
        ));
    }
    let appended = append_activation_journal(home, &mut journal, &mut cursor, &grants);
    match appended {
        Ok(AppendOutcome::Written) => {}
        // The stored notes are of an older kind. They stay as they are, and
        // the owner reads why nothing goes on.
        Err(FORMAT_1_REASON) => {
            return Err(said(
                "Stopped",
                "older notes",
                format!("{FORMAT_1_REASON}."),
            ))
        }
        Err(why) => return Err(fault(why)),
        Ok(_) => return Err(fault("Home did not store them")),
    }
    let mut agent = Agent {
        journal,
        cursor,
        grants,
    };
    agent.close_open_task();
    Ok(agent)
}

impl Agent {
    /// Does the task that stands in the agent's folder now, and gives the
    /// screen that stays.
    pub(crate) fn work(&mut self, home: &mut impl Home) -> Vec<Line> {
        let mut page = self.task(home).unwrap_or_else(|ended| ended);
        page.push(Line::Again);
        page
    }

    fn task(&mut self, home: &mut impl Home) -> Result<Vec<Line>, Ended> {
        // Handing in a plan is the owner's first question: without it there is
        // nothing to read a task or to ask a model for.
        home.show(&said(
            "Waiting for you",
            "a question in Inbox",
            "I would like to show you my plans. Please answer in Inbox.",
        ));
        let submit = ask(
            home,
            PLANS,
            "write",
            "Show you a plan before anything is written",
        )
        .ok_or_else(|| no_right("show you a plan"))?;
        let source = read_task(home)?;
        let task = source.trim();
        let name = document_name(task);
        let path = format!("{DOCUMENTS}{name}");
        let storage_error = || stopped_early("My notes could not be stored.");
        if self.cursor.stale {
            self.journal = reopen_journal(home, &mut self.cursor, &self.grants)
                .map_err(|_| storage_error())?;
            self.close_open_task();
        }
        self.make_room();
        let tail = self.tail();
        admit_user(&mut self.journal, task);
        // Inbox can act as soon as it receives a plan.
        if !self.store(home) {
            return Err(storage_error());
        }
        let told = Line::Text(format!("My task: “{}”", start_of(task, 200)));
        let plan = plan_with_a_question(&source, &tail, &path);
        let (answer, plan) = match hand_in(home, &plan, &submit) {
            Err(why) if why.contains("exactly one step") => {
                // This Home takes one step for each plan, so the question to
                // the model is the agent's own.
                let text = self.ask_the_model(home, task, &tail, &path, &told)?;
                let part = whole_words(&cap_note_to_preview(&text, &path), &text);
                // The whole answer stays in the notes for the next task.
                admit_assistant(&mut self.journal, &text);
                if part != text {
                    admit_tool_result(&mut self.journal, "Only the beginning fits into the plan.");
                }
                let plan = serde_json::json!({
                    "steps": [document_plan_step(&path, part.as_bytes())]
                });
                validate_document_plan(&plan).map_err(|why| stopped_early(format!("{why}.")))?;
                if !self.store(home) {
                    return Err(storage_error());
                }
                (hand_in(home, &plan, &submit), plan)
            }
            answer => {
                admit_assistant(
                    &mut self.journal,
                    &format!("My plan: ask the model, then write {name}."),
                );
                (answer, plan)
            }
        };
        let ids = match answer.and_then(|answer| step_ids(&answer, &plan)) {
            Ok(ids) => ids,
            Err(why) => {
                self.close(home, "Home did not take the plan.");
                return Err(stopped_early(format!("Home did not take my plan: {why}")));
            }
        };
        home.show(&[
            Line::State("Waiting for you", "a plan in Inbox"),
            told.clone(),
            Line::Text(format!(
                "I would like to write {name}. Look at my plan in Inbox. I wait up to five minutes for your answer."
            )),
        ]);
        let outcome = decision(home, &submit, &ids);
        let (state, meaning, text) = outcome_words(&outcome, &name);
        self.close(home, &text);
        Ok(vec![Line::State(state, meaning), told, Line::Text(text)])
    }

    /// One turn with the model, through the agent's own rights.
    fn ask_the_model(
        &mut self,
        home: &mut impl Home,
        task: &str,
        tail: &str,
        path: &str,
        told: &Line,
    ) -> Result<String, Ended> {
        home.show(&[
            Line::State("Working", "with the AI model"),
            told.clone(),
            Line::Text("I ask the AI model. It may first need your answer in Inbox, and then a few minutes.".into()),
        ]);
        let fits = short_document(path);
        let limit = format!("Use at most {fits} characters.");
        let prompt = question(&format!("{INSTRUCTIONS} {limit}"), tail, task);
        // The turn runs on a copy, so that a failed one leaves nothing half told.
        let mut scratch = self.journal.clone();
        let answer = model_offers_open(home)
            .and_then(|runs| model_turn_after_offers(home, &mut scratch, &prompt, &runs));
        answer.map_err(|why| {
            self.close(home, "The model gave no answer.");
            stopped_early(match why.as_str() {
                "model offer unavailable" => "I need an AI model for this. Connect OpenRouter in System under Models, then press the button.".into(),
                "model wait limit reached" => "The AI model needed too long. Nothing was written. Press the button to try again.".into(),
                "model grant refused" => "I did not get the right to ask the AI model. Nothing was written.".into(),
                why if why.contains("current approval of this offer") => "OpenRouter is an outside service, and you have not allowed it for this. Look in System under Models and in Inbox, then press the button.".into(),
                why if why.starts_with("model_budget_exceeded") => "I have used up my share of the AI model. Make a new agent in System under Agents to go on.".into(),
                why => format!("The AI model gave no answer: {why}"),
            })
        })
    }

    /// The last lines before this task, for the model.
    fn tail(&self) -> String {
        let lines = self.journal.events.iter().filter(|node| {
            matches!(node.role, Role::User | Role::Assistant | Role::ToolResult)
                && !node.text.is_empty()
        });
        let lines: Vec<String> = lines
            .map(|node| {
                let who = match node.role {
                    Role::User => "Person",
                    Role::Assistant => "You",
                    _ => "Home",
                };
                format!("{who}: {}", start_of(&node.text, TAIL_LINE_CHARS))
            })
            .collect();
        lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
    }

    /// Notes how a task ended, and stores that.
    fn close(&mut self, home: &mut impl Home, how: &str) {
        admit_tool_result(&mut self.journal, how);
        self.store(home);
    }

    /// A task with no ending was cut off. The next one is told so.
    fn close_open_task(&mut self) {
        let last = self
            .journal
            .events
            .last()
            .map(|node| (node.role, &node.source));
        if matches!(
            last,
            Some((Role::User, NodeSource::Message)) | Some((Role::Assistant, _))
        ) {
            admit_tool_result(&mut self.journal, LOST);
        }
    }

    /// Stores the journal. An answer that got lost is looked up once.
    fn store(&mut self, home: &mut impl Home) -> bool {
        let grant = self.grants.write.as_ref();
        match append_journal(home, &mut self.journal, &mut self.cursor, grant) {
            AppendOutcome::Written => true,
            AppendOutcome::Unknown => {
                let read = self.grants.read.as_ref();
                resume_journal(home, &mut self.journal, &mut self.cursor, read)
                    == ResumeOutcome::Written
            }
            _ => false,
        }
    }

    /// Keeps the journal well inside its limit: settled records of its own
    /// writes go, and an old conversation becomes one list of the tasks.
    fn make_room(&mut self) {
        let settled = |step: &Step| step.kind == ProposalKind::JournalAppend && step.has_result;
        if self.journal.steps.iter().all(settled) {
            self.journal.steps.clear();
            self.journal.turns.clear();
            self.journal.markers.clear();
        }
        let long = |journal: &Journal| {
            encode_journal(journal, &[0; 32]).is_none_or(|bytes| bytes.len() > TIDY_AT)
        };
        if !long(&self.journal) {
            return;
        }
        let recap = recap(&self.journal);
        if !compact(&mut self.journal, &recap) || long(&self.journal) {
            self.journal.events.truncate(1);
            bump_epoch(&mut self.journal);
        }
    }
}

fn ask(home: &mut impl Home, resource: &str, action: &str, reason: &str) -> Option<String> {
    let grant = home.request_grant(resource, action, reason).ok()?;
    (!grant.is_empty()).then_some(grant)
}

fn read_task(home: &mut impl Home) -> Result<String, Ended> {
    let place = format!("{DOCUMENTS}{TASK}");
    let grant = ask(home, &place, "read", "Read the task that you wrote for me")
        .ok_or_else(|| no_right("read my task"))?;
    match home.read_text(&place, &grant, TASK_CAP) {
        FileText::Text(text) if !text.trim().is_empty() => Ok(text),
        FileText::Text(_) | FileText::Missing => Err(said(
            "No task",
            "nothing to do",
            "I have no task yet. Open “Task and documents” in System under Agents and write one for me. Then press the button.",
        )),
        FileText::Failed(why) => Err(stopped_early(format!("I could not read my task: {why}"))),
    }
}

/// Keep the names a task reads apart from its destination. Match whole
/// words in order so "sales.md" and "q4-sales.md" are different names.
fn document_name(task: &str) -> String {
    let outside = |c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | '_'));
    let words = task.split(outside).map(|word| word.trim_matches('.'));
    let mut inputs = Vec::new();
    let mut output = None;
    let mut previous = String::new();
    let mut before = String::new();
    let mut reading = false;
    for word in words.filter(|word| !word.is_empty()) {
        let lower = word.to_ascii_lowercase();
        reading |= previous == "summary" && lower == "of";
        reading |= matches!(
            lower.as_str(),
            "read" | "compare" | "from" | "summarize" | "summarise" | "review" | "using"
        );
        if (lower.ends_with(".md") || lower.ends_with(".txt"))
            && word.len() <= 64
            && !word.eq_ignore_ascii_case(TASK)
            && document_in_own_root(&format!("{DOCUMENTS}{word}"))
        {
            let destination = matches!(
                previous.as_str(),
                "into" | "as" | "write" | "save" | "edit" | "update"
            ) || (matches!(previous.as_str(), "to" | "in")
                && matches!(
                    before.as_str(),
                    "write" | "save" | "put" | "store" | "result" | "summary" | "it"
                ));
            if destination {
                output = Some(word);
            } else {
                inputs.push(word);
            }
        }
        before = previous;
        previous = lower;
    }
    // A request to revise a single named draft, such as "Make packing.md shorter".
    if !reading && output.is_none() && inputs.len() == 1 {
        return inputs[0].to_string();
    }
    let available = |name: &str| !inputs.iter().any(|input| input.eq_ignore_ascii_case(name));
    if let Some(name) = output.filter(|name| available(name)) {
        return name.to_string();
    }
    // Two tasks that agents of the first test Homes got have fixed names.
    let known = [
        ("Summarise the two-turn conversation", "session-summary.txt"),
        ("List the three questions", "booking-questions.txt"),
    ];
    for (start, name) in known {
        if task.starts_with(start) && available(name) {
            return name.to_string();
        }
    }
    for name in ["answer.md", "summary.md"] {
        if available(name) {
            return name.to_string();
        }
    }
    let mut n = 2;
    while !available(&format!("answer-{n}.md")) {
        n += 1;
    }
    format!("answer-{n}.md")
}

fn question(instructions: &str, tail: &str, task: &str) -> String {
    let before = if tail.is_empty() {
        String::new()
    } else {
        format!("\nWhat was said before:\n{tail}\n")
    };
    format!("{instructions}\n{before}\nThe task:\n{task}")
}

/// The plan in which Home puts the question to the model that the owner chose
/// and writes the answer. The question stands on the owner's card, so it has
/// to fit into one step. A longer task is read by a step of its own.
fn plan_with_a_question(source: &str, tail: &str, path: &str) -> serde_json::Value {
    let ask = |question: String, from: &[usize]| {
        let mut request = serde_json::json!({ "question": question });
        if !from.is_empty() {
            request["from_steps"] = serde_json::json!(from);
        }
        serde_json::json!({"scheme": "model", "operation": "ask", "request": request})
    };
    let write = |from: usize| {
        serde_json::json!({
            "scheme": "localhost",
            "operation": "write",
            "request": {"path": path, "content": {"from_step": from}},
        })
    };
    for tail in [tail, ""] {
        let step = ask(question(INSTRUCTIONS, tail, source.trim()), &[]);
        if step.to_string().len() <= SERVER_PREVIEW_LIMIT - PREVIEW_IDENTITY_ALLOWANCE {
            return serde_json::json!({"steps": [step, write(1)]});
        }
    }
    let read = serde_json::json!({
        "scheme": "localhost",
        "operation": "read",
        "request": {"path": format!("{DOCUMENTS}{TASK}")},
    });
    let mut step = ask(LONG_TASK.into(), &[1]);
    step["request"]["task_sha256"] = hex_digest(&sha256(source.as_bytes())).into();
    serde_json::json!({"steps": [read, step, write(2)]})
}

fn hand_in(
    home: &mut impl Home,
    plan: &serde_json::Value,
    grant: &str,
) -> Result<serde_json::Value, String> {
    let body = serde_json::to_vec(plan).map_err(|_| "the plan is not complete".to_string())?;
    let reply = home.submit(&body, grant)?;
    let reply: serde_json::Value =
        serde_json::from_slice(&reply).map_err(|_| "Home's answer is not readable".to_string())?;
    if reply["status"] == "ok" {
        return Ok(reply);
    }
    Err(reply["message"]
        .as_str()
        .unwrap_or("Home gave no reason")
        .to_string())
}

/// The ids under which Home keeps the steps of exactly this plan, in order.
fn step_ids(answer: &serde_json::Value, plan: &serde_json::Value) -> Result<Vec<String>, String> {
    let data = &answer["data"];
    let steps = plan["steps"].as_array().map_or(0, Vec::len);
    let ids: Vec<String> = match data["request_ids"].as_array() {
        Some(ids) => ids
            .iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect(),
        None if steps == 1 && data["request"] == plan["steps"][0] => data["request_id"]
            .as_str()
            .map(str::to_string)
            .into_iter()
            .collect(),
        None => Vec::new(),
    };
    if data["status"] != "pending" || ids.len() != steps || steps == 0 {
        return Err("Home's answer is not about the plan I handed in.".into());
    }
    Ok(ids)
}

/// How the plan ended: the state of the first step that did not work, or
/// `completed` when all did.
fn decision(home: &mut impl Home, grant: &str, ids: &[String]) -> String {
    for id in ids {
        let status = step_status(home, grant, id);
        if status != "completed" {
            return status;
        }
    }
    "completed".to_string()
}

fn step_status(home: &mut impl Home, grant: &str, id: &str) -> String {
    let mut waits = 0;
    for _ in 0..WAIT_AGAIN {
        match wait_for_plan_decision(home, grant, id) {
            Ok(value) => {
                let status = value["data"]["status"].as_str();
                return status.unwrap_or("unknown").to_string();
            }
            // One wait is as long as the owner has. A question to the model
            // comes on top of that, so a step is waited for a second time.
            Err("the plan decision expired") if waits == 1 => return "expired".to_string(),
            Err("the plan decision expired") => waits += 1,
            // Home holds two such waits at a time, and other agents can have them.
            Err(_) => home.pause(),
        }
    }
    "unknown".to_string()
}

fn outcome_words(outcome: &str, name: &str) -> (&'static str, &'static str, String) {
    let nothing = "nothing was written";
    match outcome {
        "completed" => (
            "Done",
            "the document is there",
            format!("{name} is written. Open “Task and documents” in System under Agents to read it."),
        ),
        "denied" => (
            "Not done",
            nothing,
            format!("You said no to my plan, so {name} was not written."),
        ),
        "expired" => (
            "Not done",
            nothing,
            format!("Nobody answered my plan in time, so {name} was not written."),
        ),
        // Home cannot always say whether a step that began also finished.
        "unknown" | "unresolved" => (
            "Unclear",
            "please look",
            format!("Home could not say whether {name} was written. Look under “Task and documents” in System before you give me this task again."),
        ),
        "failed" => (
            "Not done",
            "a step did not work",
            format!("A step of my plan did not work, so {name} was not written."),
        ),
        _ => (
            "Not done",
            nothing,
            format!("Home ended my plan before it ran ({outcome}), so {name} was not written."),
        ),
    }
}

/// The earlier tasks in one short list. It replaces a long conversation, so it
/// holds only lines that the journal takes as a summary.
fn recap(journal: &Journal) -> String {
    let mut lines: Vec<String> = Vec::new();
    for node in &journal.events {
        match node.source {
            NodeSource::CompactionCheckpoint => {
                let earlier = node.text.lines().filter(|line| line.starts_with("- "));
                lines.extend(earlier.map(str::to_string));
            }
            NodeSource::Message if node.role == Role::User => {
                let one = node.text.split_whitespace().collect::<Vec<_>>().join(" ");
                lines.push(format!("- {}", start_of(&one, 120)));
            }
            _ => {}
        }
    }
    lines.retain(|line| !host_path(line) && !line.contains(SYSTEM_HEAD));
    let mut kept = Vec::new();
    let mut room = RECAP_CAP - RECAP_HEAD.len();
    for line in lines.iter().rev() {
        let Some(left) = room.checked_sub(line.len() + 1) else {
            break;
        };
        room = left;
        kept.push(line.as_str());
    }
    kept.push(RECAP_HEAD);
    kept.reverse();
    kept.join("\n")
}

/// The first characters, with a mark when that is not all.
fn start_of(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// About how many characters fit into the one write of a plan. The step holds
/// each byte as a number of up to three figures and a comma.
fn short_document(path: &str) -> usize {
    let budget = SERVER_PREVIEW_LIMIT - PREVIEW_IDENTITY_ALLOWANCE;
    let empty = document_plan_step(path, b"").to_string().len();
    let fits = budget.saturating_sub(empty) / 4;
    fits - fits % 10
}

/// A text that had to be cut ends after a whole word, with a mark.
fn whole_words(cut: &str, whole: &str) -> String {
    if cut == whole {
        return cut.to_string();
    }
    // The mark takes three bytes, and each byte up to four places.
    let mut end = cut.len().saturating_sub(4);
    while !cut.is_char_boundary(end) {
        end -= 1;
    }
    let shorter = &cut[..end];
    let shorter = shorter
        .rsplit_once(char::is_whitespace)
        .map_or(shorter, |(start, _)| start);
    format!("{}…", shorter.trim_end())
}

#[cfg(test)]
mod tests;
