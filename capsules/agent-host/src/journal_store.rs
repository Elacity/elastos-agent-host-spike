//! How the journal is kept: its place, the bus that stores it, and each append.

use super::*;

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn journal_resource(agent_id: &str, task_id: &str) -> Result<String, &'static str> {
    if !journal_id_ok(agent_id) || !journal_id_ok(task_id) {
        return Err("journal id");
    }
    Ok(format!("{JOURNAL_ROOT}{agent_id}/tasks/{task_id}/journal"))
}

/// A grant the Runtime gave this guest for its own journal, one resource and
/// one action. It is held in memory only: the journal format has no field for
/// it, and `Debug` does not print it.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) struct JournalGrant(pub(super) String);

#[cfg(any(test, target_arch = "wasm32"))]
impl JournalGrant {
    pub(super) fn new(id: &str) -> Option<Self> {
        (!id.is_empty()).then(|| Self(id.to_string()))
    }

    pub(super) fn id(&self) -> &str {
        &self.0
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
impl core::fmt::Debug for JournalGrant {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("JournalGrant(..)")
    }
}

/// An append that was sent and has no result the guest can trust.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingAppend {
    pub(super) step_id: u64,
    pub(super) sent_head: [u8; 32],
}

/// What the guest knows about the stored journal. `revision` is the Runtime's
/// revision of the last version the guest saw, or none before the first.
/// `head` is that version's head, or zeros. `pending` is an append whose
/// result is not known. `stale` means a conflict showed the stored version
/// moved, so appends wait until the guest reads it again. The Runtime
/// computes revisions; the guest only repeats them.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct JournalCursor {
    pub(super) resource: String,
    pub(super) revision: Option<String>,
    pub(super) head: [u8; 32],
    pub(super) pending: Option<PendingAppend>,
    pub(super) stale: bool,
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn journal_cursor(agent_id: &str, task_id: &str) -> Result<JournalCursor, &'static str> {
    Ok(JournalCursor {
        resource: journal_resource(agent_id, task_id)?,
        revision: None,
        head: [0; 32],
        pending: None,
        stale: false,
    })
}

/// The two grants an append and a resume need. A missing grant carries the
/// reason the Runtime, or the guest, refused that ask.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) struct JournalGrants {
    pub(super) write: Option<JournalGrant>,
    pub(super) read: Option<JournalGrant>,
    pub(super) write_reason: Option<&'static str>,
    pub(super) read_reason: Option<&'static str>,
}

/// Ask the Runtime for exactly two grants on this agent's own journal: write,
/// then read. This function asks for no other grant. A refusal leaves that
/// grant empty, returns its reason, and writes that reason into the journal. A denied ask,
/// an invalid ask, and an unknown outcome stay different reasons. Nothing is
/// sent with an empty grant.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn request_journal_grants(
    bus: &mut impl ResourceBus,
    journal: &mut Journal,
    cursor: &JournalCursor,
) -> JournalGrants {
    if host_path(&cursor.resource) || !cursor.resource.starts_with(JOURNAL_ROOT) {
        let reason = if host_path(&cursor.resource) {
            "host path"
        } else {
            "journal resource"
        };
        record_grant_refusal(journal, reason, &format!("write {}", cursor.resource));
        record_grant_refusal(journal, reason, &format!("read {}", cursor.resource));
        return JournalGrants {
            write: None,
            read: None,
            write_reason: Some(reason),
            read_reason: Some(reason),
        };
    }
    let mut ask = |action: &str| -> (Option<JournalGrant>, Option<&'static str>) {
        let what = format!("{action} {}", cursor.resource);
        // Each ask still waits 30s. An unknown outcome is a new ask, not a longer lock.
        for _ in 0..8 {
            match bus.request_grant(&cursor.resource, action, "Agent Host task journal") {
                Ok(id) => match JournalGrant::new(&id) {
                    Some(grant) => return (Some(grant), None),
                    None => {
                        record_grant_refusal(journal, "grant invalid", &what);
                        return (None, Some("grant invalid"));
                    }
                },
                Err(failure) => {
                    let reason = grant_failure_reason(failure);
                    if reason != "grant outcome unknown" {
                        record_grant_refusal(journal, reason, &what);
                        return (None, Some(reason));
                    }
                }
            }
        }
        record_grant_refusal(journal, "grant outcome unknown", &what);
        (None, Some("grant outcome unknown"))
    };
    let (write, write_reason) = ask("write");
    let (read, read_reason) = ask("read");
    JournalGrants {
        write,
        read,
        write_reason,
        read_reason,
    }
}

