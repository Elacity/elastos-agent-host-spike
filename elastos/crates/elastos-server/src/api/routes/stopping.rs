//! The routes that stop an app or an agent.

use super::*;

/// The body of `DELETE /api/capsules/:id`: an optional reason (M1-R A10-R).
/// A missing body, or a body naming no reason, keeps the earlier behaviour and
/// records the reason `user`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopRequest {
    #[serde(default)]
    pub(super) reason: Option<String>,
}

/// Stops a running activation. A detached agent is ended by its watcher with
/// `stopped: <reason>` as its cause, its pending requests denied by the
/// Runtime, and its entry kept for 60 s. `provider.stop` ends a guest in guest
/// code; the bridge's wait loop ends a guest inside a call.
///
/// An empty body is a stop with the reason `user`. Any other body is a
/// [`StopRequest`] or the stop is refused with `400 invalid_stop_request`,
/// and nothing is stopped. The answer is the entry as the stop left it: `200`
/// with the status and cause its one end recorded, the same answer for every
/// stop of that activation, or `202` if it has not ended within the stop's
/// wait.
pub async fn stop_capsule(
    Extension(runtime): Extension<Arc<Runtime>>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let parsed = if body.is_empty() {
        Ok(StopRequest::default())
    } else {
        serde_json::from_slice::<StopRequest>(&body)
    };
    let request = match parsed {
        Ok(request) => request,
        Err(error) => {
            let refusal =
                serde_json::json!({"error": "invalid_stop_request", "detail": error.to_string()});
            return (StatusCode::BAD_REQUEST, Json(refusal)).into_response();
        }
    };
    let reason = request
        .reason
        .map(|reason| reason.trim().to_string())
        .filter(|reason| !reason.is_empty())
        .unwrap_or_else(|| "user".to_string());
    match runtime.stop_capsule_with_reason(&id, &reason).await {
        Ok(Some(info)) => {
            // One hold of the plan lock. A live row, or an effect that can
            // still land, is stopping: the names are copied and stay in the
            // book. Stopped is said only once the row has ended and nothing
            // is in flight, and that answer is the one that removes the names.
            let ended = info.ended_at.is_some() && !info.has_a_run_left();
            capsule_stop_response(
                info.id,
                info.name,
                info.status,
                info.session_id,
                (info.cause, info.wipe_failed),
                info.bundle_cid,
                runtime.plan_stop_decision(&id, ended),
            )
        }
        Ok(None) => {
            // The registry row can be gone after its retention while an
            // effect is still landing, or while a step resolved as unknown
            // after that row left. That Stop still names the outcome. A row
            // that left with nothing in the plan book is not found.
            let decision = runtime.plan_stop_decision(&id, true);
            if !decision.stopping && decision.unknown_steps.is_empty() {
                (StatusCode::NOT_FOUND, format!("Capsule {} not found", id)).into_response()
            } else {
                capsule_stop_response(
                    id.clone(),
                    id.clone(),
                    if decision.stopping {
                        "stopping".to_string()
                    } else {
                        "stopped".to_string()
                    },
                    id,
                    (None, false),
                    None,
                    decision,
                )
            }
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to stop capsule: {}", e),
        )
            .into_response(),
    }
}

/// Body of `POST /api/capsules/stop-agent`. The agent id is the principal
/// on the Runtime rows. A settle path that must end only the session its
/// own Start made also names that `session_id`; without it every live row
/// of the agent is stopped. A capsule name is not a field: an unknown field
/// is refused and nothing is stopped.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StopAgentRequest {
    pub(super) agent_id: String,
    #[serde(default)]
    pub(super) session_id: Option<String>,
}

#[derive(Serialize)]
pub(super) struct StoppedAgentBody {
    pub(super) session_id: String,
    pub(super) status: String,
    /// Whether this stop left `ended_at` set. The gateway's signed row says
    /// `ok` only when this is true and `status` is an ended status.
    pub(super) ended: bool,
}

