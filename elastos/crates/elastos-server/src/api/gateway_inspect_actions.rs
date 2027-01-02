use super::*;

#[path = "gateway_inspect_actions/agent_plan.rs"]
mod agent_plan;
#[path = "gateway_inspect_actions/binding.rs"]
mod binding;
#[path = "gateway_inspect_actions/plan_steps.rs"]
mod plan_steps;
#[path = "gateway_inspect_actions/store.rs"]
mod store;

use binding::{
    inspect_action_request_binding, inspect_action_request_id, inspect_action_request_nonce,
};
use store::{
    claim_pending_inspect_action_record, read_inspect_action_record, write_inspect_action_record,
    InspectActionRequestRecord, AGENT_PLAN_KIND, INSPECT_ACTION_KIND, INSPECT_ACTION_SCHEMA,
};

pub(super) use plan_steps::agent_plan_notes;
use plan_steps::plain_plan;
#[cfg(all(test, unix))]
pub(crate) use plan_steps::PlanNote;
pub(crate) use plan_steps::{
    model_answer, note_refused_plan, open_named_owner_file, plan_asks_model, plan_model, PlanFile,
    ASK_MODEL,
};

/// The one entry point an agent's Bus submission uses: write the pending
/// agent plan record and return it. The record's principal is the owner, so
/// it is the owner's to read and decide; the agent is its requester. Every
/// identity is the caller's Runtime context; the submitted plan cannot name
/// one. `offer` is the owner's model, for a plan that asks one. Nothing here
/// runs a step.
pub(crate) fn submit_signed_agent_plan(
    data_dir: &FsPath,
    identities: (&str, &str, &str, &str),
    plan: &serde_json::Value,
    offer: Option<&serde_json::Value>,
    now: u64,
) -> anyhow::Result<serde_json::Value> {
    let (principal_id, requester_id, capsule_id, session_id) = identities;
    let context = agent_plan::AgentPlanContext {
        principal_id,
        requester_id,
        capsule_id,
        session_id,
    };
    let envelope = agent_plan::sign_agent_plan(data_dir, &context, plan, now)?;
    submit_pending_agent_plan_with_envelope(data_dir, identities, plan, Some(envelope), offer, now)
}

/// A plan as `submit_signed_agent_plan` makes it. A row about the store may
/// name an agent that does not exist; nobody signs that plan, so it can never
/// be approved.
#[cfg(test)]
pub(crate) fn submit_pending_agent_plan(
    data_dir: &FsPath,
    owner_id: &str,
    requester_id: &str,
    capsule_id: &str,
    session_id: &str,
    plan: &serde_json::Value,
    now: u64,
) -> anyhow::Result<serde_json::Value> {
    let identities = (owner_id, requester_id, capsule_id, session_id);
    let agents = crate::agents::agent_file_path(data_dir)?.exists();
    if agents
        && matches!(
            crate::agents::live_agent_did(data_dir, owner_id, requester_id),
            Ok(Some(_))
        )
    {
        return submit_signed_agent_plan(data_dir, identities, plan, None, now);
    }
    submit_pending_agent_plan_with_envelope(data_dir, identities, plan, None, None, now)
}

fn submit_pending_agent_plan_with_envelope(
    data_dir: &FsPath,
    (owner_id, requester_id, capsule_id, session_id): (&str, &str, &str, &str),
    plan: &serde_json::Value,
    agent_envelope: Option<serde_json::Value>,
    offer: Option<&serde_json::Value>,
    now: u64,
) -> anyhow::Result<serde_json::Value> {
    let context = agent_plan::AgentPlanContext {
        principal_id: owner_id,
        requester_id,
        capsule_id,
        session_id,
    };
    let model = offer
        .map(|offer| {
            plan_steps::ChosenModel::of_offer(offer)
                .ok_or_else(|| anyhow::anyhow!("this Home's model does not say what it is"))
        })
        .transpose()?;
    let mut records = agent_plan::create_pending_agent_plan_records(
        data_dir,
        &context,
        plan,
        agent_envelope,
        model.as_ref(),
        now,
    )?;
    if records.len() > 1 {
        let ids: Vec<&str> = records.iter().map(|one| one.request_id.as_str()).collect();
        return Ok(serde_json::json!({
            "schema": INSPECT_ACTION_SCHEMA,
            "status": "pending",
            "plan_id": ids[0],
            "request_ids": ids,
            "steps": records.iter().map(|one| &one.request).collect::<Vec<_>>(),
            "id": records[0].id,
            "principal_id": records[0].principal_id,
            "requester_id": records[0].requester_id,
            "created_at": now,
        }));
    }
    let record = records.remove(0);
    let mut body = serde_json::json!({
        "schema": INSPECT_ACTION_SCHEMA,
        "status": "pending",
        "request_id": record.request_id,
        "id": record.id,
        "operation": record.operation,
        "request": record.request,
        "plan": record.plan,
        "request_binding": record.request_binding,
        "principal_id": record.principal_id,
        "requester_id": record.requester_id,
        "created_at": record.created_at,
    });
    if let Some(envelope) = record.agent_envelope {
        body["agent_envelope"] = envelope;
    }
    Ok(body)
}

pub(super) async fn gateway_inspect_action_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request: &serde_json::Value,
) -> Response {
    match create_inspect_action_request(state, context, request).await {
        Ok(record) => Json(serde_json::json!({
            "schema": INSPECT_ACTION_SCHEMA,
            "status": "pending",
            "request_id": record.request_id,
            "id": record.id,
            "operation": record.operation,
            "plan": record.plan,
            "request_binding": record.request_binding,
        }))
        .into_response(),
        Err(err) => gateway_provider_error_response("inspect", err),
    }
}

