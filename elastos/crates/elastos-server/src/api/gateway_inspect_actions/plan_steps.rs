//! An agent's plan of more than one step.
//!
//! Each step keeps a record of its own: its own binding, its own single claim,
//! its own one-use grant and its own audit rows, all under the rules of a plan
//! with one step. This file knows how the steps belong together: which step
//! uses what an earlier one found, which model a question goes to, what the
//! card says, and what comes after a step has ended. Home does the steps one
//! after another, and none after one that did not work.
//!
//! What a step finds stays in the memory of this process until its plan ends.
//! It is written neither to the step's record nor to the audit.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::store::InspectActionRequestRecord;
use elastos_model_contract::{TEXT_INPUT_V1_SCHEMA, TEXT_INPUT_V2_SCHEMA};

#[path = "plan_files.rs"]
pub(super) mod plan_files;
pub(crate) use plan_files::{open_named_owner_file, PlanFile};

/// A question to a model. Only a step of a plan has this operation: Home turns
/// it into one run of the model that the owner chose, and waits for the answer.
pub(crate) const ASK_MODEL: &str = "ask";
const TEXT: &str = "text/plain";
/// The most text that one step hands to a later one, as much as a task has.
const MOST_FOUND_BYTES: usize = 16 * 1024;
/// How long an answer may be when the model lets the caller say so.
const MOST_ANSWER_TOKENS: u64 = 1024;

/// Where a step stands in its plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct PlanPart {
    /// The id of the plan's first step.
    pub(super) plan_id: String,
    /// 1 for the first step.
    pub(super) number: usize,
    pub(super) of: usize,
    /// When the agent handed the plan in, so that the newest one is known.
    pub(super) handed_in_ms: u64,
    /// An earlier step is being done. Home asks about this one after it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) waits: bool,
    /// When Home asked about this step again, after an earlier one had ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) asked_at: Option<u64>,
    /// The found texts that the card shows, by the step that found them. The
    /// owner approves these, so the step uses exactly these.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) shown: BTreeMap<usize, String>,
}

/// The model that a question goes to. Home fills it in when the plan arrives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct ChosenModel {
    pub(super) offer_id: String,
    pub(super) title: String,
    pub(super) operation: String,
    /// It runs at an outside service and not on a device of the owner.
    pub(super) outside: bool,
    /// Text of a file that this plan reads goes to this model outside this Home.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) leaves_home: bool,
    /// What the question counts for in what the agent may ask in all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) most_tokens: Option<u64>,
    messages: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u64>,
    /// What stood behind the offer when the owner was asked. The name can stay
    /// while another model takes its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) revision: Option<String>,
}

impl ChosenModel {
    pub(super) fn of_offer(offer: &Value) -> Option<Self> {
        let text = |name: &str| offer[name].as_str().map(str::to_string);
        let takes = |schema: &str| {
            let list = offer["input_schemas"].as_array();
            list.is_some_and(|list| list.iter().any(|one| one == schema))
        };
        Some(Self {
            offer_id: text("id")?,
            title: text("title")?,
            operation: text("operation")?,
            outside: offer["hosted"].is_object(),
            leaves_home: false,
            most_tokens: crate::resource_bridge::most_tokens_of_a_run(offer),
            messages: takes(TEXT_INPUT_V2_SCHEMA),
            max_output_tokens: offer["context"]["max_output_tokens"]
                .as_u64()
                .map(|most| most.min(MOST_ANSWER_TOKENS)),
            revision: text("revision"),
        })
    }

    /// The run that asks this model.
    fn run(&self, prompt: &str) -> Value {
        let mut input = if self.messages {
            json!({"schema": TEXT_INPUT_V2_SCHEMA,
                "messages": [{"role": "user", "content": prompt}]})
        } else {
            json!({"schema": TEXT_INPUT_V1_SCHEMA, "prompt": prompt})
        };
        if let Some(most) = self.max_output_tokens {
            input["max_output_tokens"] = json!(most);
        }
        json!({
            "scheme": "model",
            "operation": "runs_create",
            "revision": self.revision,
            "request": {
                "request_id": "",
                "offer_id": self.offer_id,
                "operation": self.operation,
                "input": input,
            },
        })
    }
}

