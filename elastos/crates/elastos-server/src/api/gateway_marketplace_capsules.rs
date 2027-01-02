#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::gateway_catalog_service as catalog;
use super::*;
use crate::built_webspaces::offer;
use crate::{carrier, runtime::Runtime, third_party_install::*};
use serde_json::{json, Value};

/// The WebSpace whose stay the owner ends, as the page showed it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveWebSpace {
    name: String,
    sha256: String,
}

/// A name for how the lists stand now. Another one than before means that an
/// app was installed, removed, updated, withdrawn or offered, or that the owner
/// answered about a publisher or service, or a service started or stopped. It reads no
/// file contents, so it can be asked often.
/// It stands here because `gateway_catalog_service` is not compiled on every system.
pub(super) async fn version(state: &GatewayState) -> String {
    let home = &state.data_dir;
    let auth = home_launch_auth_data_dir(home);
    let mut digest = Sha256::new();
    if let Some(registry) = &state.provider_registry {
        let mut running = registry.schemes().await;
        running.retain(|name| elastos_common::outside_service::claims_to_be(name));
        running.sort_unstable();
        for name in running {
            digest.update(format!("{name}\n"));
        }
    }
    for file in [
        home.join("components.json"),
        home.join("config.toml"),
        home.join(crate::app_install::FILE),
        auth.join(crate::app_update_news::FILE),
        auth.join(crate::lasting::MAKERS_FILE),
        auth.join(crate::provider_install::FILE),
        auth.join(crate::bundle_revocation::FILE),
    ] {
        let stamp = std::fs::symlink_metadata(&file).ok().map(|file| {
            let since = file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            Some((file.len(), since.as_nanos()))
        });
        digest.update(format!("{stamp:?}\n"));
    }
    if let Some(endpoint) = &state.carrier_endpoint {
        if let Ok(market) = crate::carrier::market(endpoint).await {
            for notice in market.0.lock().await.entries() {
                let (did, cid) = (notice.publisher_did(), notice.bundle_cid());
                digest.update(format!("{did} {cid}\n"));
            }
        }
    }
    let asked = gateway_home_publisher_trust::waiting_publishers(home).unwrap_or_default();
    digest.update(format!("{}", asked.len()));
    hex::encode(digest.finalize())
}