pub(super) fn append_inspect_action_notifications(
    notifications: &mut HomeNotificationsSummary,
    requests: Vec<serde_json::Value>,
) {
    let mut plans = std::collections::BTreeSet::new();
    for request in &requests {
        if request.get("kind").and_then(serde_json::Value::as_str) == Some(AGENT_PLAN_KIND) {
            // The steps of one plan share one card.
            let Some(plan) = request["part"]["plan_id"].as_str() else {
                append_agent_plan_notification(notifications, &[request]);
                continue;
            };
            if plans.insert(plan.to_string()) {
                let same = |other: &&serde_json::Value| other["part"]["plan_id"] == plan;
                let steps: Vec<_> = requests.iter().filter(same).collect();
                append_agent_plan_notification(notifications, &steps);
            }
            continue;
        }
        let request_id = request
            .get("request_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let target = request
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("inspect target");
        let operation = request
            .get("operation")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("provider operation");
        let created_at = request
            .get("created_at")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_else(now_ts);
        let request_hash = request
            .pointer("/request_binding/sha256")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let request_hash_short = request_hash
            .get(..12)
            .filter(|value| !value.is_empty())
            .unwrap_or("unbound");
        let gate_summary = inspect_action_gate_summary(request.get("plan"));
        let body = match gate_summary {
            Some(summary) => format!(
                say!("server.system_requests_approval_to_run_operation_on_2"),
                operation = operation,
                target = target,
                request_hash_short = request_hash_short,
                summary = summary
            ),
            None => format!(
                say!("server.system_requests_approval_to_run_operation_on"),
                operation = operation,
                target = target,
                request_hash_short = request_hash_short
            ),
        };
        notifications.unread_count += 1;
        notifications.attention_count += 1;
        notifications.entries.push(HomeNotificationEntrySummary {
            requesting_origin: None,
            id: format!("inspect-action-request:{request_id}"),
            source_app: SYSTEM_CAPSULE_ID.to_string(),
            kind: "inspect_action_request".to_string(),
            title: say!("server.runtime_action_request").to_string(),
            body,
            action_ref: Some(HomeNotificationActionSummary {
                app: INBOX_CAPSULE_ID.to_string(),
                action_id: format!("inspect-approve-request:{request_id}"),
            }),
            severity: "attention".to_string(),
            read: false,
            created_at,
            passkey_approval: false,
            step_up_request: None,
            ..Default::default()
        });
    }
}

/// One Inbox card for a pending agent plan: every step that waits for the
/// owner, the gate preview, the full binding hash and the exact binding the
/// click sends back. The owner alone approves it; a writing step says it needs
/// a fresh passkey.
fn append_agent_plan_notification(
    notifications: &mut HomeNotificationsSummary,
    requests: &[&serde_json::Value],
) {
    let Some(request) = requests.first() else {
        return;
    };
    let request_id = request
        .get("request_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let target = request
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("agent plan");
    let created_at = request
        .get("created_at")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_else(now_ts);
    let agent = request
        .get("requester_name")
        .and_then(serde_json::Value::as_str);
    let plain = plain_plan(requests);
    let title = match (agent, &plain, requests.len()) {
        (Some(agent), Some(_), 1) if request["steps"][0]["operation"] == "write" => {
            format!("{agent} asks to write a file")
        }
        (Some(agent), _, 1) => format!("{agent} asks you to approve a step"),
        (Some(agent), _, steps) => format!("{agent} asks you to approve {steps} steps"),
        (None, ..) => format!(say!("server.agent_plan_for_target"), target = target),
    };
    let mut lines = plain.unwrap_or_default();
    for request in requests {
        let first = request["part"]["number"].as_u64().unwrap_or(1);
        let steps = request["steps"].as_array().cloned().unwrap_or_default();
        for (step, number) in steps.iter().zip(first..) {
            let step = serde_json::to_string(step).unwrap_or_default();
            lines.push(format!("Step {number}: {step}"));
        }
        if let Some(summary) = inspect_action_gate_summary(request.get("plan")) {
            lines.push(summary);
        }
        let sha256 = request
            .pointer("/request_binding/sha256")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        lines.push(format!(
            say!("server.binding_sha256_sha256"),
            sha256 = sha256
        ));
    }
    notifications.unread_count += 1;
    notifications.attention_count += 1;
    let bindings = requests.iter().map(|one| one["request_binding"].clone());
    notifications.entries.push(HomeNotificationEntrySummary {
        id: format!("agent-plan-request:{request_id}"),
        source_app: INBOX_CAPSULE_ID.to_string(),
        kind: AGENT_PLAN_KIND.to_string(),
        title,
        body: lines.join("\n"),
        action_ref: Some(HomeNotificationActionSummary {
            app: INBOX_CAPSULE_ID.to_string(),
            action_id: format!("agent-plan-approve-request:{request_id}"),
        }),
        request_binding: request.get("request_binding").cloned(),
        step_bindings: match requests.len() {
            1 => Vec::new(),
            _ => bindings.collect(),
        },
        severity: "attention".to_string(),
        read: false,
        created_at,
        ..Default::default()
    });
}

fn inspect_action_gate_summary(plan: Option<&serde_json::Value>) -> Option<String> {
    let plan = plan?;
    let mut parts = Vec::new();
    let capabilities = plan
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|capability| {
                    let resource = capability
                        .get("resource")
                        .and_then(serde_json::Value::as_str)?
                        .trim();
                    if resource.is_empty() {
                        return None;
                    }
                    let actions = capability
                        .get("actions")
                        .and_then(serde_json::Value::as_array)
                        .map(|actions| {
                            actions
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::trim)
                                .filter(|value| !value.is_empty())
                                .take(3)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if actions.is_empty() {
                        Some(format!(
                            say!("server.capability_resource"),
                            resource = resource
                        ))
                    } else {
                        Some(format!(
                            say!("server.capability_resource_actions"),
                            resource = resource,
                            actions = actions.join(", ")
                        ))
                    }
                })
                .take(2)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    parts.extend(capabilities);
    let audits = plan
        .get("audit_events")
        .and_then(serde_json::Value::as_array)
        .map(|events| {
            events
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .take(3)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !audits.is_empty() {
        parts.push(format!("Audit {}", audits.join(", ")));
    }
    (!parts.is_empty())
        .then(|| format!(say!("server.gate_preview_parts"), parts = parts.join(". ")))
}

pub(super) fn pending_inspect_action_requests(
    data_dir: &FsPath,
    principal_id: &str,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut rows = store::pending_inspect_action_requests(data_dir, principal_id)?;
    if crate::agents::owner_is_admin_now(data_dir, principal_id).ok() != Some(true) {
        rows.retain(|row| row.get("kind").and_then(|kind| kind.as_str()) != Some(AGENT_PLAN_KIND));
    }
    Ok(rows)
}

pub(super) async fn approve_inspect_action_request(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    request_id: &str,
    step_up_token: &str,
) -> anyhow::Result<String> {
    let (mut record, request_binding) =
        claim_bound_pending_inspect_action(state, context, request_id, "approving")?;
    let registry = state
        .provider_registry
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("inspect provider unavailable"))?;
    let current_plan = registry
        .send_raw(
            "inspect",
            &serde_json::json!({
                "op": "plan",
                "id": record.id,
                "operation": record.operation,
            }),
        )
        .await?;
    if current_plan
        .get("status")
        .and_then(serde_json::Value::as_str)
        != Some("ok")
        || current_plan.get("data") != Some(&record.plan)
    {
        let message = say!("server.inspector_action_request_is_no_longer_pending");
        record.status = "stale".to_string();
        record.error = Some(message.to_string());
        record.result = Some(current_plan);
        record.updated_at = now_ts();
        write_inspect_action_record(&state.data_dir, &record)?;
        append_provider_effect_audit(
            &state.data_dir,
            ProviderEffectAuditInput {
                capsule_id: INBOX_CAPSULE_ID,
                event_type: "inspect.action.stale",
                principal_id: context.principal_id(),
                session_id: context.session_id(),
                request_id,
                result: "stale",
                reason: "Inspector action authority changed before Inbox approval",
            },
        )?;
        anyhow::bail!(message);
    }
    if let Err(err) = consume_passkey_step_up_token(
        &state.data_dir,
        step_up_token,
        launch,
        180,
        "inspect.approve",
        &serde_json::json!({ "request_id": record.request_id }),
    ) {
        record.status = "pending".to_string();
        record.updated_at = now_ts();
        write_inspect_action_record(&state.data_dir, &record)?;
        return Err(err);
    }
    let response = registry
        .send_raw(
            "inspect",
            &serde_json::json!({
                "op": "dispatch_approved",
                "id": record.id,
                "operation": record.operation,
                "request": record.request,
                "request_binding": request_binding,
            }),
        )
        .await?;
    if response.get("status").and_then(serde_json::Value::as_str) == Some("ok") {
        if let Err(message) = validate_inspect_dispatch_result(&response, &request_binding) {
            record.status = "failed".to_string();
            record.error = Some(message.clone());
            record.result = Some(serde_json::json!({
                "status": "error",
                "code": "result_binding_mismatch",
                "message": message,
                "provider_result": response,
                "request_binding": request_binding,
            }));
            record.updated_at = now_ts();
            write_inspect_action_record(&state.data_dir, &record)?;
            append_provider_effect_audit(
                &state.data_dir,
                ProviderEffectAuditInput {
                    capsule_id: INBOX_CAPSULE_ID,
                    event_type: "inspect.action.failed",
                    principal_id: context.principal_id(),
                    session_id: context.session_id(),
                    request_id,
                    result: "failed",
                    reason: "Inspector action result did not match its exact request binding",
                },
            )?;
            anyhow::bail!("Inspector action result did not match its exact request binding");
        }
        record.status = "completed".to_string();
        record.result = Some(response.clone());
        record.updated_at = now_ts();
        write_inspect_action_record(&state.data_dir, &record)?;
        append_provider_effect_audit(
            &state.data_dir,
            ProviderEffectAuditInput {
                capsule_id: INBOX_CAPSULE_ID,
                event_type: "inspect.action.completed",
                principal_id: context.principal_id(),
                session_id: context.session_id(),
                request_id,
                result: "completed",
                reason: "Approved Inspector action through Inbox",
            },
        )?;
        return Ok(say!("server.approved_and_dispatched_inspector_action").to_string());
    }
    let message = response
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Inspector action dispatch failed")
        .to_string();
    record.status = "failed".to_string();
    record.error = Some(message.clone());
    record.result = Some(response);
    record.updated_at = now_ts();
    write_inspect_action_record(&state.data_dir, &record)?;
    append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: INBOX_CAPSULE_ID,
            event_type: "inspect.action.failed",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "failed",
            reason: "Approved Inspector action dispatch failed through Inbox",
        },
    )?;
    anyhow::bail!(message);
}

/// Refuses a card that this person cannot decide any more.
fn refuse_closed_plan(data_dir: &FsPath, request_id: &str, caller: &str) -> anyhow::Result<()> {
    if plan_owner_lost_admin(data_dir, request_id, caller)? {
        anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
    }
    if let Some(block) = agent_plan_approval_block(data_dir, request_id) {
        anyhow::bail!(block);
    }
    if let Ok(record) = read_inspect_action_record(data_dir, request_id) {
        if record.kind == AGENT_PLAN_KIND && record.status == "pending" {
            if plan_is_overdue(&record, now_ts()) {
                anyhow::bail!("agent plan is expired and cannot be approved");
            }
            if let Some(part) = &record.part {
                let steps = store::load_plan_steps(data_dir, &part.plan_id)?;
                let earlier = steps.iter().take(part.number - 1);
                let ended = steps.len() == part.of
                    && earlier.into_iter().all(|step| step.status == "completed");
                if part.waits || !ended {
                    anyhow::bail!(say!("server.this_step_cannot_be_approved_yet_the_one"));
                }
            }
        }
    }
    Ok(())
}

/// Approve the exact card the owner saw: owner alone, one fresh passkey, one claim.
pub(super) fn approve_agent_plan_request(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    request_id: &str,
    card_binding: &serde_json::Value,
    step_up_token: Option<&str>,
) -> anyhow::Result<String> {
    refuse_closed_plan(&state.data_dir, request_id, context.principal_id())?;
    claim_shown_steps(
        state,
        launch,
        context,
        std::slice::from_ref(card_binding),
        &[request_id],
        &serde_json::json!({ "request_id": request_id }),
        step_up_token,
    )?;
    Ok(say!("server.approved_agent_plan_the_step_is_ready_for").to_string())
}

/// Approve every step that the card shows with one fresh passkey. The passkey
/// is for exactly these steps. Nothing is done unless all of them are approved.
pub(super) fn approve_whole_agent_plan(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    request_id: &str,
    card_bindings: &serde_json::Value,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    refuse_closed_plan(&state.data_dir, request_id, context.principal_id())?;
    let plan_id = plan_of_step(&state.data_dir, request_id)
        .ok_or_else(|| anyhow::anyhow!("this agent plan has one step"))?;
    let steps = store::load_plan_steps(&state.data_dir, &plan_id)?;
    let waiting: Vec<&str> = steps
        .iter()
        .filter(|step| step.status == "pending")
        .map(|step| step.request_id.as_str())
        .collect();
    let cards = card_bindings.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let named = cards.iter().map(|card| card["request_id"].as_str());
    if waiting.first() != Some(&request_id) || !waiting.iter().copied().map(Some).eq(named) {
        anyhow::bail!(say!("server.this_card_cannot_be_approved_the_plan_has"));
    }
    let claimed = claim_shown_steps(
        state,
        launch,
        context,
        cards,
        &waiting,
        &serde_json::json!({ "request_id": request_id, "steps": waiting }),
        step_up_token,
    );
    if claimed.is_err() {
        // Nothing was approved: the whole card can be tried again. Otherwise
        // the plan ends here, because its steps belong together.
        let steps = store::load_plan_steps(&state.data_dir, &plan_id)?;
        let untouched = |step: &InspectActionRequestRecord| {
            step.status == "pending" || step.status == "completed"
        };
        if !steps.iter().all(untouched) {
            end_plan(&state.data_dir, &plan_id, "not_sent");
        }
    }
    claimed
}

/// Claims the steps of one card in their order. The passkey is spent once,
/// with the first of them.
fn claim_shown_steps(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    context: &HomeLaunchTokenContext,
    cards: &[serde_json::Value],
    request_ids: &[&str],
    passkey_for: &serde_json::Value,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    let mut spent = false;
    for (request_id, card) in request_ids.iter().zip(cards) {
        store::claim_pending_agent_plan_for_owner(
            &state.data_dir,
            request_id,
            context.principal_id(),
            context.root().kind() == Some(crate::auth::PrincipalKind::Human),
            card,
            now_ts(),
            |record, audit_first| {
                if audit_first {
                    agent_plan::check_agent_signature(&state.data_dir, record)?;
                }
                if !spent {
                    let token = step_up_token.ok_or_else(|| {
                        anyhow::anyhow!("fresh passkey is required to approve an agent plan")
                    })?;
                    consume_passkey_step_up_token(
                        &state.data_dir,
                        token,
                        launch,
                        180,
                        "agent_plan.approve",
                        passkey_for,
                    )?;
                    spent = true;
                }
                if audit_first {
                    append_agent_plan_decision_audit(
                        &state.data_dir,
                        record,
                        "agent.plan.approved",
                        "approved",
                    )
                    .map_err(|error| {
                        super::inbox_audit_refusal(error, say!("server.a_fresh_passkey_is_needed"))
                    })?;
                }
                Ok(())
            },
        )?;
    }
    crate::resource_bridge::notify_plan_waiters(Some(&state.data_dir));
    Ok(())
}

/// The plan of more than one step that this step belongs to.
pub(super) fn plan_of_step(data_dir: &FsPath, request_id: &str) -> Option<String> {
    let record = read_inspect_action_record(data_dir, request_id).ok()?;
    Some(record.part?.plan_id)
}

/// Does the approved steps of a plan one after another, without anybody
/// waiting for it. `true`: after them Home asks about a next step. `Err`: the
/// plan ended before it began.
pub(super) fn begin_agent_plan(
    data_dir: &FsPath,
    owner_id: &str,
    plan_id: &str,
) -> anyhow::Result<bool> {
    // Home asks about the steps that are left after the approved ones. Until
    // then nobody can answer them, so their time to answer does not run.
    let waits = store::update_pending_steps(data_dir, plan_id, |step| {
        step.part.as_mut().is_some_and(|part| {
            part.waits = true;
            true
        })
    });
    let asks_next = waits.inspect_err(|_| end_plan(data_dir, plan_id, "not_sent"))?;
    let (dir, owner, plan) = (
        data_dir.to_path_buf(),
        owner_id.to_string(),
        plan_id.to_string(),
    );
    tokio::spawn(async move {
        let steps = tokio::spawn({
            let (dir, owner, plan) = (dir.clone(), owner.clone(), plan.clone());
            async move { do_approved_steps(&dir, &owner, &plan).await }
        });
        if steps.await.is_err() {
            end_plan(&dir, &plan, "not_sent");
        }
    });
    Ok(asks_next)
}

/// Each step is claimed, checked and settled as a plan with one step is. After
/// the last approved step Home asks about the next one, now with what the
/// earlier steps found. A step that did not work is the last one.
async fn do_approved_steps(data_dir: &FsPath, owner_id: &str, plan_id: &str) {
    loop {
        let steps = store::load_plan_steps(data_dir, plan_id).unwrap_or_default();
        let is_open =
            |step: &InspectActionRequestRecord| agent_plan::agent_plan_is_open(&step.status);
        let Some(at) = steps.iter().position(is_open) else {
            break;
        };
        let step = &steps[at];
        if steps[..at].iter().any(|step| step.status != "completed") {
            break;
        }
        if step.status == "pending" {
            // No question about a plan that a lock or a stop has ended.
            if crate::resource_bridge::kept_plan_step_is_over(&step.request_id) {
                return end_plan(data_dir, plan_id, "instance ended");
            }
            let now = now_ts();
            let asked = store::update_pending_steps(data_dir, plan_id, |step| {
                plan_steps::show_found(step, now)
            });
            if asked.is_ok() {
                return;
            }
            break;
        }
        if step.status != "approved" {
            break;
        }
        let _ = dispatch_claimed_agent_plan(data_dir, owner_id, &step.request_id).await;
        let after = read_inspect_action_record(data_dir, &step.request_id);
        if after.is_ok_and(|after| after.status == "approved") {
            break;
        }
    }
    end_plan(data_dir, plan_id, "not_sent");
}

/// Closes what is left of a plan and forgets what its steps found.
fn end_plan(data_dir: &FsPath, plan_id: &str, outcome: &str) {
    let closed = store::close_pending_agent_plans(data_dir, outcome, now_ts(), true, |record| {
        let part = record.part.as_ref();
        part.is_some_and(|part| part.plan_id == plan_id)
    });
    if let Err(error) = closed.and_then(|closed| finish_closed_plans(closed, data_dir)) {
        tracing::warn!("the rest of an agent plan was not closed cleanly: {error:#}");
    }
    plan_steps::forget_found(plan_id);
}

pub(super) fn settle_agent_plans_lost_before_start(data_dir: &FsPath) -> anyhow::Result<()> {
    store::settle_agent_plans_lost_before_start(data_dir, now_ts())
}

/// A pending plan lives this long from `created_at`, the same bound as a
/// pending ask. The guest repeats the 30s host park until this life ends.
pub(crate) const PLAN_DECISION_SECS: u64 = 300;

/// Whether nobody answered this card in time. A step of a plan that Home asks
/// about later has its time from then on, and none while an earlier step runs.
fn plan_is_overdue(record: &InspectActionRequestRecord, now: u64) -> bool {
    let part = record.part.as_ref();
    if part.is_some_and(|part| part.waits) {
        return false;
    }
    let asked_at = part.and_then(|part| part.asked_at);
    now.saturating_sub(asked_at.unwrap_or(record.created_at)) >= PLAN_DECISION_SECS
}

/// The caller owns this plan and is not an admin now. Nothing is written.
fn plan_owner_lost_admin(
    data_dir: &FsPath,
    request_id: &str,
    caller: &str,
) -> anyhow::Result<bool> {
    let person = crate::auth::stored_principal_record(data_dir, caller)
        .ok()
        .flatten()
        .is_some_and(|record| record.kind == crate::auth::PrincipalKind::Human);
    if !person {
        return Ok(false);
    }
    Ok(!crate::agents::owner_is_admin_now(data_dir, caller)?
        && read_inspect_action_record(data_dir, request_id)
            .is_ok_and(|record| record.kind == AGENT_PLAN_KIND && record.principal_id == caller))
}

/// Why this plan cannot be approved, or nothing when it is still pending.
pub(crate) fn agent_plan_approval_block(data_dir: &FsPath, request_id: &str) -> Option<String> {
    let current = read_inspect_action_record(data_dir, request_id).ok()?;
    const CLOSED: &[&str] = &[
        "instance ended",
        "denied",
        "expired",
        "agents off",
        "agent off",
        "stopped",
        "unresolved",
        "not_sent",
        "stale",
        "owner demoted",
        "passkey revoked",
    ];
    if current.kind == AGENT_PLAN_KIND && CLOSED.contains(&current.status.as_str()) {
        Some(format!(
            "agent plan is {} and cannot be approved",
            current.status
        ))
    } else {
        None
    }
}

fn append_agent_plan_decision_audit(
    data_dir: &FsPath,
    record: &InspectActionRequestRecord,
    event_type: &str,
    result: &str,
) -> anyhow::Result<()> {
    #[cfg(test)]
    if super::gateway_tests::seams::take_grant_fault(data_dir, false) {
        anyhow::bail!(
            "failed to write {}/auth-state.json: injected agent plan approval audit failure",
            data_dir.display()
        );
    }
    append_provider_effect_audit(
        data_dir,
        ProviderEffectAuditInput {
            capsule_id: &record.id,
            event_type,
            principal_id: &record.principal_id,
            session_id: &record.session_id,
            request_id: &record.request_id,
            result,
            reason: result,
        },
    )
}

fn finish_closed_plans(
    records: Vec<InspectActionRequestRecord>,
    data_dir: &FsPath,
) -> anyhow::Result<()> {
    for record in &records {
        crate::resource_bridge::forget_one_agent_plan_authority(&record.request_id);
        if let Some(part) = &record.part {
            plan_steps::forget_found(&part.plan_id);
        }
    }
    if !records.is_empty() {
        crate::resource_bridge::notify_plan_waiters(Some(data_dir));
    }
    let mut failed = None;
    for record in &records {
        if let Err(error) =
            append_agent_plan_decision_audit(data_dir, record, "agent.plan.closed", &record.status)
        {
            failed.get_or_insert(error);
            continue;
        }
        if let Err(error) = store::mark_plan_audit_recorded(data_dir, &record.request_id) {
            failed.get_or_insert(error);
        }
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Close this instance's pending plans as `outcome` in the same step that
/// settles its asks. An `instance ended` plan cannot be approved.
pub(crate) fn close_instance_plans(
    data_dir: &FsPath,
    capsule_id: &str,
    outcome: &str,
) -> anyhow::Result<usize> {
    let closed = store::close_pending_agent_plans(data_dir, outcome, now_ts(), false, |record| {
        record.id == capsule_id
    })?;
    let count = closed.len();
    finish_closed_plans(closed, data_dir)?;
    Ok(count)
}

pub(crate) fn close_agent_plans(
    data_dir: &FsPath,
    agent_id: &str,
    outcome: &str,
) -> anyhow::Result<usize> {
    let closed = store::close_pending_agent_plans(data_dir, outcome, now_ts(), false, |record| {
        record.requester_id.as_deref() == Some(agent_id)
    })?;
    let count = closed.len();
    finish_closed_plans(closed, data_dir)?;
    Ok(count)
}

/// Close this owner's pending and in-flight plans as `outcome`.
pub(crate) fn close_owner_open_plans(
    data_dir: &FsPath,
    agent_id: &str,
    outcome: &str,
) -> anyhow::Result<usize> {
    let closed = store::close_pending_agent_plans(data_dir, outcome, now_ts(), true, |record| {
        record.requester_id.as_deref() == Some(agent_id)
    })?;
    let count = closed.len();
    finish_closed_plans(closed, data_dir)?;
    Ok(count)
}

pub(crate) fn close_home_plans(data_dir: &FsPath, outcome: &str) -> anyhow::Result<usize> {
    let closed = store::close_pending_agent_plans(data_dir, outcome, now_ts(), false, |_| true)?;
    let count = closed.len();
    finish_closed_plans(closed, data_dir)?;
    Ok(count)
}

pub(crate) fn deny_agent_plan_request(
    data_dir: &FsPath,
    owner_id: &str,
    request_id: &str,
) -> anyhow::Result<String> {
    if plan_owner_lost_admin(data_dir, request_id, owner_id)? {
        anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
    }
    // A no to one step is a no to the rest of its plan, which builds on it.
    let plan_id = plan_of_step(data_dir, request_id);
    let closed = store::close_pending_agent_plans(data_dir, "denied", now_ts(), false, |record| {
        let part = record.part.as_ref().filter(|part| !part.waits);
        record.principal_id == owner_id
            && (record.request_id == request_id
                || part.is_some_and(|part| Some(&part.plan_id) == plan_id.as_ref()))
    })?;
    if closed.is_empty() {
        anyhow::bail!("agent plan is not pending");
    }
    finish_closed_plans(closed, data_dir).map_err(|error| {
        super::inbox_audit_refusal(
            error,
            say!("server.this_denial_is_signed_the_next_time_home"),
        )
    })?;
    Ok(say!("server.denied_agent_plan").to_string())
}

/// Pending plans older than [`PLAN_DECISION_SECS`] close as `expired`.
pub(crate) fn expire_pending_agent_plans(data_dir: &FsPath) -> anyhow::Result<usize> {
    let now = now_ts();
    let closed = store::close_pending_agent_plans(data_dir, "expired", now, false, |record| {
        plan_is_overdue(record, now)
    })?;
    let count = closed.len();
    finish_closed_plans(closed, data_dir)?;
    Ok(count)
}

/// A dispatch that started, and whose confirmation never arrived, is settled
/// from the test provider when that provider can name the step. No product
/// provider can answer "did this step happen" today, so a step the test
/// provider does not name is `unresolved` and is not dispatched again.
#[cfg(unix)]
pub(crate) fn reconcile_lost_plan_receipts(data_dir: &FsPath) -> anyhow::Result<usize> {
    expire_pending_agent_plans(data_dir)?;
    let records = store::load_agent_plan_records(data_dir)?;
    let mut settled = 0;
    for record in records {
        if record.status != "started" {
            continue;
        }
        let outcome = test_provider_step_outcome(&record.request_id)
            .unwrap_or_else(|| "unresolved".to_string());
        let mut updated =
            store::set_agent_plan_status(data_dir, &record.request_id, &outcome, now_ts())?;
        crate::resource_bridge::forget_one_agent_plan_authority(&record.request_id);
        append_agent_plan_dispatch_audit(data_dir, &updated, &outcome)?;
        updated.audit_recorded = true;
        store::write_inspect_action_record(data_dir, &updated)?;
        crate::resource_bridge::notify_plan_waiters(Some(data_dir));
        settled += 1;
    }
    Ok(settled)
}

#[cfg(all(test, unix))]
static TEST_PROVIDER_STEPS: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, unix))]
pub(crate) fn note_test_provider_step(step_id: &str, outcome: &str) {
    let mut steps = TEST_PROVIDER_STEPS
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    steps
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(step_id.to_string(), outcome.to_string());
}