#[derive(Serialize)]
pub(super) struct UnknownPlanStepBody {
    pub(super) session_id: String,
    pub(super) request_id: String,
    /// Always `unknown`. The record uses the same word. This is not done
    /// and it is not refused.
    pub(super) outcome: String,
}

#[derive(Serialize)]
pub(super) struct StopAgentResponse {
    pub(super) stopped: Vec<StoppedAgentBody>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) stopping: Vec<StoppedAgentBody>,
    /// Steps whose record is unknown. Stop names them and does not call them
    /// done or refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) unknown: Vec<UnknownPlanStepBody>,
    /// `stopped` when this call found the sessions already ended and did not
    /// stop a further row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) already: Option<String>,
}

pub(super) fn capsule_stop_response(
    body_id: String,
    name: String,
    status_text: String,
    session_id: String,
    // Why it ended, and whether a guest's files are still there.
    (cause, wipe_failed): (Option<String>, bool),
    bundle_cid: Option<String>,
    decision: crate::runtime::PlanStopDecision,
) -> axum::response::Response {
    let status = if decision.stopping {
        StatusCode::ACCEPTED
    } else if wipe_failed {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let answer = CapsuleInfoResponse {
        bundle_cid,
        id: body_id,
        name,
        status: if decision.stopping {
            "stopping".to_string()
        } else if status_text != "failed" && !decision.unknown_steps.is_empty() {
            "stopped".to_string()
        } else {
            status_text
        },
        session_id,
        cause,
        unknown_steps: decision.unknown_steps,
    };
    (status, Json(answer)).into_response()
}

pub(super) fn unknown_step_bodies(
    runtime: &Runtime,
    agent_id: &str,
    only_session: Option<&str>,
) -> Vec<UnknownPlanStepBody> {
    runtime
        .take_unknown_plan_steps(agent_id, only_session)
        .into_iter()
        .map(|step| UnknownPlanStepBody {
            session_id: step.session_id,
            request_id: step.request_id,
            outcome: "unknown".to_string(),
        })
        .collect()
}

pub(super) fn copy_unknown_step_bodies(
    runtime: &Runtime,
    agent_id: &str,
    only_session: Option<&str>,
) -> Vec<UnknownPlanStepBody> {
    runtime
        .copy_unknown_plan_steps(agent_id, only_session)
        .into_iter()
        .map(|step| UnknownPlanStepBody {
            session_id: step.session_id,
            request_id: step.request_id,
            outcome: "unknown".to_string(),
        })
        .collect()
}

pub(super) fn stopped_rows_for_unknown(unknown: &[UnknownPlanStepBody]) -> Vec<StoppedAgentBody> {
    let mut sessions: Vec<String> = unknown.iter().map(|step| step.session_id.clone()).collect();
    sessions.sort();
    sessions.dedup();
    sessions
        .into_iter()
        .map(|session_id| StoppedAgentBody {
            session_id,
            status: "stopped".to_string(),
            ended: true,
        })
        .collect()
}

/// Stops every live row whose principal is this agent. The start record is
/// checked before the row is stopped: a missing record, or one that names
/// another agent, is refused and that row stays up. The session's one end
/// writes the one audit, with the reason of that end, and then drops the
/// record. This route does not write a second one. A row is chosen by the
/// principal. The host's capsule name is not read.
pub async fn stop_agent_session(
    Extension(runtime): Extension<Arc<Runtime>>,
    Extension(_audit_log): Extension<Arc<AuditLog>>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let request = match serde_json::from_slice::<StopAgentRequest>(&body) {
        Ok(request) => request,
        Err(error) => {
            let refusal =
                serde_json::json!({"error": "invalid_stop_request", "detail": error.to_string()});
            return (StatusCode::BAD_REQUEST, Json(refusal)).into_response();
        }
    };
    let agent_id = request.agent_id;
    if agent_id.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "an agent stop needs an agent id".to_string(),
        )
            .into_response();
    }
    // This Stop's guard clears only its own token, including cancellation and panic.
    // Lock order, shared with retire and one live run: `begin_agent_stop`
    // takes `agent_launches`, then `stop_marks`. The live-run mutex is not
    // taken here. A Start admits `live_runs` only while it already holds
    // `agent_launches`.
    let _stop = runtime.begin_agent_stop(&agent_id).await;
    #[cfg(test)]
    {
        runtime.pause_before_stop_rows(&agent_id).await;
        if runtime.take_stop_panic_after_mark(&agent_id) {
            panic!("stop panicked after its mark");
        }
    }
    stop_collected_agent_rows(&runtime, &agent_id, request.session_id.as_deref()).await
}