/// A Bus failure as the guest sees it. The Runtime refuses `denied` and
/// `invalid` before storage. Any other failure leaves the result unknown.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BusFailure {
    Denied,
    DeniedMessage(String),
    Invalid,
    Other,
}

/// The guest's Bus calls. In WebAssembly they are `capabilities.request` and
/// `providers.invoke`. An invoke always carries a grant: there is no way to
/// send one without.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) trait ResourceBus {
    /// Ask for one action on one resource. The Runtime decides; the guest
    /// gets a grant id or a refusal.
    fn request_grant(
        &mut self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> Result<String, BusFailure>;

    fn invoke(
        &mut self,
        resource: &str,
        operation: &str,
        body: &[u8],
        grant: &str,
    ) -> Result<Vec<u8>, BusFailure>;
}

/// Runtime owns request ids, model authority, and the park between polls.
/// The guest creates once and keeps the returned run id through a bounded
/// wait: a small fixed number of polls of the same run, each read through
/// one grant. Runtime stamps the guest's empty request id and parks each
/// run read, so the guest repeats the same read instead
/// of backing off, and reads again when a park expires before its limit.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const MODEL_POLL_LIMIT: usize = 8;

/// Ask for one model grant and refuse an empty admission.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn ask_model_grant(
    bus: &mut impl ResourceBus,
    resource: &str,
    action: &str,
) -> Result<String, &'static str> {
    let grant = bus
        .request_grant(resource, action, "Complete the agent's document task")
        .map_err(|_| "model grant refused")?;
    if grant.is_empty() {
        return Err("model grant invalid");
    }
    Ok(grant)
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn model_call(
    bus: &mut impl ResourceBus,
    resource: &str,
    action: &str,
    operation: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let grant = ask_model_grant(bus, resource, action)?;
    model_invoke(bus, resource, operation, body, &grant)
}

/// Invoke one model operation through a grant the guest already holds and
/// unwrap the provider reply. Reusing a grant keeps repeated reads of the
/// same run inside the admission the owner already gave.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn model_invoke(
    bus: &mut impl ResourceBus,
    resource: &str,
    operation: &str,
    body: serde_json::Value,
    grant: &str,
) -> Result<serde_json::Value, String> {
    let bytes = serde_json::to_vec(&body).map_err(|_| "model request invalid")?;
    let reply = bus
        .invoke(resource, operation, &bytes, grant)
        .map_err(|error| match error {
            BusFailure::DeniedMessage(message) => message,
            _ => "model invoke refused".to_string(),
        })?;
    let reply: serde_json::Value =
        serde_json::from_slice(&reply).map_err(|_| "model reply invalid")?;
    if reply["status"] != "ok" || !reply["data"].is_object() {
        return Err(reply["message"]
            .as_str()
            .unwrap_or("model provider refused")
            .to_string());
    }
    Ok(reply["data"].clone())
}

/// The offer the guest's model turn runs on.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const MODEL_OFFER: &str = "model:openrouter";

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const BOOKING_OFFER: &str = "model:hosted-f574ed93bde0d6ba918744f8261a6d28";
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const BOOKING_OFFER_DIGEST: &str =
    "be60d7427fae2c71a9d5ccaddf389cb74d9819df01e10a1dd3f36ca1e151b3a5";