#[cfg(unix)]
fn test_provider_step_outcome(step_id: &str) -> Option<String> {
    #[cfg(test)]
    {
        TEST_PROVIDER_STEPS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .and_then(|steps| steps.get(step_id).cloned())
    }
    #[cfg(not(test))]
    {
        let _ = step_id;
        None
    }
}

/// The spawned dispatch owns this. `finish` is called once a settlement was
/// attempted. A drop before that, including a panic after the caller's future
/// was dropped, stores unknown and resolves the flight.
struct UnsettledDispatch {
    data_dir: std::path::PathBuf,
    record: InspectActionRequestRecord,
    request_id: String,
    finished: bool,
}

impl UnsettledDispatch {
    fn finish(&mut self) {
        self.finished = true;
    }
}

impl Drop for UnsettledDispatch {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        // A parked flight is not part of this value. Take it here so a
        // cancelled task does not leave the guard in the map.
        drop(crate::resource_bridge::take_parked_plan_guard(
            &self.request_id,
        ));
        let record = self.record.clone();
        // This guard drops first when the task panics, and its row is the one
        // terminal row, so it names the panic.
        let code = if std::thread::panicking() {
            "dispatch_panic"
        } else {
            "dispatch_lost"
        };
        let _ = settle_agent_plan_dispatch(
            &self.data_dir,
            record,
            "unknown",
            serde_json::json!({"status": "unknown", "code": code}),
        );
        crate::runtime::resolve_unknown_plan_effect(&self.request_id);
        let request_id = self.request_id.clone();
        crate::resource_bridge::refuse_abandoned_plan_grant(&request_id);
        // The grant table is process memory. A live runtime finishes the
        // revoke later. With no runtime, the mark and the stored unknown
        // are the whole end: this process is not going to spend it.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                crate::resource_bridge::revoke_abandoned_plan_grant(&request_id).await;
            });
        }
    }
}