/// `stopping` (202) while a plan effect of this agent can still land.
/// `stopped` is not said for that session.
///
/// The same holds for a session whose model run may still go on.
pub(super) async fn work_still_open(
    runtime: &Runtime,
    agent_id: &str,
    only_session: Option<&str>,
) -> Option<axum::response::Response> {
    let mut sessions = runtime.inflight_plan_sessions(agent_id);
    if let Some(only) = only_session {
        sessions.retain(|session| session == only);
    }
    for session in runtime.agent_runs_left(agent_id).await {
        if only_session.is_none_or(|only| only == session) && !sessions.contains(&session) {
            sessions.push(session);
        }
    }
    // A landing effect keeps the names in the book. Only a stopped answer
    // removes them.
    let unknown = if sessions.is_empty() {
        unknown_step_bodies(runtime, agent_id, only_session)
    } else {
        copy_unknown_step_bodies(runtime, agent_id, only_session)
    };
    if sessions.is_empty() && unknown.is_empty() {
        return None;
    }
    if sessions.is_empty() {
        return Some(
            (
                StatusCode::OK,
                Json(StopAgentResponse {
                    stopped: stopped_rows_for_unknown(&unknown),
                    stopping: Vec::new(),
                    unknown,
                    already: None,
                }),
            )
                .into_response(),
        );
    }
    Some(
        (
            StatusCode::ACCEPTED,
            Json(StopAgentResponse {
                stopped: Vec::new(),
                stopping: sessions
                    .into_iter()
                    .map(|session_id| StoppedAgentBody {
                        session_id,
                        status: "stopping".to_string(),
                        ended: false,
                    })
                    .collect(),
                unknown,
                already: None,
            }),
        )
            .into_response(),
    )
}

