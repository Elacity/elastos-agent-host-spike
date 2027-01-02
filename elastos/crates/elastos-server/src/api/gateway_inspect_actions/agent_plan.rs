//! Runtime-owned pending agent plan records.
//!
//! A record holds one exact typed step (scheme, operation, body) and the ESP
//! binding over it, in the same file-backed Inspector action store and under the
//! same binding rule. A plan of several steps is as many records, tied together
//! by `plan_steps`. Creating a record has no effect: the gate preview comes
//! from the Inspector `scheme` planner, and no grant, token or provider dispatch
//! exists on this path.

use std::path::Path;

use serde_json::{json, Value};

use super::binding::{
    inspect_action_request_binding, inspect_action_request_id, inspect_action_request_nonce,
};
use super::plan_steps::{self, ChosenModel, PlanPart};
use super::store::{
    write_inspect_action_record, InspectActionRequestRecord, AGENT_PLAN_KIND, INSPECT_ACTION_SCHEMA,
};
use crate::esp_binding::EspRequestBinding;
use crate::inspect_provider::plan_scheme;

/// Identity for a pending agent plan. It comes from Runtime context and never
/// from the submitted plan: the principal is the owner, the stored person the
/// agent acts for and who reads and decides the plan; the requester is the
/// agent; the capsule and session are the component activation the Runtime
/// started.
pub(super) struct AgentPlanContext<'a> {
    pub(super) principal_id: &'a str,
    pub(super) requester_id: &'a str,
    pub(super) capsule_id: &'a str,
    pub(super) session_id: &'a str,
}

/// Record one pending agent plan of one step without any effect.
#[cfg(test)]
pub(super) fn create_pending_agent_plan_record(
    data_dir: &Path,
    context: &AgentPlanContext<'_>,
    plan: &Value,
    now: u64,
) -> anyhow::Result<InspectActionRequestRecord> {
    let mut records = create_pending_agent_plan_records(data_dir, context, plan, None, None, now)?;
    Ok(records.remove(0))
}