/// [`pick_model`] for a plan of this agent, from Home's whole list. It carries
/// what stands behind the offer now, because the owner's yes is for that.
pub(crate) fn plan_model(
    listed: &Value,
    chosen: Option<&str>,
    data_dir: &Path,
    agent_id: &str,
) -> Result<Value, &'static str> {
    let mut offer = pick_model(&listed["offers"], chosen)?;
    let id = offer["id"].as_str().unwrap_or_default();
    // Home would end such a plan at the question, after the owner's passkey.
    if !crate::api::gateway::hosted_charge_still_approved(data_dir, agent_id, id) {
        return Err(say!("server.home_has_no_permission_from_you_for_the"));
    }
    offer["revision"] = listed["offer_revisions"][id].clone();
    Ok(offer)
}

/// The model Home asks for this person: the one they chose in Assistant, or,
/// when they never chose, the first one that runs on a device of theirs. That
/// is also the one Assistant uses then. `Err` says it in words for the owner.
fn pick_model(offers: &Value, chosen: Option<&str>) -> Result<Value, &'static str> {
    let speaks_text = |offer: &&Value| {
        let has = |list: &str| {
            let list = offer[list].as_array();
            list.is_some_and(|list| list.iter().any(|one| one == TEXT))
        };
        has("input_modalities") && has("output_modalities")
    };
    let mut offers = offers.as_array().into_iter().flatten().filter(speaks_text);
    match chosen {
        Some(id) => offers
            .find(|offer| offer["id"] == id)
            .ok_or(say!("server.the_model_you_chose_in_assistant_is_not_ready")),
        None => offers
            .find(|offer| !offer["hosted"].is_object())
            .ok_or(say!("server.there_is_no_model_yet_open_assistant_and")),
    }
    .cloned()
}

pub(super) fn asks_model(step: &Value) -> bool {
    step["scheme"] == "model" && step["operation"] == ASK_MODEL
}

/// Whether one of the plan's steps is a question to the owner's model.
pub(crate) fn plan_asks_model(plan: &Value) -> bool {
    let steps = plan["steps"].as_array();
    steps.is_some_and(|steps| steps.iter().any(asks_model))
}

/// The earlier steps that this one uses, by number.
fn uses(step: &Value) -> anyhow::Result<Vec<usize>> {
    let number = |value: &Value| {
        value
            .as_u64()
            .and_then(|number| usize::try_from(number).ok())
    };
    let wrong = || anyhow::anyhow!("an agent plan step names earlier steps by their number");
    let request = &step["request"];
    if asks_model(step) {
        let question = request["question"].as_str().map(str::trim);
        // A long task binds the first input to the exact file the agent read.
        let bound = request.get("task_sha256").is_some();
        if bound {
            let hash = request["task_sha256"].as_str().ok_or_else(wrong)?;
            let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
            if request["from_steps"] != json!([1]) || hash.len() != 64 || !hash.bytes().all(hex) {
                return Err(wrong());
            }
        }
        let known = |key: &String| {
            matches!(key.as_str(), "question" | "from_steps") || (bound && key == "task_sha256")
        };
        let fields = request.as_object();
        if question.is_none_or(str::is_empty)
            || fields.is_none_or(|fields| !fields.keys().all(known))
        {
            anyhow::bail!("a question to the model has a question and from_steps");
        }
        let from = match request.get("from_steps") {
            None => return Ok(Vec::new()),
            Some(from) => from.as_array().ok_or_else(wrong)?,
        };
        return from
            .iter()
            .map(|one| number(one).ok_or_else(wrong))
            .collect();
    }
    let content = &request["content"];
    if step["scheme"] == "localhost" && step["operation"] == "write" && content.is_object() {
        let from = number(&content["from_step"]).ok_or_else(wrong)?;
        if content != &json!({ "from_step": from }) {
            return Err(wrong());
        }
        return Ok(vec![from]);
    }
    Ok(Vec::new())
}