#[cfg(any(test, target_arch = "wasm32"))]
/// Ask for the offers read, list the offers, and return the openrouter runs
/// resource. This is the only step before a run is dispatched: a refused
/// grant or an unlisted offer means the model path never opened.
pub(super) fn model_offers_open(bus: &mut impl ResourceBus) -> Result<String, String> {
    let offers = model_call(
        bus,
        "localhost://model/offers",
        "read",
        "offers_list",
        serde_json::json!({}),
    )?;
    if offers["offers"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|offer| offer["id"] == BOOKING_OFFER))
    {
        return Ok(format!(
            "localhost://model/offers/sha256/{}/runs",
            BOOKING_OFFER_DIGEST
        ));
    }
    if !offers["offers"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|offer| offer["id"] == MODEL_OFFER))
    {
        return Err("model offer unavailable".to_string());
    }
    Ok(format!(
        "localhost://model/offers/sha256/{}/runs",
        hex_digest(&sha256(MODEL_OFFER.as_bytes()))
    ))
}

/// Ask for the run's single read grant at the first poll, then reuse it for
/// every later poll of the same run.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn poll_read_grant(
    bus: &mut impl ResourceBus,
    resource: &str,
    held: &mut Option<String>,
) -> Result<String, String> {
    match held {
        Some(grant) => Ok(grant.clone()),
        None => {
            let grant = ask_model_grant(bus, resource, "read")?;
            *held = Some(grant.clone());
            Ok(grant)
        }
    }
}

/// The dispatched half of the turn: create one run on the opened offers
/// resource and poll it to completion. Everything here happens after the
/// model path opened, so every failure is named and fails closed.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn model_turn_after_offers(
    bus: &mut impl ResourceBus,
    journal: &mut Journal,
    prompt: &str,
    offers_runs: &str,
) -> Result<String, String> {
    let offer = if offers_runs.contains(BOOKING_OFFER_DIGEST) {
        BOOKING_OFFER
    } else {
        MODEL_OFFER
    };
    let mut run = model_call(
        bus,
        offers_runs,
        "execute",
        "runs_create",
        serde_json::json!({
            "offer_id": offer,
            "operation": "text.generate",
            "input": {"schema": "elastos.model.input.text/v1", "prompt": prompt},
            "request_id": "",
        }),
    )?;
    let run_id = run["run_id"]
        .as_str()
        .ok_or("model run id missing")?
        .to_string();
    let digest = run_id
        .strip_prefix("run:sha256:")
        .ok_or("model run id invalid")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("model run id invalid".to_string());
    }
    let resource = format!("localhost://model/runs/sha256/{digest}");
    // One read grant covers every poll of this run. Runtime parks the plan
    // between polls and re-reads the same run, so the guest stays inside the
    // admission the owner already gave instead of asking again per poll.
    // The read is asked lazily at the first poll: a run that completes
    // inside `runs_create` never polls and never needs it.
    let mut poll_grant: Option<String> = None;
    for poll in 0..=MODEL_POLL_LIMIT {
        if run["run_id"] != run_id || run["offer_id"] != offer {
            return Err("model run binding changed".to_string());
        }
        match run["status"].as_str() {
            Some("completed") => {
                if run["terminal"]["status"] != "completed" {
                    return Err("model terminal invalid".to_string());
                }
                let text = run["terminal"]["output"]["text"]
                    .as_str()
                    .filter(|text| !text.trim().is_empty() && text.len() <= 4096)
                    .ok_or("model answer invalid")?
                    // Trim before the emptiness verdict and before the note
                    // cap, so leading whitespace can never survive into a
                    // blank preview prefix.
                    .trim()
                    .to_string();
                admit_assistant(journal, &text);
                return Ok(text);
            }
            Some("prepared" | "running" | "reconciling") if run["terminal"].is_null() => {}
            _ => return Err("model run failed".to_string()),
        }
        if poll == MODEL_POLL_LIMIT {
            return Err("model wait limit reached".to_string());
        }
        let grant = poll_read_grant(bus, &resource, &mut poll_grant)?;
        // The Runtime stamps the empty request id and parks this read while
        // the provider works. An expired park leaves the run active and
        // names the retry, so the same grant reads the same run again.
        let bytes = serde_json::to_vec(&serde_json::json!({
            "run_id": run_id,
            "request_id": "",
        }))
        .map_err(|_| "model request invalid")?;
        let reply =
            bus.invoke(&resource, "runs_get", &bytes, &grant)
                .map_err(|error| match error {
                    BusFailure::DeniedMessage(message) => message,
                    _ => "model invoke refused".to_string(),
                })?;
        let reply: serde_json::Value =
            serde_json::from_slice(&reply).map_err(|_| "model reply invalid")?;
        if reply["status"] == "ok" && reply["data"].is_object() {
            run = reply["data"].clone();
        } else if reply["code"] == "model_run_wait_timeout" {
            continue;
        } else {
            return Err(reply["message"]
                .as_str()
                .unwrap_or("model provider refused")
                .to_string());
        }
    }
    Err("model wait limit reached".to_string())
}