/// Record a pending agent plan with what its agent signed, one record for each
/// step. Without that signature it can be read and denied, and never approved.
/// `model` is the one that a question of this plan goes to.
pub(super) fn create_pending_agent_plan_records(
    data_dir: &Path,
    context: &AgentPlanContext<'_>,
    plan: &Value,
    agent_envelope: Option<Value>,
    model: Option<&ChosenModel>,
    now: u64,
) -> anyhow::Result<Vec<InspectActionRequestRecord>> {
    for value in [
        context.principal_id,
        context.requester_id,
        context.capsule_id,
        context.session_id,
    ] {
        if value.is_empty() || value.trim() != value {
            anyhow::bail!(
                "agent plan context requires a trimmed principal, requester, capsule and session"
            );
        }
    }
    let steps = agent_plan_steps(plan)?;
    let handed_in_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis()
        .try_into()?;
    let mut records: Vec<InspectActionRequestRecord> = Vec::new();
    for step in &steps {
        let model = model.filter(|_| plan_steps::asks_model(step));
        if model.is_none() && plan_steps::asks_model(step) {
            anyhow::bail!("this Home has no model for this agent plan");
        }
        let marked = model.map(|model| plan_steps::model_of_step(model, &steps, records.len()));
        let model = marked.as_ref();
        let operation = step["operation"].as_str().unwrap_or_default();
        let request_id = inspect_action_request_id(
            context.capsule_id,
            operation,
            now,
            &inspect_action_request_nonce(),
        );
        let part = (steps.len() > 1).then(|| PlanPart {
            plan_id: records
                .first()
                .map_or_else(|| request_id.clone(), |first| first.request_id.clone()),
            number: records.len() + 1,
            of: steps.len(),
            handed_in_ms,
            waits: false,
            asked_at: None,
            shown: Default::default(),
        });
        let mut record = InspectActionRequestRecord {
            schema: INSPECT_ACTION_SCHEMA.to_string(),
            kind: AGENT_PLAN_KIND.to_string(),
            request_id,
            principal_id: context.principal_id.to_string(),
            requester_id: Some(context.requester_id.to_string()),
            session_id: context.session_id.to_string(),
            id: context.capsule_id.to_string(),
            operation: operation.to_string(),
            request: step.clone(),
            plan: gate_preview(step, model)?,
            request_binding: None,
            status: "pending".to_string(),
            created_at: now,
            updated_at: now,
            result: None,
            error: None,
            audit_recorded: false,
            agent_envelope: agent_envelope.clone(),
            part,
            model: model.cloned(),
            owner_files: plan_steps::plan_files::OwnerFiles::of_step(
                data_dir,
                context.principal_id,
                &steps,
                records.len(),
            ),
        };
        let request_binding = agent_plan_request_binding(&record)
            .ok_or_else(|| anyhow::anyhow!("agent plan requires a requester"))?;
        let fullest = agent_plan_request_binding(&plan_steps::fullest(&record));
        if request_binding.truncated || fullest.is_none_or(|binding| binding.truncated) {
            anyhow::bail!("agent plan step preview is too large and is refused rather than cut");
        }
        record.request_binding = Some(request_binding);
        records.push(record);
    }
    plan_steps::plan_files::check_card(&records)?;
    let open = super::store::load_agent_plan_records(data_dir)?;
    let open_ids: Vec<&str> = open
        .iter()
        .filter(|row| agent_plan_is_open(&row.status))
        .map(|row| row.request_id.as_str())
        .collect();
    crate::resource_bridge::drop_closed_plan_authorities(data_dir, &open_ids);
    if open_ids.len() + records.len() > OPEN_AGENT_PLANS_PER_HOME {
        anyhow::bail!(
            "submit_agent_plan refused: this Home has {OPEN_AGENT_PLANS_PER_HOME} open agent plans"
        );
    }
    let session_open = open
        .iter()
        .filter(|row| agent_plan_is_open(&row.status) && row.session_id == context.session_id)
        .count();
    if session_open + records.len() > OPEN_AGENT_PLANS_PER_SESSION {
        anyhow::bail!(
            "submit_agent_plan refused: this session has {OPEN_AGENT_PLANS_PER_SESSION} open agent plans"
        );
    }
    for (at, record) in records.iter().enumerate() {
        if let Err(error) = write_inspect_action_record(data_dir, record) {
            // A plan is there whole or not at all.
            for written in &records[..at] {
                super::store::remove_agent_plan_record(data_dir, &written.request_id)?;
            }
            return Err(error);
        }
    }
    Ok(records)
}

/// What this step may touch, from the planner that provider calls use.
pub(super) fn gate_preview(step: &Value, model: Option<&ChosenModel>) -> anyhow::Result<Value> {
    let (scheme, operation, body) = plan_steps::gate_of(step, model);
    let preview = plan_scheme(&operation, &scheme, &body);
    if preview.get("status").and_then(Value::as_str) != Some("ok") {
        anyhow::bail!(
            "{}",
            preview
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("agent plan step is not a supported provider operation")
        );
    }
    preview
        .get("data")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("agent plan step preview is missing"))
}

const OPEN_AGENT_PLANS_PER_SESSION: usize = 8;
const OPEN_AGENT_PLANS_PER_HOME: usize = 32;

pub(super) fn agent_plan_is_open(status: &str) -> bool {
    matches!(status, "pending" | "approved" | "dispatching" | "started")
}

/// The one binding of an agent plan step: the ESP sha256 over the exact typed
/// step and the identities the Runtime supplied, none read from the submitted
/// plan. In a plan of several steps it also covers the step's place, and what
/// the card shows beside the step: the model, and texts that earlier steps found.
/// Creating the record stores it; the Inbox recomputes it from the stored
/// fields. A record with no requester has none.
pub(super) fn agent_plan_request_binding(
    record: &InspectActionRequestRecord,
) -> Option<EspRequestBinding> {
    let requester = record.requester_id.as_deref()?;
    let mut body = json!({
        "owner": record.principal_id,
        "requester": requester,
        "session": record.session_id,
        "step": record.request,
    });
    if let Some(part) = &record.part {
        body["part"] = json!({"plan": part.plan_id, "number": part.number, "of": part.of});
        if !part.shown.is_empty() {
            body["part"]["shown"] = json!(part.shown);
        }
    }
    if let Some(model) = &record.model {
        body["model"] = json!({"id": model.offer_id, "title": model.title, "outside": model.outside,
                "tokens": model.most_tokens, "revision": model.revision});
        if model.leaves_home {
            body["model"]["leaves_home"] = json!(true);
        }
    }
    if let Some(files) = &record.owner_files {
        body["owner_files"] = json!(files.bound());
    }
    Some(inspect_action_request_binding(
        &record.request_id,
        &record.principal_id,
        &record.id,
        &record.operation,
        &record.plan,
        &body,
    ))
}