fn finds_text(step: &Value) -> bool {
    asks_model(step) || (step["scheme"] == "localhost" && step["operation"] == "read")
}

/// Refuses a plan whose steps do not fit together: a step can use only what an
/// earlier one finds, and an answer that no step uses is not asked for.
pub(super) fn check_links(steps: &[Value]) -> anyhow::Result<()> {
    let mut used = vec![false; steps.len()];
    for (at, step) in steps.iter().enumerate() {
        let bound = asks_model(step) && step["request"].get("task_sha256").is_some();
        for from in uses(step)? {
            let task = "localhost://UsersAI/self/Documents/task.txt";
            if from == 0
                || from > at
                || !finds_text(&steps[from - 1])
                || (bound && plan_files::path_of(&steps[from - 1]) != Some(task))
            {
                anyhow::bail!("an agent plan step uses only what an earlier step reads or asks");
            }
            used[from - 1] = true;
        }
    }
    let idle = |(step, used): (&Value, &bool)| asks_model(step) && !used;
    if steps.iter().zip(&used).any(idle) {
        anyhow::bail!("an agent plan asks the model only for a later step");
    }
    Ok(())
}

type Found = BTreeMap<usize, String>;

/// What the steps of a plan found, by plan and by step.
static FOUND: Mutex<BTreeMap<String, Found>> = Mutex::new(BTreeMap::new());

fn all_found() -> MutexGuard<'static, BTreeMap<String, Found>> {
    FOUND.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) fn found(plan_id: &str) -> Found {
    all_found().get(plan_id).cloned().unwrap_or_default()
}

pub(super) fn forget_found(plan_id: &str) {
    all_found().remove(plan_id);
}

/// The mark of a text that a card shows. For a plan with a file of the owner
/// it holds a key that only this process has.
fn text_hash(private: bool, text: &str) -> String {
    static KEY: std::sync::LazyLock<[u8; 32]> = std::sync::LazyLock::new(rand::random);
    let mut hash = Sha256::new();
    if private {
        hash.update(*KEY);
    }
    hash.update(text.as_bytes());
    hex::encode(hash.finalize())
}