/// Drops an unsettled dispatch. A row calls this on a thread with no runtime.
#[cfg(all(test, unix))]
pub(crate) fn drop_unsettled_dispatch_for_test(data_dir: &FsPath, request_id: &str) {
    let record = read_inspect_action_record(data_dir, request_id).expect("the plan record");
    let _cleanup = UnsettledDispatch {
        data_dir: data_dir.to_path_buf(),
        record,
        request_id: request_id.to_string(),
        finished: false,
    };
}

/// Claim the stored step, audit the claim, then let its settlement outlive the
/// Inbox request. A stopped process still leaves a one-way claim.
pub(in crate::api) async fn dispatch_approved_agent_plan(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request_id: &str,
) -> anyhow::Result<String> {
    dispatch_claimed_agent_plan(&state.data_dir, context.principal_id(), request_id).await
}

async fn dispatch_claimed_agent_plan(
    data_dir: &FsPath,
    owner_id: &str,
    request_id: &str,
) -> anyhow::Result<String> {
    let record = match store::claim_approved_agent_plan_for_dispatch(
        data_dir,
        request_id,
        owner_id,
        now_ts(),
    ) {
        Ok(record) => record,
        Err(err) => {
            if err.is::<store::AgentPlanClaimStale>() {
                let record = read_inspect_action_record(data_dir, request_id)?;
                append_agent_plan_dispatch_audit(data_dir, &record, "stale")?;
            }
            return Err(err);
        }
    };
    let data_dir = data_dir.to_path_buf();
    if let Err(err) = append_agent_plan_dispatch_audit(&data_dir, &record, "started") {
        let settled = settle_agent_plan_dispatch(
            &data_dir,
            record,
            "not_sent",
            serde_json::json!({"status": "not_sent", "code": "claim_audit_error"}),
        );
        let next = if settled.is_ok() {
            say!("server.this_step_was_not_sent")
        } else {
            say!("server.this_approval_is_settled_the_next_time_home")
        };
        return Err(super::inbox_audit_refusal(err, next));
    }
    let record_if_lost = record.clone();
    let data_dir_if_lost = data_dir.clone();
    let request_id = record.request_id.clone();
    // Built before the task is spawned, so a drop before the first poll
    // still settles the claim.
    let cleanup = UnsettledDispatch {
        data_dir: data_dir.clone(),
        record: record.clone(),
        request_id: request_id.clone(),
        finished: false,
    };
    #[cfg(all(test, unix))]
    let unpolled_id = request_id.clone();
    let task = tokio::spawn(async move {
        #[cfg(all(test, unix))]
        note_dispatch_was_polled(&request_id);
        let mut cleanup = cleanup;
        #[cfg(all(test, unix))]
        wait_plan_task_gate(&request_id).await;
        let response = tokio::time::timeout(plan_dispatch_wait(&request_id), async {
            if let Err(why) = agent_plan::check_agent_signature(&data_dir, &record) {
                crate::resource_bridge::forget_one_agent_plan_authority(&request_id);
                // An agent that was turned off or retired is named as that.
                let agent = record.requester_id.as_deref().unwrap_or_default();
                let code = match crate::agents::refuse_inactive_agent(&data_dir, agent) {
                    Ok(()) => agent_plan::refused_code(&why),
                    Err(_) => "agent_inactive",
                };
                return serde_json::json!({"type": "error", "code": code});
            }
            match plan_steps::filled_in(&record) {
                Ok(None) => {}
                Ok(Some(sent)) => {
                    crate::resource_bridge::fill_in_agent_plan_step(&request_id, sent);
                }
                Err(()) => {
                    crate::resource_bridge::forget_one_agent_plan_authority(&request_id);
                    return serde_json::json!({"type": "error", "code": "found_text_missing"});
                }
            }
            let mut response = crate::resource_bridge::dispatch_agent_plan_step(
                &record.request_id,
                &record.principal_id,
                record.requester_id.as_deref().unwrap_or_default(),
                &record.id,
                &record.session_id,
                &data_dir,
                &record.request,
            )
            .await;
            if response["result"]["status"] == "ok"
                && !plan_steps::keep_found(&record, &mut response["result"])
            {
                response["result"] =
                    serde_json::json!({"status": "error", "code": "not_usable_text"});
            }
            response
        })
        .await;
        let (status, result, guard) = match response {
            Ok(response)
                if response["type"] == "resource_result"
                    && response["result"]["status"]
                        .as_str()
                        .is_none_or(|status| status == "ok") =>
            {
                (
                    "completed",
                    response["result"].clone(),
                    crate::resource_bridge::take_parked_plan_guard(&request_id),
                )
            }
            Ok(response) if response["code"] == "provider_error" => (
                "unknown",
                serde_json::json!({"status": "unknown", "code": "provider_transport_error"}),
                crate::resource_bridge::take_parked_plan_guard(&request_id),
            ),
            Ok(response) if response["type"] == "resource_result" => (
                "failed",
                serde_json::json!({"status": "error", "code": plan_steps::failure_code(&record, &response["result"])}),
                crate::resource_bridge::take_parked_plan_guard(&request_id),
            ),
            Ok(response) => (
                "refused",
                serde_json::json!({"status": "refused", "code": response["code"].as_str().unwrap_or("authority_refused")}),
                crate::resource_bridge::take_parked_plan_guard(&request_id),
            ),
            Err(_) => {
                // The dispatch future is gone. The one-use grant does not stay.
                // A guard already parked is dropped here without release, so
                // the flight stays until this settlement records unknown.
                drop(crate::resource_bridge::take_parked_plan_guard(&request_id));
                crate::resource_bridge::revoke_abandoned_plan_grant(&request_id).await;
                (
                    "unknown",
                    serde_json::json!({"status": "unknown", "code": "provider_timeout"}),
                    None,
                )
            }
        };
        // The effect has returned. The record is still `dispatching` until the
        // settle below, and this guard still holds the flight. Stop cannot
        // answer stopped in this window. Release comes after the record write.
        #[cfg(all(test, unix))]
        crate::resource_bridge::pause_plan_dispatch_for_test(
            &request_id,
            crate::resource_bridge::PlanDispatchPoint::BeforeSettle,
        )
        .await;
        let settled = settle_agent_plan_dispatch(&data_dir, record, status, result);
        // A later drop must not write over a settlement this task already
        // attempted, including one whose record write did not land.
        cleanup.finish();
        if settled.is_err() || status == "unknown" {
            crate::runtime::resolve_unknown_plan_effect(&request_id);
        }
        if settled.is_ok() && status != "unknown" {
            if let Some(guard) = guard {
                guard.release();
            }
        }
        settled
    });
    #[cfg(all(test, unix))]
    if take_unpolled_dispatch(&unpolled_id) {
        task.abort();
    }
    match task.await {
        Ok(settled) => settled,
        Err(err) => {
            drop(crate::resource_bridge::take_parked_plan_guard(
                &record_if_lost.request_id,
            ));
            crate::resource_bridge::revoke_abandoned_plan_grant(&record_if_lost.request_id).await;
            let code = if err.is_cancelled() {
                "dispatch_cancelled"
            } else {
                "dispatch_panic"
            };
            let settled = settle_agent_plan_dispatch(
                &data_dir_if_lost,
                record_if_lost.clone(),
                "unknown",
                serde_json::json!({"status": "unknown", "code": code}),
            );
            if settled.is_ok() {
                crate::runtime::resolve_unknown_plan_effect(&record_if_lost.request_id);
            }
            settled
        }
    }
}

