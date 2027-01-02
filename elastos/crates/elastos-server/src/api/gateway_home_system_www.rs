use super::*;
use crate::carrier::web_gateway_policy::TooManyGateways;
use crate::carrier_www::{get_policy, set_policy_if, InvalidPolicy, Policy};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    enabled: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    allowed_hosts: Option<Vec<String>>,
    /// What the page showed when the owner changed it. The save is refused when
    /// something else is stored by then, for example an address from Wallet.
    #[serde(default)]
    shown: Option<Shown>,
    #[serde(default)]
    step_up_token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shown {
    enabled: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    allowed_hosts: Option<Vec<String>>,
}

/// The status, and what an owner whose session came from a wallet reads.
type Refusal = (StatusCode, &'static str);
const REFUSED: Refusal = (StatusCode::FORBIDDEN, "");

fn owner(home: &FsPath, headers: &HeaderMap) -> Result<(), Refusal> {
    let context = gateway_home_system_ai_provider::require_system_admin(home, headers)
        .ok()
        .filter(|c| c.root().kind() == Some(crate::auth::PrincipalKind::Human))
        .ok_or(REFUSED)?;
    require_owner_passkey(home, &context).map_err(|refusal| {
        if refusal.to_string() == SIGN_IN_WITH_PASSKEY {
            (StatusCode::FORBIDDEN, SIGN_IN_WITH_PASSKEY)
        } else {
            REFUSED
        }
    })
}

fn view(p: Policy) -> Json<serde_json::Value> {
    Json(serde_json::json!({"enabled":p.enabled,"allowed_hosts":p.allowed_hosts,"can_change":true}))
}

pub(super) async fn read(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Refusal> {
    owner(&state.data_dir, &headers)?;
    get_policy(&state.data_dir)
        .map(view)
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, ""))
}

pub(super) async fn save(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<impl IntoResponse, Refusal> {
    let home = &state.data_dir;
    owner(home, &headers)?;
    let intent = serde_json::json!({"enabled":change.enabled,"allowed_hosts":change.allowed_hosts});
    let proof = &change.step_up_token;
    let mut changed = false;
    set_policy_if(home, change.enabled, change.allowed_hosts, || {
        let Ok(launch) = require_home_launch_token_binding(home, &headers, &[SYSTEM_CAPSULE_ID])
        else {
            return Ok(false);
        };
        if owner(home, &headers).is_err() {
            return Ok(false);
        }
        // The save holds the lock of the list here: nothing changes in between.
        if let Some(shown) = change.shown {
            let same = |now: Policy| {
                (now.enabled, now.allowed_hosts) == (shown.enabled, shown.allowed_hosts)
            };
            changed = !get_policy(home).is_ok_and(same);
            if changed {
                return Ok(false);
            }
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
        let status = if error.is::<InvalidPolicy>() {
            StatusCode::BAD_REQUEST
        } else if error.is::<TooManyGateways>() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        (status, "")
    })?
    .map(|saved| {
        let mut response = view(saved.policy);
        if saved.publisher_list_skipped {
            response.0["publisher_list_skipped"] = serde_json::json!(true);
        }
        response
    })
    .ok_or(if changed {
        (StatusCode::CONFLICT, "")
    } else {
        REFUSED
    })
}