/// Takes the text out of what a step of a plan got, and keeps it for the later
/// steps. The rest of the result goes on record. `false`: it is not text that a
/// later step can use.
pub(super) fn keep_found(record: &InspectActionRequestRecord, result: &mut Value) -> bool {
    let Some(part) = record.part.as_ref().filter(|part| part.of > 1) else {
        if plan_files::keeps_private(record) {
            if let Some(data) = result.get_mut("data").and_then(Value::as_object_mut) {
                data.remove("content");
                data.remove("text");
            }
        }
        return true;
    };
    if !finds_text(&record.request) {
        return true;
    }
    let Some(data) = result["data"].as_object_mut() else {
        return false;
    };
    let text = if asks_model(&record.request) {
        data.remove("text")
            .and_then(|text| text.as_str().map(str::to_string))
    } else {
        data.remove("content")
            .and_then(|content| serde_json::from_value::<Vec<u8>>(content).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
    };
    let usable = |text: &String| !text.trim().is_empty() && text.len() <= MOST_FOUND_BYTES;
    let Some(text) = text.filter(usable) else {
        return false;
    };
    let mut all = all_found();
    let plan = all.entry(part.plan_id.clone()).or_default();
    plan.insert(part.number, text);
    true
}

/// Notes what the card of this step is going to show.
pub(super) fn show_found(record: &mut InspectActionRequestRecord, now: u64) -> bool {
    let Ok(uses) = uses(&record.request) else {
        return false;
    };
    let private = plan_files::keeps_private(record);
    let Some(part) = record.part.as_mut() else {
        return false;
    };
    let found = found(&part.plan_id);
    part.waits = false;
    part.asked_at = Some(now);
    let shown = uses.into_iter().filter(|from| *from < part.number);
    part.shown = shown
        .filter_map(|from| Some((from, text_hash(private, found.get(&from)?))))
        .collect();
    true
}

/// Longest `shown` that a step can get, so that a step whose card would become
/// too long later is refused when its plan arrives.
pub(super) fn fullest(record: &InspectActionRequestRecord) -> InspectActionRequestRecord {
    let mut full = record.clone();
    if let (Some(part), Ok(uses)) = (full.part.as_mut(), uses(&record.request)) {
        part.shown = uses
            .into_iter()
            .map(|from| (from, "0".repeat(64)))
            .collect();
    }
    full
}

/// What Home sends in place of this step: the step with everything filled in
/// that earlier ones found, and a question as a run of the owner's model.
/// `Ok(None)`: the step is sent as it stands.
pub(super) fn filled_in(record: &InspectActionRequestRecord) -> Result<Option<Value>, ()> {
    let uses = uses(&record.request).map_err(|_| ())?;
    let asks = asks_model(&record.request);
    if uses.is_empty() && !asks {
        return Ok(None);
    }
    let part = record.part.as_ref();
    let found = part.map(|part| found(&part.plan_id)).unwrap_or_default();
    let private = plan_files::keeps_private(record);
    let mut texts = Vec::new();
    for from in uses {
        let text = found.get(&from).ok_or(())?;
        let task = record.request["request"].get("task_sha256");
        if asks && task.is_some_and(|hash| hash != &text_hash(false, text)) {
            return Err(());
        }
        let shown = part.and_then(|part| part.shown.get(&from));
        if shown.is_some_and(|shown| *shown != text_hash(private, text)) {
            return Err(());
        }
        texts.push((from, text));
    }
    if asks {
        let model = record.model.as_ref().ok_or(())?;
        let mut prompt = record.request["request"]["question"]
            .as_str()
            .ok_or(())?
            .to_string();
        for (from, text) in texts {
            prompt += &format!("\n\nText {from}:\n{text}");
        }
        let mut run = model.run(&prompt);
        if private {
            run["request"]["request_id"] = json!(crate::model_runs::new_private_request_id());
        }
        return Ok(Some(run));
    }
    let mut sent = record.request.clone();
    sent["request"]["content"] = json!(texts.first().ok_or(())?.1);
    Ok(Some(sent))
}

/// The scheme, operation and body whose access this step needs.
pub(super) fn gate_of(step: &Value, model: Option<&ChosenModel>) -> (String, String, Value) {
    if let Some(model) = model.filter(|_| asks_model(step)) {
        let body = json!({ "offer_id": model.offer_id });
        return ("model".into(), "runs_create".into(), body);
    }
    let text = |name: &str| step[name].as_str().unwrap_or_default().to_string();
    (text("scheme"), text("operation"), step["request"].clone())
}

/// A place in words. The agent chose the name, so it stands in quotes.
fn place(path: &str) -> String {
    plan_files::card_place(path).unwrap_or_else(|| format!("{path:?}"))
}

/// The model of one step of `steps`, marked when file text of the plan leaves
/// this Home with that step. The mark stays with the step, so a later card of
/// the plan says it too.
pub(super) fn model_of_step(model: &ChosenModel, steps: &[Value], at: usize) -> ChosenModel {
    let outside = model.outside || plan_files::outside_home(&model.offer_id);
    ChosenModel {
        leaves_home: plan_files::sends_file_text_outside(steps, at, outside),
        ..model.clone()
    }
}

/// What a plan does, in words for the person who decides, or none when these
/// words would not say all of it. The exact steps and their hashes follow on
/// the card.
pub(super) fn plain_plan(requests: &[&serde_json::Value]) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    for request in requests {
        let [step] = request["steps"].as_array()?.as_slice() else {
            return None;
        };
        let part = &request["part"];
        let model = serde_json::from_value(request["model"].clone())
            .ok()
            .flatten();
        let found = match part["plan_id"].as_str() {
            Some(plan) => found(plan),
            None => Default::default(),
        };
        if part["of"].is_u64() {
            lines.push(format!("Step {} of {}", part["number"], part["of"]));
        }
        lines.extend(plain_step(step, model.as_ref(), &found)?);
    }
    Some(lines)
}