#[cfg(test)]
fn plan_dispatch_waits(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Duration>> {
    static WAITS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Duration>>,
    > = std::sync::OnceLock::new();
    WAITS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn plan_dispatch_wait(request_id: &str) -> std::time::Duration {
    #[cfg(test)]
    if let Some(wait) = plan_dispatch_waits()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(request_id)
        .copied()
    {
        return wait;
    }
    let _ = request_id;
    std::time::Duration::from_secs(120)
}

#[cfg(all(test, unix))]
pub(crate) fn set_plan_dispatch_wait_for_test(request_id: &str, wait: std::time::Duration) {
    plan_dispatch_waits()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(request_id.to_string(), wait);
}

#[cfg(all(test, unix))]
pub(crate) fn clear_plan_dispatch_wait_for_test(request_id: &str) {
    plan_dispatch_waits()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(request_id);
}

#[cfg(all(test, unix))]
struct PlanTaskGate {
    entered: std::sync::Arc<tokio::sync::Notify>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
fn plan_task_gates() -> &'static std::sync::Mutex<Vec<(String, PlanTaskGate)>> {
    static GATES: std::sync::OnceLock<std::sync::Mutex<Vec<(String, PlanTaskGate)>>> =
        std::sync::OnceLock::new();
    GATES.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// The spawned dispatch task waits here until the test releases it.
#[cfg(all(test, unix))]
pub(crate) struct PlanTaskPause {
    pub(crate) entered: std::sync::Arc<tokio::sync::Notify>,
    pub(crate) release: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(all(test, unix))]
pub(crate) fn arm_plan_task_gate(request_id: &str) -> PlanTaskPause {
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    plan_task_gates()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push((
            request_id.to_string(),
            PlanTaskGate {
                entered: std::sync::Arc::clone(&entered),
                release: std::sync::Arc::clone(&release),
            },
        ));
    PlanTaskPause { entered, release }
}

/// The next dispatch of this id aborts its task before the task is polled.
#[cfg(all(test, unix))]
pub(crate) fn arm_unpolled_dispatch(request_id: &str) {
    unpolled_dispatches()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(request_id.to_string());
}

#[cfg(all(test, unix))]
fn unpolled_dispatches() -> &'static std::sync::Mutex<Vec<String>> {
    static IDS: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Set when a spawned dispatch is polled. An abort before the first poll leaves it clear.
#[cfg(all(test, unix))]
fn dispatch_poll_marks() -> &'static std::sync::Mutex<Vec<String>> {
    static MARKS: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    MARKS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

#[cfg(all(test, unix))]
fn note_dispatch_was_polled(request_id: &str) {
    dispatch_poll_marks()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(request_id.to_string());
}

#[cfg(all(test, unix))]
pub(crate) fn dispatch_was_polled(request_id: &str) -> bool {
    dispatch_poll_marks()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .any(|id| id == request_id)
}

#[cfg(all(test, unix))]
fn take_unpolled_dispatch(request_id: &str) -> bool {
    let mut ids = unpolled_dispatches()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let Some(pos) = ids.iter().rposition(|id| id == request_id) else {
        return false;
    };
    ids.swap_remove(pos);
    true
}

#[cfg(all(test, unix))]
async fn wait_plan_task_gate(request_id: &str) {
    let gate = {
        let mut gates = plan_task_gates()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let pos = gates.iter().rposition(|(id, _)| id == request_id);
        pos.map(|pos| gates.swap_remove(pos).1)
    };
    if let Some(gate) = gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
}

#[cfg(all(test, unix))]
struct PlanSettleFault {
    data_dir: std::path::PathBuf,
    request_id: String,
    which: &'static str,
}

/// Faults for one Home and one request. Another Home's settle, and another
/// request's settle, do not take them.
#[cfg(all(test, unix))]
fn plan_settle_faults() -> &'static std::sync::Mutex<Vec<PlanSettleFault>> {
    static FAULTS: std::sync::OnceLock<std::sync::Mutex<Vec<PlanSettleFault>>> =
        std::sync::OnceLock::new();
    FAULTS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// The next settle of `request_id` in this Home fails at `which`: `"record"` or `"audit"`.
#[cfg(all(test, unix))]
pub(crate) fn arm_plan_settle_fault(data_dir: &FsPath, request_id: &str, which: &'static str) {
    arm_plan_settle_faults(data_dir, request_id, which, 1);
}

/// `count` failures of `which` for `request_id` in this Home, consumed one per attempt.
#[cfg(all(test, unix))]
pub(crate) fn arm_plan_settle_faults(
    data_dir: &FsPath,
    request_id: &str,
    which: &'static str,
    count: usize,
) {
    let mut faults = plan_settle_faults()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    for _ in 0..count {
        faults.push(PlanSettleFault {
            data_dir: data_dir.to_path_buf(),
            request_id: request_id.to_string(),
            which,
        });
    }
}

fn take_plan_settle_fault(data_dir: &FsPath, request_id: &str, which: &str) -> bool {
    #[cfg(all(test, unix))]
    {
        let mut faults = plan_settle_faults()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(pos) = faults.iter().rposition(|fault| {
            fault.data_dir.as_path() == data_dir
                && fault.request_id == request_id
                && fault.which == which
        }) {
            faults.swap_remove(pos);
            return true;
        }
    }
    let _ = (data_dir, request_id, which);
    false
}

fn settle_agent_plan_dispatch(
    data_dir: &FsPath,
    mut record: InspectActionRequestRecord,
    status: &str,
    result: serde_json::Value,
) -> anyhow::Result<String> {
    // The first terminal row stays; a late landing does not overwrite it.
    // An unknown record stays unknown, including when the new status is unknown.
    if let Ok(stored) = read_inspect_action_record(data_dir, &record.request_id) {
        if !matches!(
            stored.status.as_str(),
            "pending" | "approved" | "dispatching" | "started"
        ) {
            return Ok(format!(
                say!("server.agent_plan_dispatch_status"),
                status = stored.status
            ));
        }
    }
    // The stored record is the answer. A failed record write returns Err and
    // leaves the previous record, and the flight stays held. A failed audit
    // append does not change that answer: the record already states the
    // outcome, so this call still returns Ok.
    record.status = status.to_string();
    record.result = Some(result);
    record.updated_at = now_ts();
    record.audit_recorded = false;
    // Three attempts. A fault or a write error spends one. When none land,
    // the stored record stays as it was (still `dispatching` when the claim
    // is the last write) and the caller resolves the flight as unknown.
    let mut wrote = false;
    for _ in 0..3 {
        if take_plan_settle_fault(data_dir, &record.request_id, "record") {
            continue;
        }
        if write_inspect_action_record(data_dir, &record).is_ok() {
            wrote = true;
            break;
        }
    }
    if !wrote {
        anyhow::bail!("plan record write failed");
    }
    crate::resource_bridge::notify_plan_waiters(Some(data_dir));
    if take_plan_settle_fault(data_dir, &record.request_id, "audit") {
        tracing::warn!(
            "agent plan dispatch audit was not stored: injected plan audit write failure"
        );
    } else if let Err(err) = append_agent_plan_dispatch_audit(data_dir, &record, status) {
        tracing::warn!("agent plan dispatch audit was not stored: {err}");
    } else {
        record.audit_recorded = true;
        let _ = write_inspect_action_record(data_dir, &record);
    }
    if !matches!(status, "pending" | "approved" | "dispatching" | "started") {
        crate::resource_bridge::forget_one_agent_plan_authority(&record.request_id);
    }
    if let Some(said) = plan_steps::plan_files::said_after(&record) {
        return Ok(said.to_string());
    }
    Ok(format!(
        say!("server.agent_plan_dispatch_status"),
        status = status
    ))
}

/// Settle one plan through the dispatch writer, which notifies the park.
#[cfg(all(test, unix))]
pub(crate) fn settle_plan_through_dispatch_for_test(
    data_dir: &FsPath,
    request_id: &str,
    status: &str,
    result: serde_json::Value,
) -> anyhow::Result<String> {
    let record = read_inspect_action_record(data_dir, request_id)?;
    settle_agent_plan_dispatch(data_dir, record, status, result)
}

/// A second settlement after unknown. The stored record stays unknown.
#[cfg(all(test, unix))]
pub(crate) fn resettle_plan_for_test(
    data_dir: &FsPath,
    request_id: &str,
    status: &str,
) -> anyhow::Result<String> {
    let record = read_inspect_action_record(data_dir, request_id)?;
    settle_agent_plan_dispatch(
        data_dir,
        record,
        status,
        serde_json::json!({"status": status, "code": "late"}),
    )
}

fn append_agent_plan_dispatch_audit(
    data_dir: &FsPath,
    record: &InspectActionRequestRecord,
    status: &str,
) -> anyhow::Result<()> {
    #[cfg(test)]
    if status == "started" && super::gateway_tests::seams::take_grant_kind(data_dir, "started") {
        anyhow::bail!("injected agent plan dispatch audit failure");
    }
    let event_type = match status {
        "started" => "agent_plan.dispatch.started",
        "completed" => "agent_plan.dispatch.completed",
        "failed" => "agent_plan.dispatch.failed",
        "refused" => "agent_plan.dispatch.refused",
        "not_sent" => "agent_plan.dispatch.not_sent",
        "stale" => "agent_plan.dispatch.stale",
        "unresolved" => "agent_plan.dispatch.unresolved",
        _ => "agent_plan.dispatch.unknown",
    };
    append_provider_effect_audit(
        data_dir,
        ProviderEffectAuditInput {
            capsule_id: &record.id,
            event_type,
            principal_id: &record.principal_id,
            session_id: &record.session_id,
            request_id: &record.request_id,
            result: status,
            reason: if status == "started" {
                "Owner-approved agent plan claimed by Runtime"
            } else {
                "Owner-approved agent plan settled by Runtime"
            },
        },
    )
}

#[cfg(unix)]
#[cfg(test)]
pub(in crate::api::gateway) fn rebind_agent_plan_for_test(
    data_dir: &FsPath,
    request_id: &str,
) -> anyhow::Result<()> {
    let mut record = read_inspect_action_record(data_dir, request_id)?;
    record.request_binding = agent_plan::agent_plan_request_binding(&record);
    write_inspect_action_record(data_dir, &record)
}

pub(crate) fn agent_plan_result_for_requester(
    data_dir: &FsPath,
    request_id: &str,
    owner_id: &str,
    requester_id: &str,
    capsule_id: &str,
    session_id: &str,
) -> anyhow::Result<serde_json::Value> {
    let record = read_inspect_action_record(data_dir, request_id)?;
    if record.kind != AGENT_PLAN_KIND
        || record.principal_id != owner_id
        || record.requester_id.as_deref() != Some(requester_id)
        || record.id != capsule_id
        || record.session_id != session_id
    {
        anyhow::bail!("agent plan result belongs to a different requester or activation");
    }
    if !matches!(
        record.status.as_str(),
        "completed"
            | "failed"
            | "refused"
            | "unknown"
            | "unresolved"
            | "not_sent"
            | "stale"
            | "instance ended"
            | "denied"
            | "expired"
            | "agents off"
            | "stopped"
            | "agent off"
            | "owner demoted"
            | "passkey revoked"
    ) {
        anyhow::bail!("agent plan has no settled result");
    }
    let binding = record
        .request_binding
        .as_ref()
        .filter(|binding| agent_plan::agent_plan_request_binding(&record).as_ref() == Some(binding))
        .ok_or_else(|| anyhow::anyhow!("agent plan result binding is invalid"))?;
    Ok(serde_json::json!({
        "schema": "elastos.agent-plan.result/v1",
        "request_id": record.request_id,
        "status": record.status,
        "request_binding": binding,
        "dispatch_result": record.result,
    }))
}

pub(super) fn deny_inspect_action_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request_id: &str,
) -> anyhow::Result<String> {
    let (mut record, _) =
        claim_bound_pending_inspect_action(state, context, request_id, "denying")?;
    record.status = "denied".to_string();
    record.updated_at = now_ts();
    write_inspect_action_record(&state.data_dir, &record)?;
    append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: INBOX_CAPSULE_ID,
            event_type: "inspect.action.denied",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "denied",
            reason: "Denied Inspector action through Inbox",
        },
    )?;
    Ok(say!("server.denied_inspector_action").to_string())
}