/// What an agent signs when it hands in a plan: the whole plan, for whom, from
/// which run, and when.
fn signed_content(context: &AgentPlanContext<'_>, plan: &Value, now: u64) -> Value {
    json!({
        "owner_id": context.principal_id,
        "requester_id": context.requester_id,
        "capsule_id": context.capsule_id,
        "session_id": context.session_id,
        "plan": plan,
        "submitted_at": now,
    })
}

/// The plan signed with the key of the agent that hands it in.
pub(super) fn sign_agent_plan(
    data_dir: &Path,
    context: &AgentPlanContext<'_>,
    plan: &Value,
    now: u64,
) -> anyhow::Result<Value> {
    let signed = crate::agent_signing_key::sign_agent_envelope(
        data_dir,
        context.principal_id,
        context.requester_id,
        crate::agent_signing_key::AGENT_PLAN_ENVELOPE_DOMAIN,
        signed_content(context, plan, now).to_string().as_bytes(),
    )?;
    Ok(serde_json::from_slice(&signed)?)
}

pub(super) const NOT_THE_AGENTS_PLAN: &str = "this plan is not signed by its agent";

/// Refuses a stored plan that its own agent did not sign with the key it has
/// now, or whose step, owner, agent, run or time is not the signed one. Home
/// asks this when the owner approves, and again before the step runs.
pub(super) fn check_agent_signature(
    data_dir: &Path,
    record: &InspectActionRequestRecord,
) -> anyhow::Result<()> {
    use crate::signature_envelope::{verify_envelope, SignaturePolicy};
    let policy = SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };
    let checked = || -> anyhow::Result<Option<bool>> {
        let (Some(agent), Some(envelope)) = (&record.requester_id, &record.agent_envelope) else {
            return Ok(None);
        };
        let (content, signer) = verify_envelope(
            &serde_json::to_vec(envelope)?,
            crate::agent_signing_key::AGENT_PLAN_ENVELOPE_DOMAIN,
            &policy,
        )?;
        let signed: Value = serde_json::from_slice(&content)?;
        let context = AgentPlanContext {
            principal_id: &record.principal_id,
            requester_id: agent,
            capsule_id: &record.id,
            session_id: &record.session_id,
        };
        let steps = agent_plan_steps(&signed["plan"])?;
        let (number, of) = match &record.part {
            Some(part) => (part.number, part.of),
            None => (1, 1),
        };
        let step = number.checked_sub(1).and_then(|at| steps.get(at));
        let owners = steps.iter().any(plan_steps::plan_files::names_owner_file);
        let signed_by_it =
            crate::agents::live_agent_signing_did(data_dir, &record.principal_id, agent)?
                == Some(signer)
                && signed == signed_content(&context, &signed["plan"], record.created_at)
                && steps.len() == of
                && step == Some(&record.request)
                && (owners || record.owner_files.is_none());
        Ok(signed_by_it.then_some(owners))
    };
    match checked() {
        Ok(Some(true)) if record.owner_files.is_none() => Err(plan_steps::plan_files::Older.into()),
        Ok(Some(_)) => Ok(()),
        Ok(None) => anyhow::bail!(NOT_THE_AGENTS_PLAN),
        Err(error) => {
            tracing::warn!("{NOT_THE_AGENTS_PLAN}: {error:#}");
            anyhow::bail!(NOT_THE_AGENTS_PLAN)
        }
    }
}

/// The code of a step that `check_agent_signature` refused.
pub(super) fn refused_code(why: &anyhow::Error) -> &'static str {
    if why.is::<plan_steps::plan_files::Older>() {
        plan_steps::plan_files::OLDER
    } else {
        "agent_signature_refused"
    }
}