/// What a step does, in words for the person who decides. They are worked out
/// from the stored step and only when they say all of it, so a step that asks
/// for anything else has none. The agent chose names and texts, so those stand
/// in quotes. `found` is what earlier steps found, by the time of this card.
pub(super) fn plain_step(
    step: &Value,
    model: Option<&ChosenModel>,
    found: &Found,
) -> Option<Vec<String>> {
    let request = step["request"].as_object()?;
    if step.as_object()?.len() != 3 {
        return None;
    }
    if asks_model(step) {
        let model = model?;
        let whose = if model.outside {
            "at an outside service"
        } else {
            "on your device"
        };
        let mut lines = vec![
            format!("Asks: the model {:?} {whose}", model.title),
            format!("Question: {:?}", request.get("question")?.as_str()?),
        ];
        for from in uses(step).ok()? {
            lines.push(match found.get(&from) {
                Some(text) => format!("Sends the model: {text:?}"),
                None => format!("Sends the model: what step {from} finds"),
            });
        }
        if model.leaves_home {
            lines.push(say!("server.this_text_leaves_this_home").to_string());
        }
        if let Some(most) = model.most_tokens {
            lines.push(format!(
                "Counts as: {most} tokens, the most that it can use"
            ));
        }
        return Some(lines);
    }
    if step["scheme"] != "localhost" {
        return None;
    }
    let place = place(request.get("path")?.as_str()?);
    if step["operation"] == "read" && request.len() == 1 {
        return Some(vec![format!("Reads: {place}")]);
    }
    if step["operation"] != "write" || request.len() != 2 {
        return None;
    }
    let text = match uses(step).ok()?.first() {
        Some(from) => match found.get(from) {
            Some(text) => format!("Text: {text:?}"),
            None => format!("Text: what step {from} finds"),
        },
        None => {
            let bytes = request.get("content")?.as_array()?.iter();
            let bytes: Option<Vec<u8>> = bytes.map(|byte| byte.as_u64()?.try_into().ok()).collect();
            let bytes = bytes?;
            match std::str::from_utf8(&bytes) {
                Ok(text) => format!("Text: {text:?}"),
                Err(_) => format!("Content: {} bytes that are no text", bytes.len()),
            }
        }
    };
    Some(vec![
        format!(
            say!("server.writes_place_a_file_with_this_name_is"),
            place = place
        ),
        text,
    ])
}

/// How far an agent's newest plan is, in words for its owner.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct PlanNote {
    pub(crate) text: String,
    /// It has steps that are not done, so this is going to change.
    pub(crate) open: bool,
    /// What the model has written by now for a question of the plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) writing: Option<String>,
    /// The file in the agent's Documents that the finished plan wrote last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) file: Option<String>,
    /// Two finished plans can write the same file between looks at the list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) plan_id: Option<String>,
}

impl PlanNote {
    fn new(text: String, open: bool) -> Self {
        Self {
            text,
            open,
            writing: None,
            file: None,
            plan_id: None,
        }
    }
}

/// Why Home did not take an agent's newest plan, by Home and agent.
static REFUSED: Mutex<BTreeMap<(std::path::PathBuf, String), String>> = Mutex::new(BTreeMap::new());

pub(crate) fn note_refused_plan(data_dir: &Path, agent_id: &str, why: Option<&str>) {
    let mut refused = REFUSED.lock().unwrap_or_else(|error| error.into_inner());
    let key = (data_dir.to_path_buf(), agent_id.to_string());
    match why {
        Some(why) => refused.insert(key, why.to_string()),
        None => refused.remove(&key),
    };
}

/// What Home itself can find wrong with a step.
const OWN_CODES: [&str; 7] = [
    "home_locked",
    "model_busy",
    "model_failed",
    "model_no_answer",
    "model_no_memory",
    "not_usable_text",
    "stopped",
];

/// What a failed step's record says. A step of a plan names what Home itself
/// found wrong, so that its owner reads why the plan ended.
pub(super) fn failure_code<'a>(record: &InspectActionRequestRecord, result: &'a Value) -> &'a str {
    let code = result["code"]
        .as_str()
        .filter(|code| OWN_CODES.contains(code));
    code.filter(|_| record.part.is_some())
        .unwrap_or("provider_result_error")
}