/// Reads and stops rows after the per-agent stopping flag is set.
/// `only_session` is the settle path of a Start: keep only that row, so an
/// earlier session of the same agent, which already has its own completion
/// row, stays up. `None` stops every live row of the agent.
pub(crate) async fn stop_collected_agent_rows(
    runtime: &Runtime,
    agent_id: &str,
    only_session: Option<&str>,
) -> axum::response::Response {
    let mut ids = runtime.live_sessions_for_agent(agent_id).await;
    if let Some(session_id) = only_session {
        ids.retain(|id| id == session_id);
    }
    #[cfg(test)]
    runtime.pause_before_stop_rows(agent_id).await;
    if ids.is_empty() {
        if let Some(response) = work_still_open(runtime, agent_id, only_session).await {
            return response;
        }
        return (
            StatusCode::NOT_FOUND,
            format!("agent {agent_id} has no running session"),
        )
            .into_response();
    }
    let mut ready = Vec::new();
    let mut refusal: Option<&'static str> = None;
    for id in &ids {
        let Some(info) = runtime.get_capsule(id).await else {
            continue;
        };
        if info.ended_at.is_some() {
            continue;
        }
        match runtime.agent_session(id).await {
            Some(record) if record.agent_id == agent_id => ready.push(id.clone()),
            Some(_) => {
                refusal = Some("agent session record names a different agent");
            }
            None => {
                refusal = Some("agent session has no start record");
            }
        }
    }
    if ready.is_empty() {
        // A 409 is this call's answer. An earlier unknown step does not
        // replace it, and this call does not take those names.
        if let Some(reason) = refusal {
            return (StatusCode::CONFLICT, reason.to_string()).into_response();
        }
        if let Some(response) = work_still_open(runtime, agent_id, only_session).await {
            return response;
        }
        return (
            StatusCode::OK,
            Json(StopAgentResponse {
                stopped: Vec::new(),
                stopping: Vec::new(),
                unknown: Vec::new(),
                already: Some("stopped".to_string()),
            }),
        )
            .into_response();
    }
    let mut stopped = Vec::with_capacity(ready.len());
    let mut stopping = Vec::new();
    for id in ready {
        let matches = runtime
            .agent_session(&id)
            .await
            .is_some_and(|record| record.agent_id == agent_id);
        if !matches {
            if let Some(info) = runtime.get_capsule(&id).await {
                if info.has_a_run_left() {
                    stopping.push(StoppedAgentBody {
                        session_id: info.session_id,
                        status: "stopping".to_string(),
                        ended: false,
                    });
                } else {
                    stopped.push(StoppedAgentBody {
                        session_id: info.session_id,
                        status: info.status,
                        ended: info.ended_at.is_some(),
                    });
                }
            }
            continue;
        }
        let info = match runtime.stop_capsule_with_reason(&id, "owner").await {
            Ok(Some(info)) => {
                runtime.note_agent_stop_requested(agent_id);
                info
            }
            Ok(None) => continue,
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to stop agent session: {error}"),
                )
                    .into_response();
            }
        };
        let goes_on = info.ended_at.is_none() || info.has_a_run_left();
        if goes_on || runtime.plan_effect_inflight(&id) {
            stopping.push(StoppedAgentBody {
                session_id: info.session_id,
                status: "stopping".to_string(),
                ended: false,
            });
        } else {
            stopped.push(StoppedAgentBody {
                session_id: info.session_id,
                status: info.status,
                ended: true,
            });
        }
    }
    // A session whose row already ended is absent from the live list, and its
    // effect can still be landing. Name that session here. The answer is 202
    // while any such effect remains.
    for session_id in runtime.inflight_plan_sessions(agent_id) {
        if only_session.is_some_and(|only| only != session_id) {
            continue;
        }
        if stopping.iter().any(|row| row.session_id == session_id) {
            continue;
        }
        if let Some(pos) = stopped.iter().position(|row| row.session_id == session_id) {
            stopped.remove(pos);
        }
        stopping.push(StoppedAgentBody {
            session_id,
            status: "stopping".to_string(),
            ended: false,
        });
    }
    // A session whose model run may still go on is absent from the live list.
    // Name that session here. The answer is 202 while any such run remains.
    for session_id in runtime.agent_runs_left(agent_id).await {
        if only_session.is_some_and(|only| only != session_id) {
            continue;
        }
        if stopping.iter().any(|row| row.session_id == session_id) {
            continue;
        }
        if let Some(pos) = stopped.iter().position(|row| row.session_id == session_id) {
            stopped.remove(pos);
        }
        stopping.push(StoppedAgentBody {
            session_id,
            status: "stopping".to_string(),
            ended: false,
        });
    }
    // A session named in stopping is not also named in stopped.
    stopped.retain(|row| {
        !stopping
            .iter()
            .any(|stopping_row| stopping_row.session_id == row.session_id)
    });
    // While anything is still stopping, the names stay in the book for the
    // Stop that later says stopped.
    let unknown = if stopping.is_empty() {
        unknown_step_bodies(runtime, agent_id, only_session)
    } else {
        copy_unknown_step_bodies(runtime, agent_id, only_session)
    };
    if stopped.is_empty() && stopping.is_empty() {
        stopped = stopped_rows_for_unknown(&unknown);
    }
    let already = (stopped.is_empty() && stopping.is_empty() && unknown.is_empty())
        .then(|| "stopped".to_string());
    let status = if stopping.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    (
        status,
        Json(StopAgentResponse {
            stopped,
            stopping,
            unknown,
            already,
        }),
    )
        .into_response()
}
