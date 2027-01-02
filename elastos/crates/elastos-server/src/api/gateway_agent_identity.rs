//! What an owner changes about who an agent is: its name, and a stolen key.
use super::super::gateway_inspect_actions;
use super::*;
use crate::agents::CreateRequest;

pub(in crate::api::gateway) async fn agents_create(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    agents_response(agents_owner(&state, &headers).and_then(|owner| {
        let request: CreateRequest = agents_request(&body)?;
        let admit = |agent_host: &str| {
            crate::agent_admission::verify_agent_host(&state.data_dir, agent_host)
        };
        crate::agents::create(&state.data_dir, &owner.caller(), &request, admit, now_ts())
    }))
}

/// Which installed apps an agent can be made from. It answers also while
/// agents are off, so the page can say beside the switch that there are none.
pub(in crate::api::gateway) async fn agents_apps(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    agents_response(agents_owner(&state, &headers).map(|_| {
        serde_json::json!({
            "apps": crate::agent_admission::installed_agent_apps(&state.data_dir),
        })
    }))
}

pub(in crate::api::gateway) async fn agents_list(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let owner = match agents_owner(&state, &headers) {
        Ok(owner) => owner,
        Err(error) => {
            return agents_response(Err(error) as anyhow::Result<serde_json::Value>);
        }
    };
    let _ = confirm_stopping_rows(&state.data_dir).await;
    let live = live_agents(&state.data_dir).await;
    agents_response((|| {
        let agents = crate::agents::list(&state.data_dir, &owner.caller())?;
        let mut rows = serde_json::json!(agents);
        // Beside each agent stands how far it is with what it was allowed.
        let owner_id = &owner.principal.principal_id;
        let mut notes = gateway_inspect_actions::agent_plan_notes(&state.data_dir, owner_id);
        for (row, agent) in rows.as_array_mut().into_iter().flatten().zip(&agents) {
            if let Some(note) = notes.remove(agent.agent_id.as_str()) {
                row["plan"] = serde_json::json!(note);
            }
            // An approved step can still finish after its guest ends.
            if live.contains(&agent.agent_id) {
                row["running"] = true.into();
            } else if !open_plan_sessions(&state.data_dir, &agent.agent_id).is_empty() {
                row["stopping"] = true.into();
            }
        }
        Ok(serde_json::json!({ "agents": rows }))
    })())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameRequest {
    agent_id: String,
    display_name: String,
}

pub(in crate::api::gateway) async fn agents_rename(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    agents_response(agents_owner(&state, &headers).and_then(|owner| {
        let request: RenameRequest = agents_request(&body)?;
        crate::agents::rename(
            &state.data_dir,
            &owner.caller(),
            &request.agent_id,
            &request.display_name,
            now_ts(),
        )
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExchangeKeyRequest {
    agent_id: String,
    step_up_token: String,
}

/// Exchanges a stolen key of one agent. The agent stays the same one and may
/// go on running: it never holds its key. What the earlier key signed and still
/// waits is closed, because nobody can approve it any more.
pub(in crate::api::gateway) async fn agents_exchange_key(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    agents_response(agents_owner(&state, &headers).and_then(|owner| {
        let request: ExchangeKeyRequest = agents_request(&body)?;
        let shown = crate::agents::exchange_key(
            &state.data_dir,
            &owner.caller(),
            &request.agent_id,
            now_ts(),
            || {
                gateway_identity_key::confirmed(
                    &state,
                    &headers,
                    &request.step_up_token,
                    gateway_identity_key::EXCHANGE_AGENT_KEY,
                    &serde_json::json!({ "agent_id": request.agent_id }),
                )
                .map_err(|error| Refused(error.to_string()).into())
            },
        )?;
        if let Err(error) = crate::api::gateway::close_agent_plans(
            &state.data_dir,
            &request.agent_id,
            "the agent's key was exchanged",
        ) {
            tracing::warn!("plans of an exchanged agent key stay listed: {error:#}");
        }
        crate::resource_bridge::notify_plan_waiters(Some(&state.data_dir));
        Ok(shown)
    }))
}
