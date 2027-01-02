//! The checks on what Browser's engine settled.

use super::*;

pub(super) async fn consume_browser_vz_did_not_act_settlement(
    state: &GatewayState,
    reservation: &BrowserLaunchReservation,
    stream_id: &str,
    stream_cleanup: Option<BrowserStreamCleanup>,
    engine_response: &serde_json::Value,
) -> Option<serde_json::Value> {
    let adapter = engine_response
        .get("adapter")
        .and_then(serde_json::Value::as_str)
        .filter(|value| value.len() <= 128 && is_safe_runtime_id(value))?;
    let settlement = engine_response.get("launch_settlement_result")?;
    let authority = browser_launch_transport_authority(reservation).await?;
    if validate_browser_vz_did_not_act_settlement(
        settlement,
        &authority,
        reservation,
        stream_id,
        adapter,
    )
    .is_err()
    {
        return None;
    }
    mark_browser_launch_failed(
        reservation,
        settlement
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Browser VZ launch did not act")
            .to_string(),
    )
    .await;
    Some(release_browser_open_resources(state, reservation, stream_cleanup, true).await)
}

pub(super) fn validate_browser_vz_did_not_act_settlement(
    settlement: &serde_json::Value,
    authority: &serde_json::Value,
    reservation: &BrowserLaunchReservation,
    stream_id: &str,
    adapter: &str,
) -> Result<(), String> {
    let (acted, _) = validate_browser_vz_launch_settlement_binding(settlement, authority)?;
    if settlement.get("state").and_then(serde_json::Value::as_str) != Some("did_not_act")
        || acted
        || authority
            .get("generation")
            .and_then(serde_json::Value::as_str)
            != Some(reservation.generation())
        || authority.get("page_id").and_then(serde_json::Value::as_str)
            != Some(reservation.page_id())
        || authority.get("vm_id").and_then(serde_json::Value::as_str) != Some(reservation.vm_id())
        || authority
            .pointer("/egress/stream_id")
            .and_then(serde_json::Value::as_str)
            != Some(stream_id)
        || reservation.selected_engine_adapter() != Some(adapter)
    {
        return Err("Browser VZ DidNotAct settlement binding is not exact".to_string());
    }
    Ok(())
}

pub(super) fn browser_vz_launch_settlement_keys_are_exact(
    settlement: &serde_json::Value,
    keys: &[&str],
) -> bool {
    let Some(object) = settlement.as_object() else {
        return false;
    };
    keys.iter().all(|key| object.contains_key(*key))
        && object
            .keys()
            .all(|key| keys.contains(&key.as_str()) || key == "profile_durability")
}

pub(super) fn browser_vz_profile_durability_is_safe(settlement: &serde_json::Value) -> bool {
    match settlement.get("profile_durability") {
        None => true,
        Some(value) => matches!(value.as_str(), Some("failed" | "unknown" | "proved")),
    }
}

pub(super) fn browser_profile_durability_from_receipt(receipt: &serde_json::Value) -> Option<&str> {
    receipt
        .get("profile_durability")
        .and_then(serde_json::Value::as_str)
        .filter(|value| matches!(*value, "failed" | "unknown" | "proved"))
}

pub(super) fn validate_browser_vz_launch_settlement_binding(
    settlement: &serde_json::Value,
    authority: &serde_json::Value,
) -> Result<(bool, bool), String> {
    validate_browser_vz_transport_authority(authority)?;
    if settlement.as_object().is_none() {
        return Err("Browser VZ launch settlement must be an object".to_string());
    }
    let keys = [
        "schema",
        "state",
        "message",
        "binding_hash",
        "generation",
        "page_id",
        "vm_id",
        "stream_id",
        "media_stream_id",
        "effects",
        "absence",
    ];
    let effects = settlement
        .get("effects")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "Browser VZ DidNotAct settlement effects are missing".to_string())?;
    let effect_keys = [
        "session_directory",
        "control_socket",
        "ordinary_stream_bridge",
        "media_stream_bridge",
        "turn_process",
        "supervisor_child",
        "vm",
    ];
    let absence = settlement
        .get("absence")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "Browser VZ DidNotAct settlement absence proof is missing".to_string())?;
    let absence_keys = [
        "child_absent",
        "supervisor_child_absent",
        "control_socket_absent",
        "route_absent",
        "turn_listener_absent",
        "turn_relay_ports_absent",
        "ordinary_stream_bridge_absent",
        "media_stream_bridge_absent",
        "session_directory_absent",
        "vm_absent",
    ];
    let message = settlement
        .get("message")
        .and_then(serde_json::Value::as_str)
        .filter(|value| value.len() <= 8_192 && !value.contains('\0'))
        .ok_or_else(|| "Browser VZ launch settlement message is invalid".to_string())?;
    let _ = message;
    if !browser_vz_launch_settlement_keys_are_exact(settlement, &keys)
        || !browser_vz_profile_durability_is_safe(settlement)
        || settlement.get("schema").and_then(serde_json::Value::as_str)
            != Some("elastos.browser.vz-launch-settlement/v1")
        || settlement.get("binding_hash") != authority.get("binding_hash")
        || settlement.get("generation") != authority.get("generation")
        || settlement.get("page_id") != authority.get("page_id")
        || settlement.get("vm_id") != authority.get("vm_id")
        || settlement.get("stream_id") != authority.pointer("/egress/stream_id")
        || settlement.get("media_stream_id") != authority.pointer("/media/stream_id")
        || effects.len() != effect_keys.len()
        || effect_keys.iter().any(|key| {
            effects
                .get(*key)
                .and_then(serde_json::Value::as_bool)
                .is_none()
        })
        || absence.len() != absence_keys.len()
        || absence_keys
            .iter()
            .any(|key| absence.get(*key).and_then(serde_json::Value::as_bool) != Some(true))
        || browser_terminal_receipt_contains_transport_secret(settlement)
    {
        return Err("Browser VZ launch settlement binding is not exact".to_string());
    }
    let acted = effect_keys
        .iter()
        .any(|key| effects.get(*key).and_then(serde_json::Value::as_bool) == Some(true));
    let vm_acquired = effects.get("vm").and_then(serde_json::Value::as_bool) == Some(true);
    match settlement.get("state").and_then(serde_json::Value::as_str) {
        Some("did_not_act") if !acted => Ok((acted, vm_acquired)),
        Some("terminal_post_effect_cleanup") if acted => Ok((acted, vm_acquired)),
        _ => Err("Browser VZ launch settlement classification is invalid".to_string()),
    }
}
