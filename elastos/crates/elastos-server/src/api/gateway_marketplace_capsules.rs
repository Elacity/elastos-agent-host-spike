use super::*;
use crate::{carrier, runtime::Runtime, third_party_install::*};
use serde_json::{json, Value};
pub(super) async fn capsules(
    State(s): State<GatewayState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> Response {
    let home = &s.data_dir;
    let apps = [MARKETPLACE_CAPSULE_ID, SYSTEM_CAPSULE_ID];
    let context = match require_home_launch_token_for_any_context(home, &headers, &apps) {
        Ok(c) => c,
        Err(e) => return system_error_response(e),
    };
    if !uri.path().ends_with("/capsules") {
        if let Err(refusal) = owner_with_passkey(home, &context) {
            return *refusal;
        }
    }
    let result: anyhow::Result<_> = async {
        if uri.path().ends_with("/remove") {
            let app: Value = serde_json::from_slice(&body)?;
            let field = |name: &str| app[name].as_str().map(str::to_owned).ok_or_else(|| anyhow::anyhow!("invalid_app"));
            let (did, name, home) = (field("publisher_did")?, field("app_name")?, home.clone());
            // The page names the installation it shows. A newer one stays.
            let install_number = app["install_number"].as_u64().ok_or_else(|| anyhow::anyhow!("invalid_app"))?;
            let removal = crate::app_install::Removal {
                publisher_did: did,
                app_name: name,
                install_number,
            };
            // The task finishes the removal even when the page closes.
            let name = removal.app_name.clone();
            let ended = tokio::spawn(async move {
                gateway_home_runtime::remove_home_app(&home, removal).await
            })
            .await??;
            return Ok((StatusCode::OK, removed_app_answer(&name, ended)));
        }
        if uri.path().ends_with("/ask-publisher") {
            let app: Value = serde_json::from_slice(&body)?;
            let [did, name] = ["publisher_did", "app_name"].map(|key| app[key].as_str().unwrap_or_default());
            let installed = crate::app_install::active_app(home, did, name)?;
            anyhow::ensure!(installed.is_some(), crate::app_install::NOT_INSTALLED);
            gateway_home_publisher_trust::ask_owner(home, did, name)?;
            return Ok((StatusCode::OK, json!({"asked": name})));
        }
        // Only what follows asks other computers.
        let Some(ep) = &s.carrier_endpoint else {
            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({})));
        };
        // Read before the approved publishers are, so an approval in between
        // never looks like a refusal.
        let asked = gateway_home_publisher_trust::waiting_publishers(home)?;
        let runtime = installing_runtime(home).await?;
        if uri.path().ends_with("/install") {
            installs_for(&runtime, &s, &context).await;
            let notice = serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("invalid_announcement"))?;
            // The task finishes the install even when the page closes.
            let (app_home, ep) = (home.clone(), ep.clone());
            let ended = tokio::spawn(async move {
                install_discovered_capsule(&runtime, &ep, &app_home, &notice).await
            })
            .await??;
            return Ok(match ended {
                InstallOutcome::PublisherTrustRequired { publisher_did, fingerprint, human_summary } => {
                    let name = human_summary["name"].as_str().unwrap_or("An app").to_owned();
                    gateway_home_publisher_trust::ask_owner(home, &publisher_did, &name)?;
                    (StatusCode::CONFLICT, json!({"code":"publisher_trust_required","publisher_did":publisher_did,"fingerprint":fingerprint,"human_summary":human_summary}))
                }
                InstallOutcome::PermissionsWaiting => (StatusCode::CONFLICT, json!({"code":"app_update_pending"})),
                InstallOutcome::Installed(app) => (StatusCode::OK, json!(app)),
            });
        }
        let market = carrier::market(ep).await?;
        let looking = market.looking().await;
        let rows = market.0.lock().await.entries().to_vec();
        let trust = runtime.signature_verifier().await;
        let auth = home_launch_auth_data_dir(home);
        let installed = crate::app_install::list_installed_apps(home)?;
        let withdrawn = crate::bundle_revocation::load_revocations(&auth)?;
        let listings: Vec<_> = rows
            .iter()
            .filter(|n| {
                let app = (n.payload.publisher_did.clone(), n.payload.bundle_cid.clone());
                !withdrawn.contains_key(&app)
            })
            .map(|n| {
                let p = &n.payload;
                let trusted = p.trusted(trust.approved_publishers());
                let mut view = p.view(Some(n), trusted);
                if !trusted && asked.contains(&p.publisher_did) {
                    view["trust_state"] = json!("asked");
                }
                let mine = installed
                    .iter()
                    .find(|app| app.publisher_did == p.publisher_did && app.app_name == p.name);
                if let Some(app) = mine {
                    let newer = crate::update::compare_release_versions(&app.active_version, &p.version)
                        .is_ok_and(|order| order.is_gt());
                    view["install_state"] = json!(if newer { "update" } else { "installed" });
                }
                view
            })
            .collect();
        Ok((StatusCode::OK, json!({"capsules":listings, "looking":looking, "other_homes":s.collaboration_discovery_service.is_some()})))
    }.await;
    match result {
        Ok((status, v)) => (status, Json(v)).into_response(),
        Err(e) => refused(&e),
    }
}

/// Installing, removing and buying an app is for the owner. An owner who signed
/// in with a wallet is told to use the passkey.
pub(super) fn owner_with_passkey(
    home: &FsPath,
    context: &HomeLaunchTokenContext,
) -> Result<(), Box<Response>> {
    require_owner_passkey(home, context).map_err(|error| {
        Box::new(match error.to_string() == SIGN_IN_WITH_PASSKEY {
            true => {
                let body = json!({"code": "passkey_sign_in", "message": SIGN_IN_WITH_PASSKEY});
                (StatusCode::FORBIDDEN, Json(body)).into_response()
            }
            false => system_error_response(error),
        })
    })
}

/// A Runtime that checks apps with this Home's trust and starts none.
pub(super) async fn installing_runtime(home: &FsPath) -> anyhow::Result<Runtime> {
    let storage = elastos_storage::providers::LocalFSProvider::new(home).await?;
    let runtime =
        Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), app_checker(home));
    runtime
        .configure_home_capsule_admission(home, &[], false)
        .await?;
    Ok(runtime)
}

/// Why an offered app does not come to this Home, by a name that the page knows
/// or in the words of the window and the terminal.
pub(super) fn refused(e: &anyhow::Error) -> Response {
    (StatusCode::BAD_REQUEST, Json(refusal(e))).into_response()
}

pub(super) fn refusal(e: &anyhow::Error) -> Value {
    let code = e.to_string();
    let codes = "announcement_manifest_mismatch resident_name_reserved installed_from_another_publisher install_store_full app_cannot_open invalid_announcement app_requires_bus_v2 publisher_mismatch publisher_not_reached publisher_busy transfer_failed offer_ended";
    let safe = codes
        .split_whitespace()
        .find(|&c| c == code)
        .unwrap_or("capsule_request_refused");
    // What the owner can do, in the words of the window and the terminal.
    let message = crate::app_install::told_to_owner(e);
    tracing::warn!(error = %format!("{e:#}"), "Marketplace did not do this");
    json!({"code": safe, "message": message})
}