/// The one typed document step a plan preview carries. The Runtime binds
/// this step — together with the owner, requester, and session identities it
/// supplies — into a binding envelope and refuses anything over its
/// 1024-byte limit instead of cutting it (esp_request_binding, and the
/// agent plan's "refused rather than cut" check).
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn document_plan_step(path: &str, content: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "scheme": "localhost",
        "operation": "write",
        "request": {"path": path, "content": content},
    })
}

/// The Runtime refuses a binding over 1024 bytes rather than cutting it. The
/// guest never sees the identities in that envelope, so it budgets a fixed
/// allowance for them: a minted person id is 45 bytes (`person:local:` plus
/// 32 hex), an admitted agent id is 41 (`agent:v2:` plus 32 hex), the session
/// is the capsule id, and the envelope's keys wrap them.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const SERVER_PREVIEW_LIMIT: usize = 1024;
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const PREVIEW_IDENTITY_ALLOWANCE: usize = 320;

/// Cap the note a plan preview carries so the submitted step fits the
/// Runtime's binding budget before the guest asks for the owner's approval.
/// The longest prefix whose step encoding fits wins; the full answer stays
/// in the journal.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn cap_note_to_preview(answer: &str, path: &str) -> String {
    let budget = SERVER_PREVIEW_LIMIT - PREVIEW_IDENTITY_ALLOWANCE;
    let fits = |note: &str| {
        serde_json::to_vec(&document_plan_step(path, note.as_bytes()))
            .is_ok_and(|encoded| encoded.len() <= budget)
    };
    if fits(answer) {
        return answer.to_string();
    }
    // Each dropped note byte removes at least two encoded bytes, so the
    // fitting prefixes are downward closed and a binary search over the
    // answer's own char boundaries finds the longest one.
    let boundaries: Vec<usize> = answer
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(answer.len()))
        .collect();
    let mut low = 0;
    let mut high = boundaries.len() - 1;
    let mut best = 0;
    while low <= high {
        let mid = (low + high) / 2;
        if fits(&answer[..boundaries[mid]]) {
            best = boundaries[mid];
            low = mid + 1;
        } else {
            high = mid.saturating_sub(1);
        }
    }
    answer[..best].to_string()
}