pub(super) fn inspect_action_result_receipt(
    data_dir: &FsPath,
    request_id: &str,
) -> anyhow::Result<serde_json::Value> {
    let record = read_inspect_action_record(data_dir, request_id)?;
    if !matches!(record.status.as_str(), "completed" | "denied") {
        anyhow::bail!("Inspector action has no completed result");
    }
    let expected = inspect_action_request_binding(
        &record.request_id,
        &record.principal_id,
        &record.id,
        &record.operation,
        &record.plan,
        &record.request,
    );
    let binding = record
        .request_binding
        .filter(|binding| binding == &expected)
        .ok_or_else(|| anyhow::anyhow!("Inspector action result binding is invalid"))?;
    let dispatch_result = if record.status == "completed" {
        record.result.as_ref().and_then(|result| result.get("data"))
    } else {
        None
    };
    if record.status == "completed" {
        let provider_result = record
            .result
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Inspector action completed result is missing"))?;
        validate_inspect_dispatch_result(provider_result, &binding).map_err(anyhow::Error::msg)?;
    }
    Ok(serde_json::json!({
        "schema": "elastos.inspect.action-result/v1",
        "status": record.status,
        "request_id": record.request_id,
        "request_binding": binding,
        "dispatch_result": dispatch_result,
    }))
}

