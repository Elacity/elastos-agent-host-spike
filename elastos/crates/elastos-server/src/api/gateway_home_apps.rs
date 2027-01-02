use super::*;

/// Opens an app once before its install, in a worker of its own. Without one no
/// app is installed.
pub(super) fn app_checker(
    dir: &FsPath,
) -> Option<Arc<elastos_compute::providers::ComponentProvider>> {
    #[cfg(test)]
    return Some(Arc::new({
        let _ = dir;
        elastos_compute::providers::ComponentProvider::new()
    }));
    #[cfg(all(unix, not(test)))]
    return Some(Arc::new(crate::worker_load_home::app_provider(dir)));
    #[cfg(all(not(unix), not(test)))]
    {
        let _ = dir;
        None
    }
}

pub(crate) async fn app_admission_runtime(dir: &FsPath) -> anyhow::Result<crate::runtime::Runtime> {
    use crate::runtime::Runtime;
    let config: elastos_runtime::bootstrap::ConfigFile =
        toml::Value::Table(crate::config_file::read(dir)?).try_into()?;
    let storage = elastos_storage::providers::LocalFSProvider::new(dir).await?;
    let runtime =
        Runtime::with_providers_and_component(Arc::new(storage), Vec::new(), app_checker(dir));
    runtime
        .configure_capsule_admission(dir, &config.trusted_keys.unwrap_or_default(), false)
        .await?;
    Ok(runtime)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct CatalogRefreshRequest {
    publisher_did: String,
    source: Option<String>,
}

/// One refresh by this Home, for its page and for `elastos catalog refresh`.
pub(in crate::api) async fn refresh_catalog(
    data_dir: &FsPath,
    carrier: Option<&iroh::Endpoint>,
    request: &CatalogRefreshRequest,
) -> anyhow::Result<u64> {
    use crate::app_catalog_sync::{places_of, refresh_from, saved_places, Origin};
    let dir = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    let did = &request.publisher_did;
    let named = request.source.as_deref();
    let sources = crate::sources::load_trusted_sources(&dir)?;
    let source = sources.source_named(named);
    let unknown = || anyhow::anyhow!("Unknown catalog source");
    if named.is_some() {
        source.ok_or_else(unknown)?;
    }
    let saved = saved_places(&dir, did, named)?;
    let runtime = app_admission_runtime(&dir).await?;
    let mut places = places_of(carrier, did, &saved).await;
    if places.is_empty() {
        places.push(Origin::Source(source.ok_or_else(unknown)?));
    }
    Box::pin(refresh_from(&runtime, &dir, did, places)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppInstallRequest {
    cid: String,
    /// The number of the list the owner approved this for.
    #[serde(default)]
    number: Option<u64>,
}

pub(super) async fn install_home_app(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<AppInstallRequest>,
) -> Response {
    use crate::app_install;
    let change = request.number.map(|number| AppChange::Install {
        cid: request.cid.clone(),
        number,
    });
    let Ok(owner) = AppChange::owner(change.as_ref(), &state.data_dir, &headers) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let dir = crate::runtime::shared_home_bundle_and_trust_dir(&state.data_dir);
    let result = async {
        let runtime = app_admission_runtime(&dir).await?;
        installs_for(&runtime, &state, &owner).await;
        app_install::install_approved_app(&runtime, &dir, &request.cid, request.number).await
    }
    .await;
    match result {
        // The ledger kept the active version. Only Inbox can approve the new asks.
        Ok(record) if record.active_cid != request.cid => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "code": "app_update_pending",
                "error": say!("server.review_the_new_app_permissions_in_inbox")
            })),
        )
            .into_response(),
        Ok(record) => Json(record).into_response(),
        Err(error) if error.to_string() == app_install::APPS_CHANGED => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "code": "app_changed",
                "error": say!("server.your_apps_changed_since_you_asked_ask_again")
            })),
        )
            .into_response(),
        Err(error)
            if [
                app_install::SAME_NAME,
                app_install::NAME_TAKEN,
                app_install::HOME_NAME,
            ]
            .contains(&error.to_string().as_str()) =>
        {
            (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "code": "app_name_taken",
                    "error": error.to_string()
                })),
            )
                .into_response()
        }
        Err(error) => {
            tracing::warn!(%error, cid = %request.cid, "Home did not install the app");
            let refusal = error.downcast_ref::<crate::bundle_admission::BundleRefusal>();
            let code = refusal.map_or(say!("server.app_update_refused"), |e| e.code());
            // The terminal prints this, in the same words as Marketplace.
            let told = app_install::told_to_owner(&error);
            (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "code": code, "error": told.unwrap_or_else(|| code.into())
                })),
            )
                .into_response()
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppRemoveRequest {
    publisher_did: String,
    app_name: String,
    /// The installation the owner means. A newer one is left alone.
    install_number: u64,
}