/// A document inside the root the Runtime gives this agent. `UsersAI/self`
/// is that root. The guest does not derive an id.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn document_in_own_root(path: &str) -> bool {
    match path.strip_prefix("localhost://UsersAI/self/") {
        Some(rest) if !rest.is_empty() => path_refusal(path).is_none(),
        _ => false,
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn validate_document_plan(plan: &serde_json::Value) -> Result<(), &'static str> {
    let [step] = plan
        .get("steps")
        .and_then(serde_json::Value::as_array)
        .ok_or("one step required")?
        .as_slice()
    else {
        return Err("one step required");
    };
    if step.get("scheme").and_then(serde_json::Value::as_str) != Some("localhost")
        || step.get("operation").and_then(serde_json::Value::as_str) != Some("write")
        || !step
            .get("request")
            .is_some_and(serde_json::Value::is_object)
    {
        return Err("document write step required");
    }
    let path = step
        .get("request")
        .and_then(|request| request.get("path"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if !document_in_own_root(path) {
        return Err("document is outside the agent root");
    }
    Ok(())
}

/// How many times the guest repeats the parked status read. Each park is 30s
/// on the host and spends no guest fuel. Ten parks cover the plan's 300s life.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const PLAN_DECISION_PARKS: usize = 10;
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const PLAN_UNSETTLED: &[u8] = b"agent plan has no settled result";

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn plan_reply_is_unsettled(reply: &[u8]) -> bool {
    reply
        .windows(PLAN_UNSETTLED.len())
        .any(|window| window == PLAN_UNSETTLED)
}

/// Read the plan again until the owner decides, the instance ends, or the
/// plan's own life runs out. Only the unsettled sentence is another read.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn wait_for_plan_decision(
    bus: &mut impl ResourceBus,
    grant: &str,
    request_id: &str,
) -> Result<serde_json::Value, &'static str> {
    const RESOURCE: &str = "localhost://inspect/submit_agent_plan";
    for _ in 0..PLAN_DECISION_PARKS {
        let body = serde_json::to_vec(&serde_json::json!({ "request_id": request_id }))
            .map_err(|_| "plan encoding failed")?;
        let reply = bus
            .invoke(RESOURCE, "submit_agent_plan", &body, grant)
            .map_err(|_| "plan decision was not a result")?;
        if plan_reply_is_unsettled(&reply) {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_slice(&reply).map_err(|_| "plan decision was not a result")?;
        if value
            .pointer("/data/schema")
            .and_then(serde_json::Value::as_str)
            == Some("elastos.agent-plan.result/v1")
        {
            return Ok(value);
        }
        return Err("plan decision was not a result");
    }
    Err("the plan decision expired")
}

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AppendOutcome {
    /// The Runtime stored this version. The cursor moved to it.
    Written,
    /// The stored version was not the one the guest saw. Nothing was written.
    /// The guest must read again; it does not retry.
    Conflict,
    /// The Runtime refused before storage. Nothing was written.
    Refused,
    /// No answer the guest can trust. Resume reads the head back.
    Unknown,
    /// No grant. Nothing was sent.
    Denied,
    /// An earlier append has no result yet. Nothing was sent.
    Held,
    /// Over the journal cap. Nothing was sent.
    TooLarge,
}

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResumeOutcome {
    /// No append is waiting for a result.
    Nothing,
    /// The stored head is the head the guest sent.
    Written,
    /// The stored head is the parent: the append did not land. Propose again.
    NotWritten,
    /// Anything else. A person decides; the guest does not append.
    Unknown,
    /// No read grant. Nothing was sent.
    Denied,
    /// The stored journal breaks the path rule (`stored_paths_ok`). The
    /// reason says how. A person decides.
    Refused(&'static str),
    /// The stored journal is format 1. It carries `FORMAT_1_REASON`, the text
    /// the person sees. Nothing is appended and the old object is not touched.
    FormatNotSupported(&'static str),
}

/// An append records a step. It waits while an earlier append has no result,
/// so a lost reply is never followed by a second write.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn propose_journal_append(
    journal: &mut Journal,
    cursor: &JournalCursor,
) -> Result<u64, &'static str> {
    if !cursor.resource.starts_with(JOURNAL_ROOT) || host_path(&cursor.resource) {
        return Err("host path");
    }
    let open = journal.steps.iter().any(|step| {
        step.kind == ProposalKind::JournalAppend
            && !step.has_result
            && matches!(
                step.state,
                StepState::Prepared | StepState::Dispatched | StepState::SettlementUnknown
            )
    });
    if cursor.pending.is_some() || cursor.stale || open {
        return Err("held");
    }
    let id = propose_step(journal);
    let step = journal
        .steps
        .iter_mut()
        .find(|step| step.id == id)
        .expect("just pushed");
    step.kind = ProposalKind::JournalAppend;
    step.resource = cursor.resource.clone();
    step.old = cursor.revision.clone().unwrap_or_default();
    Ok(id)
}

/// The write body the Runtime bridge reads: the whole encoding as `content`,
/// and `create_only` for the first version or `if_revision` after that.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn journal_write_body(bytes: &[u8], revision: Option<&str>) -> Vec<u8> {
    let body = match revision {
        None => serde_json::json!({ "content": bytes, "create_only": true }),
        Some(revision) => serde_json::json!({ "content": bytes, "if_revision": revision }),
    };
    body.to_string().into_bytes()
}