/// The whole answer of an ended run, or why it has none, as far as its owner
/// can do something.
pub(crate) fn model_answer(run: &Value) -> Result<&str, &'static str> {
    let ended = &run["data"]["terminal"];
    let text = ended["output"]["text"].as_str();
    if let Some(text) = text.filter(|_| run["data"]["status"] == "completed") {
        return Ok(text);
    }
    Err(match ended["error"]["code"].as_str() {
        Some("model_busy") => "model_busy",
        Some("model_memory_unavailable" | "model_memory_critical") => "model_no_memory",
        Some("backend_timeout") => "model_no_answer",
        _ => "model_failed",
    })
}

/// Why a step ended without its effect, in words for the owner.
fn why_not(record: &InspectActionRequestRecord) -> &'static str {
    match record.status.as_str() {
        "denied" => "you said no",
        "expired" => "nobody answered in time",
        "instance ended" | "stopped" | "agent off" | "agents off" => "the agent was stopped",
        "unresolved" | "unknown" => {
            "Home does not know whether it was done. Look at the agent's files"
        }
        _ => match record.result.as_ref().and_then(|got| got["code"].as_str()) {
            Some("instance ended" | "stopped") => "the agent was stopped",
            Some("model_no_answer") => "the model gave no answer in time",
            Some("model_failed") => "the model could not answer",
            Some("model_busy") => "the model was busy with other answers all the time",
            Some("model_no_memory") => {
                "this computer had too little free memory for the model. Close other apps, then start the agent again"
            }
            Some("model_changed") => {
                "the model or its settings changed since this plan was made. Look at the plan again"
            }
            Some("not_usable_text") => "what it found is empty, too long or not text",
            Some("home_locked") => "Home is locked",
            Some("hosted_agent_run_refused") => {
                "this model runs at an outside service, and you have not approved that"
            }
            Some("denied") if record.model.is_some() => {
                "this agent has used up what it may ask a model. A new agent starts at zero"
            }
            Some(code) if plan_files::why_not(code).is_some() => {
                plan_files::why_not(code).unwrap_or_default()
            }
            _ if record.request["operation"] == "read" => "Home could not read the file",
            _ => "Home could not do it",
        },
    }
}

/// How far the newest plan of each agent of this owner is.
pub(in crate::api::gateway) fn agent_plan_notes(
    data_dir: &Path,
    owner_id: &str,
) -> HashMap<String, PlanNote> {
    let records = super::store::load_all_plan_steps(data_dir).unwrap_or_default();
    plan_notes(data_dir, records, owner_id)
}

/// How far each agent of this owner is with its newest plan.
pub(super) fn plan_notes(
    data_dir: &Path,
    records: Vec<InspectActionRequestRecord>,
    owner_id: &str,
) -> HashMap<String, PlanNote> {
    let mut plans: HashMap<String, Vec<InspectActionRequestRecord>> = HashMap::new();
    let age = |record: &InspectActionRequestRecord| {
        let part = record.part.as_ref();
        part.map(|part| (part.handed_in_ms, part.plan_id.clone()))
    };
    for record in records {
        let Some(agent) = &record.requester_id else {
            continue;
        };
        if record.principal_id != owner_id || record.part.is_none() {
            continue;
        }
        let newest = plans.entry(agent.clone()).or_default();
        match newest.first().map(|known| age(known).cmp(&age(&record))) {
            Some(std::cmp::Ordering::Greater) => continue,
            Some(std::cmp::Ordering::Less) => newest.clear(),
            _ => {}
        }
        newest.push(record);
    }
    let mut notes: HashMap<String, PlanNote> = plans
        .into_iter()
        .map(|(agent, mut steps)| {
            steps.sort_by_key(|step| step.part.as_ref().map(|part| part.number));
            (agent, plan_note(&steps))
        })
        .collect();
    let refused = REFUSED.lock().unwrap_or_else(|error| error.into_inner());
    for ((home, agent), why) in refused.iter() {
        if home == data_dir {
            let text = format!("Its plan did not start. {why}");
            notes.insert(agent.clone(), PlanNote::new(text, false));
        }
    }
    notes
}