fn claim_bound_pending_inspect_action(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request_id: &str,
    claim_status: &str,
) -> anyhow::Result<(
    InspectActionRequestRecord,
    crate::esp_binding::EspRequestBinding,
)> {
    let mut record = claim_pending_inspect_action_record(
        &state.data_dir,
        request_id,
        context.principal_id(),
        claim_status,
        now_ts(),
    )?;
    let current = inspect_action_request_binding(
        &record.request_id,
        &record.principal_id,
        &record.id,
        &record.operation,
        &record.plan,
        &record.request,
    );
    let matches = record
        .request_binding
        .as_ref()
        .is_some_and(|stored| stored == &current)
        && record.request_id == request_id;
    if matches {
        return Ok((record, current));
    }

    let stored_request_id = record.request_id.clone();
    record.request_id = request_id.to_string();
    record.status = "stale".to_string();
    record.error = Some(
        "Inspector action request binding changed before Inbox approval or denial".to_string(),
    );
    record.result = Some(serde_json::json!({
        "status": "error",
        "code": "request_binding_changed",
        "expected": record.request_binding.clone(),
        "actual": current,
        "stored_request_id": stored_request_id,
    }));
    record.updated_at = now_ts();
    write_inspect_action_record(&state.data_dir, &record)?;
    append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: INBOX_CAPSULE_ID,
            event_type: "inspect.action.stale",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id,
            result: "stale",
            reason: "Inspector action request binding changed before Inbox approval or denial",
        },
    )?;
    anyhow::bail!("Inspector action request binding changed before Inbox approval or denial")
}

fn validate_inspect_dispatch_result(
    response: &serde_json::Value,
    expected: &crate::esp_binding::EspRequestBinding,
) -> Result<(), String> {
    if response.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Inspector action dispatch failed")
            .to_string());
    }
    let data = response
        .get("data")
        .ok_or_else(|| "Inspector action result is missing data".to_string())?;
    if data.get("schema").and_then(serde_json::Value::as_str)
        != Some("elastos.inspect.dispatch-result/v1")
    {
        return Err("Inspector action result has the wrong schema".to_string());
    }
    let actual = data
        .get("request_binding")
        .ok_or_else(|| "Inspector action result is missing its request binding".to_string())?;
    let actual: crate::esp_binding::EspRequestBinding = serde_json::from_value(actual.clone())
        .map_err(|err| format!("Inspector action result request binding is invalid: {err}"))?;
    if &actual != expected {
        return Err("Inspector action result request binding does not match".to_string());
    }
    if data.get("id").and_then(serde_json::Value::as_str) != Some(expected.capsule.as_str())
        || data.get("operation").and_then(serde_json::Value::as_str)
            != Some(expected.method.as_str())
    {
        return Err("Inspector action result target or method does not match".to_string());
    }
    let mut result_resources = data
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|capability| capability.get("resource"))
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect::<Vec<_>>();
    result_resources.sort();
    result_resources.dedup();
    if result_resources != expected.resources {
        return Err("Inspector action result resources do not match".to_string());
    }
    let provider_status = data
        .pointer("/provider_response/status")
        .and_then(serde_json::Value::as_str);
    if provider_status != Some("ok") {
        return Err("Inspector action provider result did not complete successfully".to_string());
    }
    let transfer = data
        .pointer("/provider_response/_runtime_transfer")
        .ok_or_else(|| {
            "Inspector action provider result is missing its Runtime receipt".to_string()
        })?;
    let target = data
        .get("target")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if transfer.get("schema").and_then(serde_json::Value::as_str)
        != Some("elastos.provider.transfer/v1")
        || transfer.get("source").and_then(serde_json::Value::as_str) != Some("inspect")
        || transfer.get("target").and_then(serde_json::Value::as_str) != Some(target)
        || transfer.get("op").and_then(serde_json::Value::as_str) != Some(expected.method.as_str())
        || transfer.get("status").and_then(serde_json::Value::as_str) != Some("completed")
    {
        return Err("Inspector action provider result Runtime receipt does not match".to_string());
    }
    Ok(())
}