/// A provider result: `status` ok with its `data`, or error with its `code`.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) enum ProviderReply {
    Ok(serde_json::Value),
    Error(String),
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn provider_reply(body: &[u8]) -> Option<ProviderReply> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    match value.get("status")?.as_str()? {
        "ok" => Some(ProviderReply::Ok(
            value
                .get("data")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        )),
        "error" => Some(ProviderReply::Error(
            value.get("code")?.as_str()?.to_string(),
        )),
        _ => None,
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn reply_revision(data: &serde_json::Value) -> Option<String> {
    data.get("revision")?
        .as_str()
        .filter(|revision| !revision.is_empty())
        .map(str::to_string)
}

/// A v1 read sends a JSON array of bytes. A v2 read sends `{"b64": ...}`.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn reply_content(content: &serde_json::Value) -> Option<Vec<u8>> {
    match content.as_object() {
        Some(object) if object.len() == 1 => decode_standard_base64(object.get("b64")?.as_str()?),
        Some(_) => None,
        None => serde_json::from_value(content.clone()).ok(),
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn decode_standard_base64(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::new();
    let count = bytes.len() / 4;
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let pad = chunk.iter().rev().take_while(|byte| **byte == b'=').count();
        if pad > 2 || (pad > 0 && index + 1 != count) {
            return None;
        }
        let mut bits = 0u32;
        for (place, byte) in chunk.iter().copied().enumerate() {
            let value = if place < 4 - pad {
                let index = ALPHABET.iter().position(|item| *item == byte)?;
                u32::from(u8::try_from(index).ok()?)
            } else if byte == b'=' {
                0
            } else {
                return None;
            };
            bits |= value << [18, 12, 6, 0][place];
        }
        if (bits & [0u32, 0xc0, 0xf000][pad]) != 0 {
            return None;
        }
        out.extend_from_slice(&bits.to_be_bytes()[1..4 - pad]);
    }
    Some(out)
}

/// The grant is needed only to dispatch. After that the step drops it, so
/// nothing that prints or keeps the journal holds it.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn drop_step_grant(journal: &mut Journal, step_id: u64) {
    if let Some(step) = journal.steps.iter_mut().find(|step| step.id == step_id) {
        step.grant = None;
    }
}

/// Close a journal append with its outcome word. It does not enter the model view.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn close_journal_append(journal: &mut Journal, step_id: u64, word: &str) {
    if let Some(step) = journal.steps.iter_mut().find(|step| step.id == step_id) {
        step.has_result = true;
        step.new = word.to_string();
    }
}

/// A checked read proves that the stored journal's own last append landed.
/// Leave all other unresolved steps alone.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn reopen_journal(
    bus: &mut impl ResourceBus,
    cursor: &mut JournalCursor,
    grants: &JournalGrants,
) -> Result<Journal, &'static str> {
    let mut journal = reread_journal(bus, cursor, grants.read.as_ref())?;
    if let Some(step) = journal.steps.last().filter(|step| {
        step.kind == ProposalKind::JournalAppend
            && step.resource == cursor.resource
            && step.state == StepState::Dispatched
            && !step.has_result
    }) {
        let id = step.id;
        close_journal_append(&mut journal, id, "written");
    }
    Ok(journal)
}