fn plan_note(steps: &[InspectActionRequestRecord]) -> PlanNote {
    let of = steps.len();
    let Some(at) = steps.iter().position(|step| step.status != "completed") else {
        let text = format!(say!("server.its_plan_is_done_all_of_steps"), of = of);
        let file = steps.iter().rev().find_map(written_document);
        return PlanNote {
            plan_id: file.as_ref().and_then(|_| {
                let part = steps.first()?.part.as_ref()?;
                Some(part.plan_id.clone())
            }),
            file,
            ..PlanNote::new(text, false)
        };
    };
    let number = at + 1;
    match steps[at].status.as_str() {
        "pending" => {
            let text = format!(
                say!("server.step_number_of_of_waits_for_your_answer_in"),
                number = number,
                of = of
            );
            PlanNote::new(text, true)
        }
        "approved" | "dispatching" | "started" => {
            let text = format!(
                say!("server.home_is_at_step_number_of_of"),
                number = number,
                of = of
            );
            let mut note = PlanNote::new(text, true);
            if let Some(answer) = crate::plan_answer::so_far(&steps[at].request_id) {
                note.text = format!("{} {}", note.text, answer.says());
                note.writing = Some(answer.words).filter(|words| !words.is_empty());
            }
            note
        }
        _ => {
            let why = why_not(&steps[at]);
            let text = format!(
                say!("server.its_plan_ended_at_step_number_of_of_why"),
                number = number,
                of = of,
                why = why
            );
            PlanNote::new(text, false)
        }
    }
}