/// The typed steps of a plan, at most as many as one run may have open. The
/// plan holds nothing else, and the steps fit together.
fn agent_plan_steps(plan: &Value) -> anyhow::Result<Vec<Value>> {
    let submitted = plan
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("agent plan requires steps"))?;
    if submitted.is_empty() || submitted.len() > OPEN_AGENT_PLANS_PER_SESSION {
        anyhow::bail!("agent plan must carry 1 to {OPEN_AGENT_PLANS_PER_SESSION} steps");
    }
    let steps: Vec<Value> = submitted
        .iter()
        .map(agent_plan_step)
        .collect::<anyhow::Result<_>>()?;
    if plan != &json!({ "steps": steps }) {
        anyhow::bail!("agent plan must match the typed step exactly");
    }
    plan_steps::check_links(&steps)?;
    Ok(steps)
}

fn agent_plan_step(step: &Value) -> anyhow::Result<Value> {
    let scheme = step
        .get("scheme")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("agent plan step requires scheme"))?;
    let operation = step
        .get("operation")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("agent plan step requires operation"))?;
    if operation == "submit_agent_plan" {
        anyhow::bail!("a plan step cannot submit_agent_plan");
    }
    let body = step.get("request").cloned().unwrap_or_else(|| json!({}));
    if !body.is_object() {
        anyhow::bail!("agent plan step request must be a JSON object");
    }
    if body.get("_runtime_invocation").is_some() || body.get("_runtime_transfer").is_some() {
        anyhow::bail!("agent plan step request must not predeclare runtime metadata");
    }
    if let Some(field) = super::super::provider_proxy_runtime_metadata_field(&body) {
        anyhow::bail!("agent plan step request must not predeclare Runtime metadata field {field}");
    }
    let typed = json!({
        "scheme": scheme,
        "operation": operation,
        "request": body,
    });
    plan_steps::plan_files::check_step(&typed)?;
    Ok(typed)
}

#[cfg(test)]
mod tests {
    use super::super::store::{pending_inspect_action_requests, read_inspect_action_record};
    use super::*;

    const PRINCIPAL: &str = "person:local:owner";
    const REQUESTER: &str = "agent:v2:0123456789abcdef0123456789abcdef";
    const CAPSULE: &str = "capsule:agent-host";
    const SESSION: &str = "session:agent-1";