/// Write the whole journal as the next version, with the journal write grant.
/// No grant, an open append, or a journal over the cap sends nothing. The
/// stored copy shows this step as dispatched with no result.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn append_journal(
    bus: &mut impl ResourceBus,
    journal: &mut Journal,
    cursor: &mut JournalCursor,
    grant: Option<&JournalGrant>,
) -> AppendOutcome {
    let Ok(id) = propose_journal_append(journal, cursor) else {
        return AppendOutcome::Held;
    };
    if authorize(journal, id, grant.map(JournalGrant::id)).is_err() {
        return AppendOutcome::Denied;
    }
    let Some(grant) = grant else {
        return AppendOutcome::Denied;
    };
    let mut sent = journal.clone();
    if !dispatch(&mut sent, id) {
        *journal = sent;
        drop_step_grant(journal, id);
        return AppendOutcome::Denied;
    }
    drop_step_grant(&mut sent, id);
    let Some(bytes) = encode_journal(&sent, &cursor.head) else {
        cancel(journal, id);
        drop_step_grant(journal, id);
        return AppendOutcome::TooLarge;
    };
    *journal = sent;
    let mut sent_head = [0; 32];
    sent_head.copy_from_slice(&bytes[bytes.len() - 32..]);
    cursor.pending = Some(PendingAppend {
        step_id: id,
        sent_head,
    });
    let body = journal_write_body(&bytes, cursor.revision.as_deref());
    let reply = bus.invoke(&cursor.resource, "write", &body, grant.id());
    let refused = |journal: &mut Journal, cursor: &mut JournalCursor, word: &str| {
        close_journal_append(journal, id, word);
        cursor.pending = None;
    };
    match reply.as_deref().map(provider_reply) {
        Err(BusFailure::Denied | BusFailure::DeniedMessage(_) | BusFailure::Invalid) => {
            refused(journal, cursor, "refused");
            AppendOutcome::Refused
        }
        Ok(Some(ProviderReply::Error(code))) if code == "revision_conflict" => {
            refused(journal, cursor, "conflict");
            cursor.stale = true;
            AppendOutcome::Conflict
        }
        Ok(Some(ProviderReply::Ok(data))) if reply_revision(&data).is_some() => {
            close_journal_append(journal, id, "written");
            cursor.revision = reply_revision(&data);
            cursor.head = sent_head;
            cursor.pending = None;
            AppendOutcome::Written
        }
        _ => {
            note_crash(journal, id);
            AppendOutcome::Unknown
        }
    }
}

/// Settle an append with no trusted result by reading the stored head. The
/// sent head means it landed. The parent head means it did not; the revision
/// check then stops the old write and a new one from both landing. Anything
/// else stays unknown.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn resume_journal(
    bus: &mut impl ResourceBus,
    journal: &mut Journal,
    cursor: &mut JournalCursor,
    grant: Option<&JournalGrant>,
) -> ResumeOutcome {
    let Some(pending) = cursor.pending.clone() else {
        return ResumeOutcome::Nothing;
    };
    let Some(grant) = grant else {
        return ResumeOutcome::Denied;
    };
    let (_, head, revision) = match read_stored_journal(bus, cursor, grant) {
        Ok(stored) => stored,
        Err(Some(FORMAT_1_REASON)) => return ResumeOutcome::FormatNotSupported(FORMAT_1_REASON),
        Err(Some(reason)) => return ResumeOutcome::Refused(reason),
        Err(None) => return ResumeOutcome::Unknown,
    };
    let (outcome, word) = if head == pending.sent_head {
        (ResumeOutcome::Written, "written")
    } else if head == cursor.head && cursor.revision.is_some() {
        (ResumeOutcome::NotWritten, "not written")
    } else {
        return ResumeOutcome::Unknown;
    };
    close_journal_append(journal, pending.step_id, word);
    cursor.revision = Some(revision);
    cursor.head = head;
    cursor.pending = None;
    outcome
}