/// The name of the file that this step wrote into the agent's own Documents.
fn written_document(step: &InspectActionRequestRecord) -> Option<String> {
    let request = &step.request;
    let path = (request["operation"] == "write").then(|| request["request"]["path"].as_str())??;
    let name = path.strip_prefix("localhost://UsersAI/self/Documents/")?;
    let plain = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '%']);
    plain.then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str) -> Value {
        json!({"scheme": "localhost", "operation": "read",
            "request": {"path": format!("localhost://UsersAI/self/Documents/{name}")}})
    }

    fn ask(from: Value) -> Value {
        json!({"scheme": "model", "operation": "ask",
            "request": {"question": "Do what text 1 says.", "from_steps": from}})
    }

    fn write(content: Value) -> Value {
        json!({"scheme": "localhost", "operation": "write",
            "request": {"path": "localhost://UsersAI/self/Documents/draft.md", "content": content}})
    }

    fn offer(id: &str, hosted: bool) -> Value {
        let mut offer = json!({"id": id, "title": format!("Model {id}"), "operation": "text.generate",
            "input_modalities": ["text/plain"], "output_modalities": ["text/plain"],
            "policy": {"input_bytes_limit": 1000, "inline_output_bytes_limit": 400}});
        if hosted {
            offer["hosted"] = json!({"placement": "hosted"});
        }
        offer
    }

    #[test]
    fn a_task_hash_only_binds_the_first_read_of_the_task_file() {
        let mut question = ask(json!([1]));
        question["request"]["task_sha256"] = json!(text_hash(false, "Write one.md"));
        let draft = || write(json!({"from_step": 2}));
        check_links(&[read("task.txt"), question.clone(), draft()]).unwrap();
        assert!(check_links(&[read("other.txt"), question.clone(), draft()]).is_err());
        for bad in [json!(null), json!("short"), json!("z".repeat(64))] {
            let mut invalid = question.clone();
            invalid["request"]["task_sha256"] = bad;
            assert!(check_links(&[read("task.txt"), invalid, draft()]).is_err());
        }
    }

    #[test]
    fn a_step_uses_only_what_an_earlier_step_finds() {
        let draft = || write(json!({"from_step": 2}));
        check_links(&[read("task.txt"), ask(json!([1])), draft()]).unwrap();
        for (steps, what) in [
            (vec![ask(json!([1])), draft()], "itself"),
            (vec![read("a"), ask(json!([3])), draft()], "a later step"),
            (vec![read("a"), ask(json!([0])), draft()], "no step"),
            (
                vec![write(json!([1])), ask(json!([1])), draft()],
                "a step that finds nothing",
            ),
            (vec![write(json!({"from_step": 1}))], "the only step"),
        ] {
            let error = check_links(&steps).unwrap_err().to_string();
            assert!(
                error.contains("uses only what an earlier step"),
                "{what}: {error}"
            );
        }
        for from in [json!("1"), json!([1.5]), json!(["1"]), json!([-1])] {
            assert!(
                check_links(&[read("a"), ask(from.clone()), draft()]).is_err(),
                "{from}"
            );
        }
        for content in [
            json!({"from_step": 2, "more": 1}),
            json!({"from_step": "2"}),
            json!({}),
        ] {
            let steps = [read("a"), ask(json!([1])), write(content.clone())];
            assert!(check_links(&steps).is_err(), "{content}");
        }
        // A run can cost money, so an answer that nobody uses is not asked for.
        assert!(check_links(&[read("a"), ask(json!([1]))]).is_err());
        let mut more = ask(json!([1]));
        more["request"]["offer_id"] = json!("model:other");
        assert!(check_links(&[read("a"), more, draft()]).is_err());
    }

    #[test]
    fn a_question_goes_to_the_model_that_the_owner_chose_and_to_no_other() {
        let offers = json!([
            {"id": "picture", "title": "P", "operation": "image.generate",
                "input_modalities": ["text/plain"], "output_modalities": ["image/png"]},
            offer("far", true), offer("near", false), offer("other", false),
        ]);
        let picked = |chosen: Option<&str>| {
            pick_model(&offers, chosen).map(|offer| offer["id"].as_str().unwrap().to_string())
        };
        assert_eq!(picked(Some("other")).unwrap(), "other");
        assert_eq!(picked(Some("far")).unwrap(), "far");
        // Without a choice nothing leaves the owner's devices.
        assert_eq!(picked(None).unwrap(), "near");
        assert!(pick_model(&json!([offer("far", true)]), None).is_err());
        for gone in ["picture", "gone"] {
            let why = picked(Some(gone)).unwrap_err();
            assert!(why.contains("choose a model"), "{why}");
        }
    }

    #[test]
    fn the_card_says_what_each_step_does_and_what_is_not_known_yet() {
        let near = ChosenModel::of_offer(&offer("near", false));
        let far = ChosenModel::of_offer(&offer("far", true));
        let nothing = Found::new();
        assert_eq!(
            plain_step(&read("task.txt"), None, &nothing).unwrap(),
            [r#"Reads: "Documents/task.txt" in the agent's own folder"#]
        );
        assert_eq!(
            plain_step(&ask(json!([1])), near.as_ref(), &nothing).unwrap(),
            [
                r#"Asks: the model "Model near" on your device"#,
                r#"Question: "Do what text 1 says.""#,
                "Sends the model: what step 1 finds",
                "Counts as: 2124 tokens, the most that it can use",
            ]
        );
        let outside = plain_step(&ask(json!([1])), far.as_ref(), &nothing).unwrap();
        assert_eq!(
            outside[0],
            r#"Asks: the model "Model far" at an outside service"#
        );
        let draft = write(json!({"from_step": 2}));
        let told = plain_step(&draft, None, &nothing).unwrap();
        assert_eq!(told[1], "Text: what step 2 finds");
        // Once the text is there, the card shows it, in quotes and on one line.
        let found = Found::from([(2, "Dear all,\nText: \"x\"".to_string())]);
        let told = plain_step(&draft, None, &found).unwrap();
        assert_eq!(told[1], r#"Text: "Dear all,\nText: \"x\"""#);
        // A step that these words would not say in full has none.
        let mut part = read("a");
        part["request"]["offset"] = json!(3);
        assert!(plain_step(&part, None, &nothing).is_none());
        assert!(plain_step(&ask(json!([1])), None, &nothing).is_none());
    }
}