pub(super) async fn capsules(
    state: State<GatewayState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> Response {
    capsules_for(
        state,
        headers,
        uri,
        body,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        MarketView::Page,
    )
    .await
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Clone, Copy)]
pub(super) enum MarketView<'a> {
    Page,
    Summary,
    Offer(&'a str),
    Picture(&'a str),
}

pub(super) async fn capsules_for(
    State(s): State<GatewayState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
    #[cfg(any(target_os = "macos", target_os = "linux"))] view: MarketView<'_>,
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
        if uri.path().ends_with("/remove-service") {
            let asked = serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("invalid_app"))?;
            return remove_service_answer(home.clone(), asked).await;
        }
        if uri.path().ends_with("/remove-webspace") {
            let asked: RemoveWebSpace = serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("invalid_app"))?;
            let home = home_launch_auth_data_dir(home);
            let ended = tokio::task::spawn_blocking(move || {
                offer::end(&home, &asked.name, &asked.sha256).map(|ended| (ended, asked.name))
            });
            return Ok(match ended.await?? {
                (true, name) => {
                    let told = format!(say!("server.the_stay_of_name_is_over_what_people_put_in"), name = name);
                    (StatusCode::OK, json!({"removed": name, "message": told}))
                }
                (false, _) => {
                    let told = say!("server.this_webspace_changed_since_you_looked_look");
                    (StatusCode::CONFLICT, json!({"code": "webspace_changed", "error": told}))
                }
            });
        }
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
            let (name, dir) = (removal.app_name.clone(), s.data_dir.clone());
            let asks = installed_asks(&dir, &removal);
            let ended = tokio::spawn(async move {
                gateway_home_runtime::remove_home_app(&home, removal).await
            })
            .await??;
            return Ok((StatusCode::OK, removed_app_answer(&dir, &name, ended, &asks)));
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
            // A version that only the publisher's list names is loaded from there.
            let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
            if let Some(id) = asked["update"].as_str() {
                return gateway_inbox::gateway_app_news::update(&s, &context, id).await;
            }
            installs_for(&runtime, &s, &context).await;
            let notice: crate::marketplace_capsule_discovery::CapsuleAnnouncementV1 =
                serde_json::from_slice(&body).map_err(|_| anyhow::anyhow!("invalid_announcement"))?;
            if let (Some(_), Some(registry)) = (&notice.payload.webspace, &s.provider_registry) {
                offer::name_is_free(registry, &notice.payload.name).await?;
            }
            // The task finishes the install even when the page closes.
            let (app_home, ep) = (home.clone(), ep.clone());
            let ended = tokio::spawn(async move {
                install_discovered_capsule(&runtime, &ep, &app_home, &notice).await
            })
            .await??;
            return Ok(match ended {
                InstallOutcome::PublisherTrustRequired { publisher_did, fingerprint, human_summary } => {
                    let name = human_summary["name"].as_str().unwrap_or(say!("server.an_app")).to_owned();
                    gateway_home_publisher_trust::ask_owner(home, &publisher_did, &name)?;
                    (StatusCode::CONFLICT, json!({"code":"publisher_trust_required","publisher_did":publisher_did,"fingerprint":fingerprint,"human_summary":human_summary}))
                }
                InstallOutcome::PermissionsWaiting => (StatusCode::CONFLICT, json!({"code":"app_update_pending"})),
                InstallOutcome::Installed(app) => (StatusCode::OK, json!(app)),
                InstallOutcome::Service { word, waits } => (StatusCode::OK, json!({"service": word, "waits": waits})),
                InstallOutcome::WebSpace(name) => (StatusCode::OK, json!({"webspace": name})),
            });
        }
        // Read before the apps are, so a change meanwhile is told as one.
        let lists = version(&s).await;
        let market = carrier::market(ep).await?;
        let looking = market.looking().await;
        let trust = runtime.signature_verifier().await;
        let auth = home_launch_auth_data_dir(home);
        let installed = crate::app_install::list_installed_apps(home)?;
        let withdrawn = crate::bundle_revocation::load_revocations(&auth)?;
        let here = crate::outside_services::kept::here(&auth)?;
        let services = shown_services(&s, &auth).await?;
        let rows = {
            let mut found = market.0.lock().await;
            let current = found.entries().iter().filter(|n| {
                let app = (n.payload.publisher_did.clone(), n.payload.bundle_cid.clone());
                !withdrawn.contains_key(&app)
            });
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let MarketView::Picture(name) = view {
                let image = current.flat_map(|n| &n.payload.screenshots)
                    .find(|image| catalog::screenshot_ref(image) == name);
                return Ok((StatusCode::OK, json!({"capsules": [], "picture": image})));
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let current = current.filter(|n| match view {
                MarketView::Offer(id) => n.payload.service.is_some()
                    || catalog::published_id(n.publisher_did(), n.bundle_cid()) == id,
                _ => true,
            });
            current.cloned().collect::<Vec<_>>()
        };
        let listings = rows
            .iter()
            .map(|n| {
                let p = &n.payload;
                // For a selected app, other services need only their lookup fields.
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if let (MarketView::Offer(id), Some(service)) = (view, &p.service) {
                    if catalog::published_id(n.publisher_did(), n.bundle_cid()) != id {
                        let why = service.program_here().err().and_then(|why| why.advice());
                        return json!({
                            "publisher_did": p.publisher_did, "bundle_cid": p.bundle_cid,
                            "service": {"name": service.name}, "incompatible": why,
                        });
                    }
                }
                let trusted = p.trusted(trust.approved_publishers());
                let mut view = p.view(Some(n), trusted);
                if !trusted && asked.contains(&p.publisher_did) {
                    view["trust_state"] = json!("asked");
                }
                let mine = installed
                    .iter()
                    .find(|app| app.publisher_did == p.publisher_did && app.app_name == p.name);
                let newer = |version: &str| {
                    crate::update::compare_release_versions(version, &p.version)
                        .is_ok_and(|order| order.is_gt())
                };
                if let Some(service) = &p.service {
                    if let Err(why) = service.program_here() {
                        view["incompatible"] = json!(why.advice());
                    }
                    if let Some(bundles) = here.get(&service.name) {
                        let shown = services.iter().find(|it| it.service == service.name);
                        view["install_state"] = json!(match shown {
                            _ if bundles.waiting.as_ref() == Some(&p.bundle_cid) => "waiting",
                            Some(shown) if newer(&shown.version) => "update",
                            _ => "installed",
                        });
                    }
                    return view;
                }
                if p.webspace.is_some() {
                    let let_in = crate::built_webspaces::files::let_in_as(&auth, &p.name);
                    let mine = let_in.ok().flatten().filter(|it| it.operator == p.publisher_did);
                    if let Some(came) = mine.and_then(|it| it.came) {
                        view["install_state"] = json!(if newer(&came.version) { "update" } else { "installed" });
                    }
                    return view;
                }
                if let Some(app) = mine {
                    view["install_state"] = json!(if newer(&app.active_version) { "update" } else { "installed" });
                }
                view["needs"] = json!(needed_services(&p.asks, &here, &withdrawn));
                view
            });
        let mut listings: Vec<_> = listings.collect();
        // One Update for each app: the newest version, and a Home's own offer of it first.
        for new in gateway_inbox::gateway_app_news::offers(&auth) {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let MarketView::Offer(id) = view {
                let named = |field: &str| new[field].as_str().unwrap_or_default().to_owned();
                if catalog::published_id(&named("publisher_did"), &named("bundle_cid")) != id {
                    continue;
                }
            }
            let same = |row: &Value| updates_the_app(row, &new);
            let version = |row: &Value| row["version"].as_str().unwrap_or_default().to_owned();
            let is_newest = |row: &Value| {
                crate::update::compare_release_versions(&version(row), &version(&new))
                    .is_ok_and(|order| !order.is_gt())
            };
            if !listings.iter().any(|row| same(row) && is_newest(row)) {
                listings.retain(|row| !same(row));
                listings.push(new);
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if matches!(view, MarketView::Summary) {
            listings = listings.iter().filter_map(catalog::summary).collect();
        }
        // What is on this Home, and who uses it, is for those who manage it.
        let manages = gateway_home_system::require_admin_principal(&auth, &context).is_ok();
        let services = if manages { json!(services) } else { json!([]) };
        let webspaces = match manages {
            true => tokio::task::spawn_blocking(move || offer::shown(&auth)).await??,
            false => Vec::new(),
        };
        Ok((StatusCode::OK, json!({
            "capsules": listings, "services": services, "webspaces": webspaces, "lists": lists, "looking": looking,
            "other_homes": s.collaboration_discovery_service.is_some(),
        })))
    }.await;
    match result {
        Ok((status, v)) => (status, Json(v)).into_response(),
        Err(e) => refused(&e),
    }
}

/// Whether this row brings a new version of the app that `new` is about. A
/// service or a WebSpace with its name does not.
fn updates_the_app(row: &Value, new: &Value) -> bool {
    row["install_state"] == "update"
        && row["service"].is_null()
        && row["webspace"].is_null()
        && row["publisher_did"] == new["publisher_did"]
        && row["name"] == new["name"]
}

#[cfg(test)]
#[test]
fn a_webspace_with_the_name_of_an_app_does_not_hide_its_update() {
    let new = json!({"name": "notes", "publisher_did": "a", "install_state": "update"});
    assert!(updates_the_app(&new, &new));
    for kind in ["webspace", "service"] {
        let mut row = new.clone();
        row[kind] = json!({"about": {}});
        assert!(!updates_the_app(&row, &new), "{kind}");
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
    let missing = e.downcast_ref::<crate::outside_services::Missing>();
    let codes = "announcement_manifest_mismatch resident_name_reserved installed_from_another_publisher install_store_full app_cannot_open invalid_announcement app_requires_bus_v2 publisher_mismatch publisher_not_reached publisher_busy transfer_failed offer_ended service_not_here";
    let safe = codes
        .split_whitespace()
        .find(|&c| c == code)
        .or(missing.map(|_| "app_needs_service"))
        .unwrap_or("capsule_request_refused");
    // What the owner can do, in the words of the window and the terminal.
    let message = crate::app_install::told_to_owner(e);
    tracing::warn!(error = %format!("{e:#}"), "Marketplace did not do this");
    let service = missing.map(|missing| &missing.name);
    json!({"code": safe, "message": message, "service": service})
}

/// The services of other makers that are here.
async fn shown_services(
    s: &GatewayState,
    home: &std::path::Path,
) -> anyhow::Result<Vec<crate::outside_services::Shown>> {
    let running = match &s.provider_registry {
        Some(registry) => registry.schemes().await,
        None => Vec::new(),
    };
    let home = home.to_path_buf();
    // This reads files and counts what each service saved.
    tokio::task::spawn_blocking(move || {
        crate::outside_services::shown(&home, |name| running.iter().any(|it| it == name))
    })
    .await?
}

/// The services that an app asks for, each with whether it is here.
fn needed_services(
    asks: &[elastos_common::ManifestAsk],
    here: &std::collections::BTreeMap<String, crate::outside_services::kept::Bundles>,
    withdrawn: &crate::bundle_revocation::RevocationSet,
) -> Vec<Value> {
    let needed = crate::outside_services::needed(asks).into_iter();
    needed
        .map(|name| {
            let (key, word) = crate::outside_services::told_name(&name).unwrap_or_default();
            let present = here
                .get(&name)
                .is_some_and(|bundles| bundles.meets_need(withdrawn));
            json!({"service": name, "word": word, "publisher_key": key, "here": present})
        })
        .collect()
}

pub(super) fn installed_asks(
    home: &std::path::Path,
    removal: &crate::app_install::Removal,
) -> Vec<elastos_common::ManifestAsk> {
    let apps = crate::app_install::list_installed_apps(home).unwrap_or_default();
    let app = removal.listed(&apps).ok();
    app.map(|app| app.approved_asks.clone()).unwrap_or_default()
}

/// What the owner may want to remove as well, now that this app is gone.
pub(super) fn left_services(
    home: &std::path::Path,
    asks: &[elastos_common::ManifestAsk],
) -> Option<String> {
    let home = crate::runtime::shared_home_bundle_and_trust_dir(home);
    let left = crate::outside_services::left_over(&home, asks).ok()?;
    let words: Vec<_> = left
        .iter()
        .filter_map(|name| crate::outside_services::told_name(name))
        .map(|(_, word)| format!("\"{word}\""))
        .collect();
    (!words.is_empty()).then(|| {
        format!(
            say!("server.no_other_app_uses_the_service_words_now_you"),
            words = words.join(" and ")
        )
    })
}

pub(super) async fn remove_service_answer(
    home: std::path::PathBuf,
    asked: crate::outside_services::Removal,
) -> anyhow::Result<(StatusCode, Value)> {
    use gateway_home_runtime::ServiceRemoved;
    let (_, word) = crate::outside_services::told_name(&asked.service)
        .ok_or_else(|| anyhow::anyhow!("service_not_here"))?;
    let (word, apps) = (word.to_owned(), asked.apps.clone());
    let delete_files = asked.delete_files;
    // The task finishes the removal even when the page closes.
    let removed =
        tokio::spawn(async move { gateway_home_runtime::remove_service(&home, &asked).await });
    Ok(match removed.await?? {
        ServiceRemoved::Changed(apps) => (
            StatusCode::CONFLICT,
            json!({
                "code": "service_users_changed", "apps": apps,
                "error": say!("server.your_apps_or_this_service_changed_since_you"),
            }),
        ),
        ServiceRemoved::Done { ended, files_left } => {
            let mut told = format!(say!("server.the_service_word_is_removed"), word = word);
            if !apps.is_empty() {
                let names: Vec<_> = apps.iter().map(|app| app.app_name.as_str()).collect();
                told.push_str(&format!(
                    say!("server.these_apps_are_removed_with_it_names_their"),
                    names = names.join(", ")
                ));
            }
            if !ended {
                told.push_str(say!("server.a_copy_of_an_app_may_still_run_home_stops_it"));
            }
            told.push_str(match delete_files {
                true if files_left => say!("server.this_service_left_files"),
                true => say!("server.the_files_of_the_service_are_deleted"),
                false => say!("server.the_files_of_the_service_stay_on_this"),
            });
            (StatusCode::OK, json!({"removed": word, "message": told}))
        }
    })
}
