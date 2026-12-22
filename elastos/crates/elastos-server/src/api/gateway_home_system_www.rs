use super::*;
use crate::carrier::web_gateway_policy::TooManyGateways;
use crate::carrier_www::{get_policy, set_policy_if, InvalidPolicy, Policy};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    enabled: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    allowed_hosts: Option<Vec<String>>,
    #[serde(default)]
    step_up_token: String,
}

fn owner(home: &FsPath, headers: &HeaderMap) -> Result<(), StatusCode> {
    gateway_home_system_ai_provider::require_system_passkey_admin(home, headers)
        .ok()
        .filter(|c| c.root().kind() == Some(crate::auth::PrincipalKind::Human))
        .map(|_| ())
        .ok_or(StatusCode::FORBIDDEN)
}

fn view(p: Policy) -> Json<serde_json::Value> {
    Json(serde_json::json!({"enabled":p.enabled,"allowed_hosts":p.allowed_hosts,"can_change":true}))
}

pub(super) async fn read(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    owner(&state.data_dir, &headers)?;
    get_policy(&state.data_dir)
        .map(view)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

pub(super) async fn save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<impl IntoResponse, StatusCode> {
    let home = &state.data_dir;
    owner(home, &headers)?;
    let intent = serde_json::json!({"enabled":change.enabled,"allowed_hosts":change.allowed_hosts});
    let proof = &change.step_up_token;
    set_policy_if(home, change.enabled, change.allowed_hosts, || {
        let Ok(launch) = require_home_launch_token_binding(home, &headers, &[SYSTEM_CAPSULE_ID])
        else {
            return Ok(false);
        };
        if owner(home, &headers).is_err() {
            return Ok(false);
        }
        match consume_passkey_step_up_token(home, proof, &launch, 180, "system.www.set", &intent) {
            Ok(()) => Ok(true),
            // A passkey refusal stays a 403. Only a failure reading or writing
            // Home records is a storage problem the owner must hear about.
            Err(error) if error.root_cause().is::<std::io::Error>() => Err(error),
            Err(_) => Ok(false),
        }
    })
    .map_err(|error| {
        if error.is::<InvalidPolicy>() {
            StatusCode::BAD_REQUEST
        } else if error.is::<TooManyGateways>() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        }
    })?
    .map(view)
    .ok_or(StatusCode::FORBIDDEN)
}