/// What the owner reads after a removal. `ended` says that every copy stopped.
/// A service that only this app used stays, and the owner is told so.
pub(super) fn removed_app_answer(
    data_dir: &std::path::Path,
    name: &str,
    ended: bool,
    asks: &[elastos_common::ManifestAsk],
) -> serde_json::Value {
    let running = say!("server.a_copy_of_it_may_still_run_home_stops_it_when");
    let mut message = format!(
        say!("server.the_app_is_removed_ended_your_saved_data"),
        ended = if ended { "" } else { running }
    );
    if let Some(left) = gateway_marketplace_capsules::left_services(data_dir, asks) {
        message.push_str(&format!(" {left}"));
    }
    serde_json::json!({"removed": name, "saved_data": "kept", "message": message})
}

pub(super) async fn remove_home_app(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(app): Json<AppRemoveRequest>,
) -> Response {
    use crate::app_install::{Removal, APPS_CHANGED, NOT_INSTALLED};
    let change = AppChange::Remove {
        publisher_did: app.publisher_did.clone(),
        app_name: app.app_name.clone(),
        install_number: app.install_number,
    };
    if AppChange::owner(Some(&change), &state.data_dir, &headers).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let name = app.app_name.clone();
    let removal = Removal {
        publisher_did: app.publisher_did,
        app_name: app.app_name,
        install_number: app.install_number,
    };
    let (dir, asks) = (
        state.data_dir.clone(),
        gateway_marketplace_capsules::installed_asks(&state.data_dir, &removal),
    );
    // The task finishes the removal even when the caller goes away.
    let removed = tokio::spawn(async move {
        gateway_home_runtime::remove_home_app(&state.data_dir, removal).await
    })
    .await
    .unwrap_or_else(|error| Err(error.into()));
    let refuse = |status: StatusCode, code: &str, error: &str| {
        (
            status,
            Json(serde_json::json!({"code": code, "error": error})),
        )
            .into_response()
    };
    match removed {
        Ok(ended) => Json(removed_app_answer(&dir, &name, ended, &asks)).into_response(),
        Err(error) => match error.to_string().as_str() {
            NOT_INSTALLED => refuse(
                StatusCode::NOT_FOUND,
                "app_not_installed",
                say!("server.this_app_is_not_installed"),
            ),
            APPS_CHANGED => refuse(
                StatusCode::CONFLICT,
                "app_changed",
                say!("server.this_app_was_installed_again_since_you_asked"),
            ),
            _ => {
                tracing::warn!(%error, app = %name, "App removal did not finish");
                refuse(
                    StatusCode::CONFLICT,
                    "app_not_removed",
                    say!("server.the_app_was_not_removed_close_it_and_try"),
                )
            }
        },
    }
}

/// A terminal removes a service, after its owner approved exactly this.
pub(super) async fn remove_home_service(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(asked): Json<crate::outside_services::Removal>,
) -> Response {
    let change = AppChange::RemoveService(asked.clone());
    if AppChange::owner(Some(&change), &state.data_dir, &headers).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    match gateway_marketplace_capsules::remove_service_answer(state.data_dir, asked).await {
        Ok((status, answer)) => (status, Json(answer)).into_response(),
        Err(error) => {
            tracing::warn!(%error, "A service was not removed");
            let error = say!("server.the_service_was_not_removed_look_at");
            let answer = serde_json::json!({"code": "service_not_removed", "error": error});
            (StatusCode::CONFLICT, Json(answer)).into_response()
        }
    }
}

pub(super) async fn serve_app_catalog(
    State(state): State<GatewayState>,
    Extension(gate): Extension<ReleaseReadGate>,
) -> Response {
    let Ok(permit) = gate.blocking_reads.try_acquire_owned() else {
        tracing::warn!("App catalog read limit reached");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let bytes = crate::app_catalog::catalog_bytes(&state.data_dir)?;
        if let Some(signed) = &bytes {
            crate::app_catalog::verify_catalog_envelope(signed)?;
        }
        Ok::<_, anyhow::Error>(bytes)
    })
    .await
    {
        Ok(Ok(Some(bytes))) => (
            [
                (CONTENT_TYPE, "application/json"),
                (CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Ok(None)) => StatusCode::NOT_FOUND.into_response(),
        Ok(Err(err)) => {
            tracing::error!("Cannot read app catalog: {err:#}");
            if let Some(limit) = err.downcast_ref::<crate::app_catalog::CatalogLimit>() {
                return (StatusCode::INTERNAL_SERVER_ERROR, limit.to_string()).into_response();
            }
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(err) => {
            tracing::error!("App catalog read task failed: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