    fn context() -> AgentPlanContext<'static> {
        AgentPlanContext {
            principal_id: PRINCIPAL,
            requester_id: REQUESTER,
            capsule_id: CAPSULE,
            session_id: SESSION,
        }
    }

    fn bound_body(body: Value) -> Value {
        json!({
            "owner": PRINCIPAL,
            "requester": REQUESTER,
            "session": SESSION,
            "step": { "scheme": "availability", "operation": "status", "request": body },
        })
    }

    fn status_plan(body: Value) -> Value {
        json!({
            "steps": [{
                "scheme": "availability",
                "operation": "status",
                "request": body,
            }],
        })
    }

    #[test]
    fn a15r_record_binds_the_stored_step_to_runtime_identity() {
        let dir = tempfile::tempdir().unwrap();
        let body = json!({ "principal": "person:other", "capsule": "capsule:impostor" });
        let created =
            create_pending_agent_plan_record(dir.path(), &context(), &status_plan(body.clone()), 7)
                .unwrap();
        let stored = read_inspect_action_record(dir.path(), &created.request_id).unwrap();

        let expected = inspect_action_request_binding(
            &stored.request_id,
            PRINCIPAL,
            CAPSULE,
            "status",
            &stored.plan,
            &bound_body(body.clone()),
        );
        assert_eq!(stored.request_binding.as_ref(), Some(&expected));
        let binding = stored.request_binding.unwrap();
        assert_eq!(binding.principal, PRINCIPAL);
        assert_eq!(stored.principal_id, PRINCIPAL);
        assert_eq!(stored.requester_id.as_deref(), Some(REQUESTER));
        assert_eq!(binding.preview["owner"], PRINCIPAL);
        assert_eq!(binding.preview["requester"], REQUESTER);
        assert_eq!(binding.preview["session"], SESSION);
        assert_eq!(binding.preview["step"]["request"], body);
        assert_eq!(binding.capsule, CAPSULE);
        assert_eq!(binding.method, "status");
        assert_eq!(
            binding.resources,
            vec!["elastos://availability/status".to_string()]
        );
        assert_eq!(stored.request["request"]["principal"], "person:other");
        assert_eq!(stored.kind, AGENT_PLAN_KIND);
        assert_eq!(
            stored.plan["capabilities"][0]["resource"],
            "elastos://availability/status"
        );
    }

    #[test]
    fn a15r_pending_record_stores_one_plan_and_no_effect() {
        let dir = tempfile::tempdir().unwrap();
        let created =
            create_pending_agent_plan_record(dir.path(), &context(), &status_plan(json!({})), 11)
                .unwrap();

        assert_eq!(created.status, "pending");
        assert!(created.result.is_none() && created.error.is_none());
        assert_eq!(created.plan["mode"], "provider_resource");
        assert_eq!(created.plan["dispatch"], false);
        assert_eq!(created.plan["execution"]["can_dispatch"], false);
        assert_eq!(created.session_id, SESSION);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(
            std::fs::read_dir(dir.path().join("inspect-actions"))
                .unwrap()
                .count(),
            1
        );
        assert!(dir
            .path()
            .join(format!("inspect-actions/{}.json", created.request_id))
            .is_file());
        let pending = pending_inspect_action_requests(dir.path(), PRINCIPAL).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["kind"], AGENT_PLAN_KIND);
        assert_eq!(pending[0]["steps"][0]["operation"], "status");
    }

    #[test]
    fn a15r_record_requires_the_exact_submitted_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut plan = status_plan(json!({}));
        plan["note"] = json!("plan note");
        plan["steps"][0]["note"] = json!("step note");

        let refused = create_pending_agent_plan_record(dir.path(), &context(), &plan, 11);
        assert!(refused.is_err());
        assert!(!dir.path().join("inspect-actions").exists());

        let exact =
            create_pending_agent_plan_record(dir.path(), &context(), &status_plan(json!({})), 11)
                .unwrap();
        assert!(dir
            .path()
            .join(format!("inspect-actions/{}.json", exact.request_id))
            .is_file());
    }

    #[test]
    fn a15r_preview_is_whole_or_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stored =
            create_pending_agent_plan_record(dir.path(), &context(), &status_plan(json!({})), 1)
                .unwrap();
        let binding = stored.request_binding.unwrap();
        assert!(!binding.truncated);
        assert_eq!(binding.preview, bound_body(json!({})));

        let refused = tempfile::tempdir().unwrap();
        let oversize = create_pending_agent_plan_record(
            refused.path(),
            &context(),
            &status_plan(json!({ "pad": "x".repeat(2000) })),
            2,
        )
        .unwrap_err();
        assert!(oversize.to_string().contains("refused rather than cut"));
        assert!(!refused.path().join("inspect-actions").exists());
    }

    #[test]
    fn a15r_plan_fails_closed_on_multiple_steps_or_runtime_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let two_steps = json!({
            "steps": [
                { "scheme": "availability", "operation": "status" },
                { "scheme": "availability", "operation": "status" },
            ],
        });
        assert!(create_pending_agent_plan_record(dir.path(), &context(), &two_steps, 1).is_err());
        let metadata = status_plan(json!({ "_runtime_invocation": {} }));
        assert!(create_pending_agent_plan_record(dir.path(), &context(), &metadata, 1).is_err());
        assert!(!dir.path().join("inspect-actions").exists());
    }

    #[test]
    fn a15r_record_refuses_an_empty_or_padded_context() {
        let dir = tempfile::tempdir().unwrap();
        let plan = status_plan(json!({}));
        let padded = AgentPlanContext {
            principal_id: " person:owner",
            ..context()
        };
        let empty = AgentPlanContext {
            session_id: "",
            ..context()
        };
        let no_requester = AgentPlanContext {
            requester_id: "",
            ..context()
        };
        for bad in [padded, empty, no_requester] {
            let refused = create_pending_agent_plan_record(dir.path(), &bad, &plan, 1).unwrap_err();
            assert!(refused.to_string().contains("trimmed principal"));
        }
        assert!(!dir.path().join("inspect-actions").exists());
    }
}