async fn create_inspect_action_request(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    request: &serde_json::Value,
) -> anyhow::Result<InspectActionRequestRecord> {
    let registry = state
        .provider_registry
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("inspect provider unavailable"))?;
    let id = request
        .get("id")
        .or_else(|| request.get("capsule_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("inspect action request requires id"))?;
    let operation = request
        .get("operation")
        .or_else(|| request.get("provider_operation"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("inspect action request requires operation"))?;
    let provider_request = request
        .get("request")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    if !provider_request.is_object() {
        anyhow::bail!("inspect action request body must be a JSON object");
    }
    if provider_request.get("_runtime_invocation").is_some()
        || provider_request.get("_runtime_transfer").is_some()
    {
        anyhow::bail!("inspect action request must not predeclare runtime metadata");
    }
    if let Some(field) = provider_proxy_runtime_metadata_field(&provider_request) {
        anyhow::bail!("inspect action request must not predeclare Runtime metadata field {field}");
    }
    let plan = registry
        .send_raw(
            "inspect",
            &serde_json::json!({
                "op": "plan",
                "id": id,
                "operation": operation,
            }),
        )
        .await?;
    if plan.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        anyhow::bail!(
            "{}",
            plan.get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("inspect action planning failed")
        );
    }
    let now = now_ts();
    let nonce = inspect_action_request_nonce();
    let request_id = inspect_action_request_id(id, operation, now, &nonce);
    let request_binding = inspect_action_request_binding(
        &request_id,
        context.principal_id(),
        id,
        operation,
        &plan["data"],
        &provider_request,
    );
    let record = InspectActionRequestRecord {
        schema: INSPECT_ACTION_SCHEMA.to_string(),
        kind: INSPECT_ACTION_KIND.to_string(),
        request_id,
        principal_id: context.principal_id().to_string(),
        requester_id: None,
        session_id: context.session_id().to_string(),
        id: id.to_string(),
        operation: operation.to_string(),
        request: provider_request,
        plan: plan["data"].clone(),
        request_binding: Some(request_binding),
        status: "pending".to_string(),
        created_at: now,
        updated_at: now,
        result: None,
        error: None,
        audit_recorded: false,
        agent_envelope: None,
        part: None,
        model: None,
        owner_files: None,
    };
    write_inspect_action_record(&state.data_dir, &record)?;
    append_provider_effect_audit(
        &state.data_dir,
        ProviderEffectAuditInput {
            capsule_id: SYSTEM_CAPSULE_ID,
            event_type: "inspect.action.requested",
            principal_id: context.principal_id(),
            session_id: context.session_id(),
            request_id: &record.request_id,
            result: "pending",
            reason: "System requested Inspector action approval",
        },
    )?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esp_dispatch_result_requires_the_exact_request_and_runtime_receipt() {
        let binding = crate::esp_binding::esp_request_binding(
            "inspect-act-test",
            "person:test",
            "capsule:exit-provider",
            None,
            "status",
            ["elastos://exit/*".to_string()],
            &serde_json::json!({ "probe": true }),
        );
        let valid = serde_json::json!({
            "status": "ok",
            "data": {
                "schema": "elastos.inspect.dispatch-result/v1",
                "id": "capsule:exit-provider",
                "target": "exit",
                "operation": "status",
                "request_binding": binding,
                "capabilities": [{ "resource": "elastos://exit/*", "actions": ["read"] }],
                "provider_response": {
                    "status": "ok",
                    "data": { "status": "ready" },
                    "_runtime_transfer": {
                        "schema": "elastos.provider.transfer/v1",
                        "source": "inspect",
                        "target": "exit",
                        "op": "status",
                        "status": "completed"
                    }
                }
            }
        });
        assert!(validate_inspect_dispatch_result(&valid, &binding).is_ok());

        for (field, replacement) in [
            ("request_id", serde_json::json!("inspect-act-other")),
            ("principal", serde_json::json!("person:other")),
            ("capsule", serde_json::json!("capsule:other")),
            ("interface", serde_json::json!("elastos.other")),
            ("method", serde_json::json!("other")),
            ("resources", serde_json::json!(["elastos://other/*"])),
            ("sha256", serde_json::json!("00".repeat(32))),
        ] {
            let mut mutated = valid.clone();
            mutated["data"]["request_binding"][field] = replacement;
            assert!(
                validate_inspect_dispatch_result(&mutated, &binding).is_err(),
                "accepted mutated result binding field {field}"
            );
        }

        for pointer in [
            "/data/id",
            "/data/operation",
            "/data/capabilities/0/resource",
            "/data/provider_response/status",
            "/data/provider_response/_runtime_transfer/target",
            "/data/provider_response/_runtime_transfer/op",
            "/data/provider_response/_runtime_transfer/status",
        ] {
            let mut mutated = valid.clone();
            *mutated.pointer_mut(pointer).unwrap() = serde_json::json!("unrelated");
            assert!(
                validate_inspect_dispatch_result(&mutated, &binding).is_err(),
                "accepted unrelated result at {pointer}"
            );
        }
    }

    #[cfg(unix)]
    const PLAN_PRINCIPAL: &str = "person:owner";
    #[cfg(unix)]
    const PLAN_REQUESTER: &str = "agent:v2:planrequester";
    #[cfg(unix)]
    const PLAN_CAPSULE: &str = "capsule:agent-host";
    #[cfg(unix)]
    const PLAN_SESSION: &str = "session:agent-1";

    #[cfg(unix)]
    fn plan_context() -> agent_plan::AgentPlanContext<'static> {
        agent_plan::AgentPlanContext {
            principal_id: PLAN_PRINCIPAL,
            requester_id: PLAN_REQUESTER,
            capsule_id: PLAN_CAPSULE,
            session_id: PLAN_SESSION,
        }
    }

    #[cfg(unix)]
    fn status_plan(request: serde_json::Value) -> serde_json::Value {
        let step = stored_step(request);
        serde_json::json!({ "steps": [step] })
    }

    #[cfg(unix)]
    fn stored_step(request: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "scheme": "availability",
            "operation": "status",
            "request": request,
        })
    }

    #[cfg(unix)]
    fn expected_binding(
        request_id: &str,
        request: serde_json::Value,
    ) -> crate::esp_binding::EspRequestBinding {
        crate::esp_binding::esp_request_binding(
            request_id,
            PLAN_PRINCIPAL,
            PLAN_CAPSULE,
            None,
            "status",
            ["elastos://availability/status".to_string()],
            &serde_json::json!({
                "owner": PLAN_PRINCIPAL,
                "requester": PLAN_REQUESTER,
                "session": PLAN_SESSION,
                "step": stored_step(request),
            }),
        )
    }

    #[cfg(unix)]
    fn agent_plan_cards(dir: &std::path::Path) -> Vec<HomeNotificationEntrySummary> {
        let pending = store::pending_inspect_action_requests(dir, PLAN_PRINCIPAL).unwrap();
        let mut notifications = HomeNotificationsSummary::default();
        append_inspect_action_notifications(&mut notifications, pending);
        notifications.entries
    }

    #[cfg(unix)]
    #[test]
    fn a15r_inbox_card_shows_every_stored_step_and_the_full_binding_hash() {
        let dir = tempfile::tempdir().unwrap();
        let body = serde_json::json!({
            "principal": "person:other",
            "capsule": "capsule:impostor",
        });
        let record = agent_plan::create_pending_agent_plan_record(
            dir.path(),
            &plan_context(),
            &status_plan(body.clone()),
            41,
        )
        .unwrap();
        let expected = expected_binding(&record.request_id, body);
        assert_eq!(record.request_binding.as_ref(), Some(&expected));

        let cards = agent_plan_cards(dir.path());
        assert_eq!(cards.len(), 1);
        let card = &cards[0];
        assert_eq!(card.kind, AGENT_PLAN_KIND);
        assert_eq!(card.id, format!("agent-plan-request:{}", record.request_id));
        assert_eq!(
            card.action_ref
                .as_ref()
                .map(|action| action.action_id.as_str()),
            Some(format!("agent-plan-approve-request:{}", record.request_id).as_str()),
            "the owner's card carries the one approve action"
        );
        assert_eq!(
            card.request_binding.as_ref(),
            Some(&serde_json::json!(expected)),
            "the card carries the exact binding its click sends back"
        );
        assert_eq!(expected.sha256.len(), 64);
        assert!(card.body.contains(&expected.sha256), "{}", card.body);
        assert!(
            card.body.contains(
                r#"{"operation":"status","request":{"capsule":"capsule:impostor","principal":"person:other"},"scheme":"availability"}"#
            ),
            "{}",
            card.body
        );
        assert!(
            card.body
                .contains("Gate preview: Capability elastos://availability/status: read"),
            "{}",
            card.body
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_to_write_a_file_is_told_in_plain_words_above_its_exact_step() {
        let write = |path: &str, content: &[u8]| {
            serde_json::json!({
                "scheme": "localhost",
                "operation": "write",
                "request": { "path": path, "content": content },
            })
        };
        let mine = "localhost://UsersAI/self/Documents/summary.md";
        let step = write(mine, "Sold: 7\nWrites: \"nothing\"".as_bytes());
        let request = |steps: serde_json::Value| {
            serde_json::json!({
                "kind": AGENT_PLAN_KIND, "request_id": "plan-1", "id": "component-1",
                "requester_name": "Research helper", "steps": steps,
                "request_binding": { "sha256": "ab".repeat(32) }, "created_at": 41,
            })
        };
        let card = |steps: serde_json::Value| {
            let mut shown = HomeNotificationsSummary::default();
            append_inspect_action_notifications(&mut shown, vec![request(steps)]);
            shown.entries.remove(0)
        };
        let told = card(serde_json::json!([step]));
        assert_eq!(told.title, "Research helper asks to write a file");
        // The agent's text stays one quoted line, so it cannot pass for the card's words.
        let lines: Vec<_> = told.body.lines().collect();
        assert_eq!(
            lines[..2],
            [
                r#"Writes: "Documents/summary.md" in the agent's own folder. A file with this name is replaced."#,
                r#"Text: "Sold: 7\nWrites: \"nothing\"""#,
            ]
        );
        assert_eq!(lines[2], format!("Step 1: {step}"));
        assert_eq!(
            lines.last().copied(),
            Some(format!("Binding sha256: {}", "ab".repeat(32)).as_str())
        );
        let owner = card(serde_json::json!([write(
            "localhost://Users/self/Documents/a.md",
            b"x"
        )]));
        assert!(
            owner.body.starts_with(r#"Writes: "a.md" in Documents. "#),
            "{}",
            owner.body
        );
        let read = serde_json::json!({
            "steps": [{
                "scheme": "localhost",
                "operation": "read",
                "request": { "path": "localhost://Users/self/Documents/Q4/report-a.txt" },
            }],
        });
        let ask = serde_json::json!({
            "steps": [{
                "scheme": "model",
                "operation": "ask",
                "request": { "question": "Sum up.", "from_steps": [1] },
            }],
            "model": {
                "offer_id": "away",
                "title": "Away",
                "operation": "text.generate",
                "outside": true,
                "leaves_home": true,
                "messages": false,
            },
        });
        let lines = plain_plan(&[&read, &ask]).unwrap();
        assert!(
            lines
                .iter()
                .any(|line| line == "This text leaves this Home."),
            "{lines:?}"
        );
        // Not surely a name Home uses: the card gives the whole address.
        for path in [
            "localhost://UsersAI/self/../other/a.md",
            "localhost://UsersAI/self/%2e%2e/a.md",
        ] {
            let told = card(serde_json::json!([write(path, b"x")]));
            assert!(
                told.body.starts_with(&format!("Writes: {path:?}. ")),
                "{}",
                told.body
            );
        }
        let told = card(serde_json::json!([write(mine, &[0xff, 0])]));
        assert!(told.body.contains("Content: 2 bytes that are no text"));
        // What these words would not say in full is shown as it is.
        let mut more = step.clone();
        more["request"]["mode"] = serde_json::json!("append");
        let mut other = step.clone();
        other["operation"] = serde_json::json!("delete");
        for steps in [
            serde_json::json!([more]),
            serde_json::json!([other]),
            serde_json::json!([step, step]),
        ] {
            let told = card(steps);
            assert_eq!(told.title, "Research helper asks you to approve a step");
            assert!(told.body.starts_with("Step 1: "), "{}", told.body);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a15r_plan_changed_after_storing_shows_the_new_hash() {
        let dir = tempfile::tempdir().unwrap();
        let record = agent_plan::create_pending_agent_plan_record(
            dir.path(),
            &plan_context(),
            &status_plan(serde_json::json!({ "principal": "person:other" })),
            42,
        )
        .unwrap();
        let stored_hash = record.request_binding.as_ref().unwrap().sha256.clone();
        let first = agent_plan_cards(dir.path());
        assert_eq!(first.len(), 1);
        assert!(first[0].body.contains(&stored_hash));

        let mut changed =
            store::read_inspect_action_record(dir.path(), &record.request_id).unwrap();
        changed.request["request"]["principal"] = serde_json::json!("person:changed");
        store::write_inspect_action_record(dir.path(), &changed).unwrap();

        let expected = expected_binding(
            &record.request_id,
            serde_json::json!({ "principal": "person:changed" }),
        );
        assert_ne!(expected.sha256, stored_hash);
        let second = agent_plan_cards(dir.path());
        assert_eq!(second.len(), 1);
        assert!(
            second[0].body.contains(&expected.sha256),
            "{}",
            second[0].body
        );
        assert!(!second[0].body.contains(&stored_hash), "{}", second[0].body);
    }

    #[cfg(unix)]
    #[test]
    fn a15r_over_long_plan_is_refused_not_cut() {
        let dir = tempfile::tempdir().unwrap();
        let record = agent_plan::create_pending_agent_plan_record(
            dir.path(),
            &plan_context(),
            &status_plan(serde_json::json!({})),
            43,
        )
        .unwrap();
        let mut oversize =
            store::read_inspect_action_record(dir.path(), &record.request_id).unwrap();
        oversize.request["request"]["pad"] = serde_json::json!("x".repeat(2000));
        store::write_inspect_action_record(dir.path(), &oversize).unwrap();
        assert!(agent_plan_cards(dir.path()).is_empty());

        let whole = agent_plan::create_pending_agent_plan_record(
            dir.path(),
            &plan_context(),
            &status_plan(serde_json::json!({})),
            44,
        )
        .unwrap();
        let cards = agent_plan_cards(dir.path());
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].id,
            format!("agent-plan-request:{}", whole.request_id)
        );
        assert!(!cards
            .iter()
            .any(|card| card.id.ends_with(&record.request_id)));
    }
}

#[cfg(test)]
#[test]
fn method_examples_helper_plan() {
    use crate::api::method_examples::{check_output, descriptor};
    let method = descriptor("helper", "task.plan");
    let steps = &method["input_schema"]["properties"]["steps"]["examples"][0];
    let dir = tempfile::tempdir().unwrap();
    let model = serde_json::json!({"id":"example","title":"Example","operation":"generate"});
    let answer = submit_pending_agent_plan_with_envelope(
        dir.path(),
        ("owner", "agent", "helper", "session"),
        &serde_json::json!({"steps":steps}),
        None,
        Some(&model),
        1,
    )
    .unwrap();
    assert_eq!(&answer["steps"], steps);
    check_output("helper/task.plan", &[answer]);
}
