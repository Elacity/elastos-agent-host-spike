use super::*;
use crate::{
    carrier, marketplace_capsule_publish::publish_signed_third_party_bundle, runtime::Runtime,
    third_party_install::*,
};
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
    let Some(ep) = &s.carrier_endpoint else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !uri.path().ends_with("/capsules") {
        let auth = home_launch_auth_data_dir(home);
        if let Err(e) = gateway_home_system::require_admin_principal(&auth, &context) {
            return system_error_response(e);
        }
    }
    let result: anyhow::Result<_> = async {
        if uri.path().ends_with("/publish") {
            let draft: Value = serde_json::from_slice(&body)?;
            anyhow::ensure!(draft == json!({"provider":true}) || draft == json!({"provider":false}) || draft == json!({}), "invalid_draft");
            let root = home.join("marketplace-drafts");
            anyhow::ensure!(root.symlink_metadata()?.is_dir(), "invalid_draft");
            let provider = (draft["provider"] == true).then(|| root.join("provider"));
            let n = publish_signed_third_party_bundle(home, carrier::public_key_to_did(&ep.id())?, &root.join("app"), provider.as_deref())?;
            // Stored either way. The next regular announcement carries it too.
            if let Err(error) = carrier::announce_capsule(ep, &n).await {
                tracing::warn!(%error, "The published app will be announced later");
            }
            return Ok((StatusCode::OK, json!(n)));
        }
        if uri.path().ends_with("/remove") {
            let app: Value = serde_json::from_slice(&body)?;
            let field = |name: &str| app[name].as_str().map(str::to_owned).ok_or_else(|| anyhow::anyhow!("invalid_app"));
            let (did, name, home) = (field("publisher_did")?, field("app_name")?, home.clone());
            // The page shows one installation. It removes that one, as it is now.
            let app = crate::app_install::list_installed_apps(&home)?
                .into_iter()
                .find(|app| app.publisher_did == did && app.app_name == name)
                .ok_or_else(|| anyhow::anyhow!("app_not_installed"))?;
            let removal = crate::app_install::Removal {
                publisher_did: did,
                app_name: name,
                install_number: app.install_number,
                ..Default::default()
            };
            // The task finishes the removal even when the page closes.
            let name = removal.app_name.clone();
            let ended = tokio::spawn(async move {
                gateway_home_runtime::remove_home_app(&home, removal).await
            })
            .await??;
            return Ok((StatusCode::OK, removed_app_answer(&name, ended)));
        }
        // Read before the approved publishers are, so an approval in between
        // never looks like a refusal.
        let asked = gateway_home_publisher_trust::waiting_publishers(home)?;
        let storage = elastos_storage::providers::LocalFSProvider::new(home).await?;
        let runtime = Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), None);
        runtime.configure_home_capsule_admission(home, &[], false).await?;
        if uri.path().ends_with("/install") {
            let notice = serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("invalid_announcement"))?;
            return Ok(match install_discovered_capsule(&runtime, ep, home, &notice).await? {
                InstallOutcome::PublisherTrustRequired { publisher_did, fingerprint, human_summary } => {
                    let name = human_summary["name"].as_str().unwrap_or("An app").to_owned();
                    gateway_home_publisher_trust::ask_owner(home, &publisher_did, &name)?;
                    (StatusCode::CONFLICT, json!({"code":"publisher_trust_required","publisher_did":publisher_did,"fingerprint":fingerprint,"human_summary":human_summary}))
                }
                InstallOutcome::PermissionsWaiting => (StatusCode::CONFLICT, json!({"code":"app_update_pending"})),
                InstallOutcome::Installed(app) => (StatusCode::OK, json!(app)),
            });
        }
        let rows = carrier::market(ep).await?.0.lock().await.entries().to_vec();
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
        Ok((StatusCode::OK, json!({"capsules":listings})))
    }.await;
    match result {
        Ok((status, v)) => (status, Json(v)).into_response(),
        Err(e) => {
            let code = e.to_string();
            let codes = "announcement_manifest_mismatch resident_name_reserved installed_from_another_publisher install_store_full app_cannot_open provider_pin_mismatch invalid_announcement app_requires_bus_v2 invalid_draft published_slot_mismatch publisher_mismatch";
            let safe = codes
                .split_whitespace()
                .find(|&c| c == code)
                .unwrap_or("capsule_request_refused");
            // What the owner can do, in the words of the window and the terminal.
            let refusal = e.downcast_ref::<crate::bundle_admission::BundleRefusal>();
            let message = refusal.and_then(|refusal| refusal.advice());
            let body = json!({"code": safe, "message": message});
            (StatusCode::BAD_REQUEST, Json(body)).into_response()
        }
    }
}
