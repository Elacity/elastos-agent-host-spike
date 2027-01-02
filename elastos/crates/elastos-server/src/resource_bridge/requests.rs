//! How the bridge takes a request, bounds its path, and answers with a capability.

use super::*;

pub(super) fn bridge_error_envelope(id: u64, code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "response": resource_error_response(code, message),
    })
}

pub(super) fn request_too_large_envelope() -> serde_json::Value {
    bridge_error_envelope(
        0,
        "request_too_large",
        "resource frame exceeds maximum size",
    )
}

#[cfg(unix)]
pub(super) fn response_too_large_envelope(id: u64) -> serde_json::Value {
    bridge_error_envelope(
        id,
        "response_too_large",
        "resource response exceeds maximum size",
    )
}

#[cfg(unix)]
pub(super) fn serialize_bridge_response(response: serde_json::Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&response).unwrap_or_default();
    if bytes.len() > MAX_RESOURCE_FRAME_BYTES {
        let id = response
            .get("id")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        bytes = serde_json::to_vec(&response_too_large_envelope(id)).unwrap_or_default();
    }
    bytes.push(b'\n');
    bytes
}

/// Refuse bare user areas at the bridge and unscoped user paths at session HTTP.
/// Empty, white-space-only, and current-directory segments, including a single dot
/// with surrounding white space, do not count as children and do not change the
/// provider's target; parent segments are refused before any capability or
/// provider lookup.
pub(crate) fn reject_localhost_user_area_root(path_or_uri: &str) -> Result<(), String> {
    reject_localhost_user_area(path_or_uri, false)
}

pub(crate) fn reject_localhost_user_area_path(path_or_uri: &str) -> Result<(), String> {
    reject_localhost_user_area(path_or_uri, true)
}

pub(super) fn reject_localhost_parent_segments(path_or_uri: &str) -> Result<(), String> {
    if rooted_localhost_uri(path_or_uri).is_some_and(|rooted| {
        rooted
            .trim_start_matches("localhost://")
            .split('/')
            .any(|segment| segment == "..")
    }) {
        return Err("localhost paths cannot contain ..".to_string());
    }
    Ok(())
}

pub(super) fn reject_localhost_user_area(
    path_or_uri: &str,
    include_children: bool,
) -> Result<(), String> {
    let Some(rooted) = rooted_localhost_uri(path_or_uri) else {
        return Ok(());
    };
    let mut segments = rooted.trim_start_matches("localhost://").split('/');
    let root = segments.next().unwrap_or_default();
    let mut has_child = false;
    for segment in segments {
        match segment {
            "" | "." => {}
            _ if matches!(segment.trim(), "" | ".") => {}
            ".." => return Err("localhost paths cannot contain ..".to_string()),
            _ => has_child = true,
        }
    }
    if (include_children || !has_child) && matches!(root, "Users" | "UsersAI") {
        return Err("Capsules cannot access a localhost user area root".to_string());
    }
    Ok(())
}

pub(super) fn scope_current_user_alias(
    uri_or_resource: &str,
    principal_id: Option<&str>,
    data_dir: Option<&Path>,
) -> Result<String, String> {
    let Some(rooted) = rooted_localhost_uri(uri_or_resource) else {
        return Ok(uri_or_resource.to_string());
    };

    // Only user areas need alias scoping. Other roots keep their literal
    // segments for the manifest check, then the traversal guard before grant.
    let Some(area) = ["Users", "UsersAI"]
        .into_iter()
        .find(|area| rooted.starts_with(&format!("localhost://{area}/")))
    else {
        return Ok(rooted);
    };
    // A parent segment must never become a bare area or a principal alias.
    reject_localhost_parent_segments(&rooted)?;
    if reject_localhost_user_area_root(&rooted).is_err() {
        return Ok(format!("localhost://{area}"));
    }

    // A5-S3a-2: the stored record's kind picks the one root area a principal may use.
    let alias = format!("localhost://{area}/self");
    let is_alias = rooted == alias || rooted.starts_with(&format!("{alias}/"));
    let Some(principal_id) = principal_id else {
        let what = format!("localhost://{area}{}", if is_alias { "/self" } else { "" });
        return Err(format!("{what} requires a principal-scoped launch context"));
    };
    let principal_root = crate::auth::principal_stored_localhost_root(data_dir, principal_id)?;
    if !principal_root.starts_with(&format!("localhost://{area}/")) {
        return Err(format!("{area} is not this principal's root area"));
    }
    if is_alias {
        return Ok(format!("{principal_root}{}", &rooted[alias.len()..]));
    }
    if rooted == principal_root || rooted.starts_with(&format!("{principal_root}/")) {
        return Ok(rooted);
    }
    Err(format!(
        "localhost://{area} roots must use {area}/self or the active principal root"
    ))
}

pub(super) fn is_unscoped_current_user_alias(uri_or_resource: &str) -> bool {
    let Some(rooted) = rooted_localhost_uri(uri_or_resource) else {
        return false;
    };
    ["localhost://Users/self", "localhost://UsersAI/self"]
        .iter()
        .any(|alias| rooted == *alias || rooted.starts_with(&format!("{alias}/")))
}

pub(super) fn provider_scheme_for_resource_uri(uri: &str) -> Result<String, String> {
    if uri.starts_with("localhost://") {
        if rooted_localhost_uri(uri).is_some() {
            return Ok("localhost".to_string());
        }
        if let Some((service, _)) = parse_local_service_uri(uri) {
            return Ok(service.to_string());
        }
        return Err(format!("Invalid rooted localhost URI: {}", uri));
    }

    let rest = uri
        .strip_prefix("elastos://")
        .ok_or_else(|| "resource URI must use elastos:// or localhost://".to_string())?;
    let scheme = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "elastos URI missing provider".to_string())?;
    Ok(scheme.to_string())
}

/// Exercise a component bridge context without a launch-bound provider.
#[cfg(test)]
pub(crate) async fn handle_component_resource_request(
    line: &str,
    ctx: BridgeContext,
) -> Result<serde_json::Value> {
    handle_request(line, &Some(ctx)).await
}

/// Component hostcalls can claim the read bound to their own activation.
pub(crate) async fn handle_component_resource_request_with_launch(
    line: &str,
    ctx: BridgeContext,
    component: Option<&elastos_compute::providers::ComponentProvider>,
) -> Result<serde_json::Value> {
    Box::pin(handle_request_with_launch(line, &Some(ctx), component)).await
}

/// What an app hears when its visitor has no such files.
pub(crate) const VISITORS_FILES_ONLY: &str = say!("server.guests_can_use_only_local_scratch_files");

/// What an installed app hears when it asks for Library or the AI.
pub(crate) const NOT_FOR_INSTALLED_APPS: &str =
    say!("server.installed_apps_cannot_use_library_or_the_ai");

/// Handle a single request from the guest capsule.
pub(super) async fn handle_request(
    line: &str,
    ctx: &Option<BridgeContext>,
) -> Result<serde_json::Value> {
    // The way through the bridge is large: every service is on it. It stands on
    // the heap, so whoever asks needs no more room than for the question.
    Box::pin(handle_request_with_launch(line, ctx, None)).await
}

// Only a local workspace put can use the HTTP body allowance. Borrow the
// raw JSON before allocating a Value, and keep all envelope fields together
// within the ordinary frame limit. Socket and remote limits stay unchanged.
pub(super) fn fits_workspace_put(line: &str) -> bool {
    const LIMIT: usize = crate::api::gateway::GatewayState::WORKSPACE_BODY_LIMIT;
    if line.len() > MAX_RESOURCE_FRAME_BYTES + LIMIT {
        return false;
    }
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        request: Invoke<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Invoke<'a> {
        r#type: &'a str,
        uri: &'a str,
        operation: &'a str,
        #[serde(borrow)]
        body: &'a serde_json::value::RawValue,
    }
    let Ok(Envelope { request }) = serde_json::from_str(line) else {
        return false;
    };
    let bytes = request.body.get().len();
    request.r#type == "resource_invoke"
        && canonicalize_resource_uri(request.uri) == crate::provider_resource::ASSISTANT_WORKSPACE
        && request.operation == "put"
        && bytes <= LIMIT
        && line.len() - bytes <= MAX_RESOURCE_FRAME_BYTES
}

pub(super) async fn handle_request_with_launch(
    line: &str,
    ctx: &Option<BridgeContext>,
    component: Option<&elastos_compute::providers::ComponentProvider>,
) -> Result<serde_json::Value> {
    if line.len() > MAX_RESOURCE_FRAME_BYTES && !fits_workspace_put(line) {
        return Ok(request_too_large_envelope());
    }

    let envelope: serde_json::Value =
        serde_json::from_str(line.trim()).context("Invalid JSON from guest")?;

    let id = envelope["id"].as_u64().unwrap_or(0);
    // Every call of an app and of an agent passes here. A locked Home answers
    // none, also when the lock could not stop the one that asks.
    let home = ctx.as_ref().and_then(|ctx| ctx.data_dir.as_deref());
    if let Some(home) = principal_data_dir(home) {
        let locked = move || crate::shared_files::home_is_locked(&home);
        if tokio::task::spawn_blocking(locked).await.unwrap_or(true) {
            let locked = bridge_error_envelope(id, "home_locked", say!("server.unlock_home_first"));
            return Ok(locked);
        }
    }
    let request = &envelope["request"];
    let request_type = request["type"].as_str().unwrap_or("");
    let chooses = request_type == "choose_person";
    let choosing = match ctx {
        Some(ctx) if chooses => {
            if !is_about_people(ctx) {
                return Ok(bridge_error_envelope(id, "denied", NOT_ABOUT_PEOPLE));
            }
            match Choosing::begin(&ctx.session_id) {
                Some(choosing) => Some(choosing),
                None => {
                    let why = "this app already asks for a person";
                    return Ok(bridge_error_envelope(id, "busy", why));
                }
            }
        }
        _ => None,
    };

    let response = match request_type {
        "person_again" => match ctx {
            Some(ctx) => person_again(ctx, request).await,
            None => resource_error_response("denied", "this session runs no app"),
        },

        "resource_invoke" => {
            let bridge_ctx = ctx
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no bridge context"))?;
            authorize_and_dispatch_resource_invoke(request, bridge_ctx).await
        }

        "media" if command_set::is_on() => match ctx {
            Some(ctx) => media_response(ctx, request).await,
            None => resource_error_response("denied", "this session runs no app"),
        },

        "access_proof" => match ctx {
            Some(ctx) => access_proof_response(ctx, request).await,
            None => resource_error_response("not_found", "this session has no paid launch"),
        },

        // The person answers the question whom the app means like every other
        // question of an app. What it gets then is that person and no right.
        "request_capability" | "choose_person" => {
            use crate::principal_did::MESSAGING_CHOOSE;
            let (resource, action_str) = match chooses {
                true => (MESSAGING_CHOOSE, "message"),
                false => (
                    request["resource"].as_str().unwrap_or(""),
                    request["action"].as_str().unwrap_or("execute"),
                ),
            };
            let reason = request["reason"].as_str().unwrap_or("").to_string();
            if !chooses && is_only_the_choice(resource) {
                return Ok(bridge_error_envelope(id, "denied", ASKED_ANOTHER_WAY));
            }
            if let Some(refusal) = validate_capability_request_bounds(id, resource, &reason) {
                return Ok(refusal);
            }

            if let Some(ctx) = ctx {
                if !is_supported_resource_scheme(resource) {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": {
                            "type": "error",
                            "code": "unsupported_resource",
                            "message": "capability resources must use elastos:// or localhost://",
                        },
                    }));
                }
                if is_system_only_backend_resource(resource) {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": {
                            "type": "error",
                            "code": "system_backend_denied",
                            "message": "system backends are not app capabilities; use elastos://content",
                        },
                    }));
                }
                let auth_dir = principal_data_dir(ctx.data_dir.as_deref());
                let scoped_resource = match scope_current_user_alias(
                    resource,
                    ctx.principal_id.as_deref(),
                    auth_dir.as_deref(),
                ) {
                    Ok(resource) => resource,
                    Err(message) => {
                        return Ok(serde_json::json!({
                            "id": id,
                            "response": {
                                "type": "error",
                                "code": "principal_context_required",
                                "message": message,
                            },
                        }));
                    }
                };
                let resource = scoped_resource.as_str();
                // The person's own folder makes the name longer.
                if let Some(refusal) = validate_capability_request_bounds(id, resource, &reason) {
                    return Ok(refusal);
                }
                if let Some(refusal) = agents_area_capability_refusal(resource, action_str) {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": refusal,
                    }));
                }
                let action = match parse_action(action_str) {
                    Some(a) => a,
                    None => {
                        return Ok(serde_json::json!({
                            "id": id,
                            "response": {
                                "type": "error",
                                "code": "invalid_action",
                                "message": format!(say!("server.unknown_action_action_str"), action_str = action_str),
                            }
                        }));
                    }
                };
                let target = request_target(resource);
                if target == RequestTarget::BrowserInternet {
                    return Ok(bridge_error_envelope(id, "denied", BROWSER_INTERNET_DENIAL));
                }
                if let Err(message) = ensure_generic_wallet_capability(resource, action) {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": {
                            "type": "error",
                            "code": "generic_wallet_denied",
                            "message": message,
                        },
                    }));
                }
                let asked = resource;
                let resource = match canonical_resource_name(asked) {
                    Ok(resource) => resource,
                    Err(_) if target == RequestTarget::Launch => {
                        return Ok(bridge_error_envelope(id, "not_found", NO_LAUNCH));
                    }
                    Err(why) => return Ok(bridge_error_envelope(id, "unsupported_resource", why)),
                };
                let person = match person_asked_by_number(ctx, &resource, action).await {
                    Ok(person) => person,
                    Err(refusal) => {
                        return Ok(serde_json::json!({"id": id, "response": refusal}));
                    }
                };
                let resource = person.as_deref().unwrap_or(resource.as_ref());
                if !chooses
                    && !manifest_allows_resource(
                        &ctx.manifest_capabilities,
                        resource,
                        &action.to_string(),
                        ctx.principal_id.as_deref(),
                        auth_dir.as_deref(),
                    )
                {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": manifest_denied_response(
                            &ctx.manifest_capabilities,
                            asked,
                            &action.to_string(),
                        ),
                    }));
                }
                if let Err(message) = reject_localhost_user_area_root(resource)
                    .and_then(|_| reject_localhost_parent_segments(resource))
                {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": resource_error_response("principal_context_required", &message),
                    }));
                }
                // A visitor keeps files only in the storage of the visit. Nobody
                // can give them others, so nobody is asked.
                let visits = ctx.stop.as_ref().is_some_and(|stop| stop.guest.is_some());
                if visits
                    && rooted_localhost_uri(resource).is_some_and(|file| {
                        file != "localhost://Local" && !file.starts_with("localhost://Local/")
                    })
                {
                    return Ok(bridge_error_envelope(id, "denied", VISITORS_FILES_ONLY));
                }
                // The managed Runtime reaches neither the parent's Library nor
                // its models. A yes would open nothing, so nobody is asked.
                // What Archive asks about its opened file goes on to Home.
                let service = elastos_common::localhost::service_name(resource);
                if auth_dir != ctx.data_dir
                    && target != RequestTarget::OpenedArchive
                    && matches!(service, Some("object" | "model"))
                {
                    return Ok(bridge_error_envelope(id, "denied", NOT_FOR_INSTALLED_APPS));
                }
                let agents = ctx.principal_id.as_deref();
                if let Some(reason) =
                    crate::principal_did::why_an_agent_cannot_ask(agents, resource).or_else(|| {
                        crate::principal_did::why_it_cannot_ask(
                            resource,
                            action,
                            ctx.principal_did.as_deref(),
                        )
                    })
                {
                    return Ok(serde_json::json!({
                        "id": id,
                        "response": resource_error_response("denied", reason),
                    }));
                }
                let resource_id = elastos_runtime::capability::ResourceId::new(resource);

                // Home's own Wallet shows the wallet of whoever opened it. No other
                // app can ask, and no person can say yes to one.
                if crate::principal_did::is_wallet_service(resource) {
                    let its_own = is_its_own_name(ctx, resource)
                        && ctx
                            .manifest_capabilities
                            .iter()
                            .any(|bound| crate::principal_did::is_wallet_service(&bound.resource));
                    if !its_own {
                        return Ok(bridge_error_envelope(id, "denied", NOT_WALLET));
                    }
                }

                // A launch name is never put to the shell. The bridge answers
                // at once from what it holds for this caller: a grant for the
                // content's pattern, to read, or for the output's pattern, to
                // read or to write; or `not_found`.
                if target == RequestTarget::Launch {
                    use elastos_runtime::capability::Action::{Read, Write};
                    let bound = ctx.launch.as_ref().is_some_and(|launch| match resource {
                        _ if launch.viewer.is_some() => {
                            let viewer = launch.viewer.as_ref();
                            viewer.is_some_and(|viewer| viewer.gives(resource, action))
                        }
                        LAUNCH_CONTENT_PATTERN => action == Read && launch.paid.is_none(),
                        LAUNCH_OUTPUT_PATTERN => {
                            matches!(action, Read | Write) && launch.paid.is_none()
                        }
                        _ => false,
                    });
                    let response = match bound {
                        true => give(ctx, resource_id, action, Default::default()),
                        false => resource_error_response("not_found", NO_LAUNCH),
                    };
                    return Ok(serde_json::json!({"id": id, "response": response}));
                }

                // The person opened an app of Home's own, so nobody is asked
                // again for its names. Nothing else can ask for one, not even
                // with a pattern that covers it. A service of Home that this app
                // shows is there for every app, and the others get a card for it.
                // So is the record of Assistant's conversations.
                let service = crate::principal_did::home_service(resource);
                let record = (resource == crate::provider_resource::ASSISTANT_WORKSPACE)
                    .then(|| resource.to_owned());
                let shown = service
                    .map(|service| service.resource())
                    .or(record)
                    .filter(|name| resource == *name && is_its_own_name(ctx, name));
                let its_name = crate::provider_resource::home_app_name(resource);
                if let Some(name) = its_name.map(str::to_owned).or(shown) {
                    use elastos_compute::providers::screen::words::Service;
                    use elastos_runtime::capability::Action::{Read, Write};
                    let its_own = resource == name
                        && is_its_own_name(ctx, &name)
                        && matches!(action, Read | Write);
                    // How Home looks to a visitor is refused where it is saved.
                    let saves = service.is_some_and(|it| it != Service::Settings);
                    if its_own && action == Write && visits && saves {
                        let why = say!("server.guests_cannot_save_on_this_home");
                        return Ok(bridge_error_envelope(id, "denied", why));
                    }
                    let response = match its_own {
                        true => give(ctx, resource_id, action, Default::default()),
                        false => resource_error_response("denied", ONLY_HOMES_OWN_APP),
                    };
                    return Ok(serde_json::json!({"id": id, "response": response}));
                }

                // Home answers these for the file the person opened, and only
                // then. So the person is not asked again, and no other app
                // gets one.
                if target == RequestTarget::OpenedArchive {
                    let app = elastos_common::CapsuleId(ctx.capsule_id.clone());
                    let archive = match component {
                        Some(component) => component.runs_as(&app, "archive-manager").await,
                        None => false,
                    };
                    let response = match archive {
                        true => give(ctx, resource_id, action, Default::default()),
                        false => resource_error_response("denied", OPENED_ARCHIVE_DENIAL),
                    };
                    return Ok(serde_json::json!({"id": id, "response": response}));
                }

                // Nor is a service that an own app of Home shows. Opening the app
                // is the person's yes. Any other app is asked for below.
                if let Some(service) = service {
                    if has_from_the_start(ctx, service, action).await {
                        if visits && action == elastos_runtime::capability::Action::Write {
                            let why = say!("server.guests_cannot_save_on_this_home");
                            return Ok(bridge_error_envelope(id, "denied", why));
                        }
                        let response = give(ctx, resource_id, action, Default::default());
                        return Ok(serde_json::json!({"id": id, "response": response}));
                    }
                }

                // Nor is this. Opening one of Home's own apps is the person's yes,
                // and nobody can say yes for another app.
                if let Some((pattern, app, why)) = own_app_right(target) {
                    use elastos_runtime::capability::Action::{Read, Write};
                    let named =
                        resource == pattern && (action == Read || action == Write && !visits);
                    if !named || ask_own(ctx, app, None).await["status"] != "ok" {
                        return Ok(bridge_error_envelope(id, "denied", why));
                    }
                    let response = give(ctx, resource_id, action, Default::default());
                    return Ok(serde_json::json!({"id": id, "response": response}));
                }

                if let (Some(dir), Some(principal)) =
                    (auth_dir.as_deref(), ctx.principal_id.as_deref())
                {
                    if let Err(error) = crate::agents::refuse_inactive_agent(dir, principal) {
                        return Ok(serde_json::json!({
                            "id": id,
                            "response": {
                                "type": "error",
                                "code": "agent_inactive",
                                "message": error.to_string(),
                            },
                        }));
                    }
                }

                // The authenticated launch authorizes one read of this document.
                // The first request consumes it. A later request for that URI
                // is refused here, before a shell poll.
                if action == elastos_runtime::capability::Action::Read {
                    if let Some(component) = component {
                        use elastos_compute::providers::LaunchRead;
                        let app = elastos_common::CapsuleId(ctx.capsule_id.clone());
                        // The permission comes first: when nobody can sign it, the
                        // person's document is not read and not used up.
                        let mut given = None;
                        if component.launch_document(&app).await.as_deref() == Some(resource) {
                            let once = elastos_runtime::capability::TokenConstraints::new(
                                0,
                                false,
                                None,
                                Some(1),
                            );
                            let response = give(ctx, resource_id.clone(), action, once);
                            if response["type"] == "error" {
                                return Ok(serde_json::json!({"id": id, "response": response}));
                            }
                            given = Some(response);
                        }
                        let response = match component.claim_launch_read(&app, resource).await {
                            LaunchRead::Granted => given,
                            LaunchRead::Spent => Some(resource_error_response(
                                "document_read_spent",
                                "this document was already read",
                            )),
                            LaunchRead::Absent => None,
                        };
                        if let Some(response) = response {
                            return Ok(serde_json::json!({"id": id, "response": response}));
                        }
                    }
                }

                let guard = |request_id: String, turn| {
                    PendingBridgeRequestGuard::new(
                        ctx.pending_store.clone(),
                        ctx.capability_manager.clone(),
                        ctx.stop.clone(),
                        request_id,
                        turn,
                    )
                };
                // The app asked this before and went on. Its question stands, or
                // the person answered it meanwhile. From here on it is this
                // call's own, with nothing between: a call that is dropped takes
                // it back.
                let caller = elastos_runtime::session::SessionId(ctx.capsule_id.clone());
                let mut turn = capability_wait::turn(&resource_id).await;
                let did = ctx.principal_did.as_deref();
                let stood = ctx
                    .pending_store
                    .take_up(&caller, did, &resource_id, action);
                let stood = stood.await;
                let answered = stood.as_ref().is_some_and(|it| !it.is_pending());
                let stood = stood.map(|it| (guard(it.id.to_string(), turn.take()), it.id));

                // The person answered this before, and their answers last.
                let before = match answered {
                    true => None,
                    false => {
                        answered_before(ctx, auth_dir.as_deref(), &resource_id, action, &reason)
                            .await
                    }
                };
                if let Some(before) = before {
                    // So the question that stands asks for nothing any more.
                    if let Some((stood, _)) = stood {
                        stood.take_back().await;
                    }
                    return Ok(match before {
                        Ok(token) => {
                            serde_json::json!({"id": id, "response": capability_token_response(&token)})
                        }
                        Err(why) => bridge_error_envelope(id, "denied", why),
                    });
                }

                // Create a pending request — the shell decides whether to grant.
                let asked = match stood {
                    Some((waiting, id)) => Ok((waiting, id.to_string())),
                    None => {
                        let made = crate::api::handlers::capability::create_request_retiring_as(
                            &ctx.pending_store,
                            &ctx.capability_manager,
                            ctx.host_state.as_deref(),
                            (caller, ctx.principal_did.clone()),
                            resource_id.clone(),
                            action,
                            reason,
                        )
                        .await;
                        let id = made.id.to_string();
                        match made.status {
                            elastos_runtime::capability::RequestStatus::Denied {
                                reason, ..
                            } => Err(reason),
                            _ => Ok((guard(id.clone(), turn), id)),
                        }
                    }
                };

                match asked {
                    Err(reason) => {
                        tracing::info!(
                            "bridge: no room for {} {} of capsule '{}': {}",
                            action,
                            recorded_resource(ctx, resource),
                            ctx.capsule_id,
                            reason,
                        );
                        // No person said no to this.
                        resource_error_response("unavailable", &reason)
                    }
                    Ok((mut waiting, request_id)) => {
                        // Poll for the shell's decision (AutoGrantEngine or manual).
                        // The shell polls /api/capability/pending and grants/denies.
                        // When the time of this wait is over, the question stands,
                        // and the app takes it up again. When the app gives the call
                        // up, the question goes with it.
                        use elastos_runtime::capability::RequestStatus;
                        let until = tokio::time::Instant::now() + WAIT_FOR_A_PERSON;
                        let token = loop {
                            // A stop requested for this activation ends the wait
                            // now (M1-R A10-R): a guest whose call waits up to 30 s
                            // for the shell must not hold the stop for that long.
                            if ctx.stop.as_ref().is_some_and(|stop| {
                                stop.requested.load(std::sync::atomic::Ordering::Acquire)
                            }) {
                                if let Some(stop) = &ctx.stop {
                                    stop.cancelled
                                        .store(true, std::sync::atomic::Ordering::Release);
                                }
                                tracing::info!(
                                    "bridge: cancelled {} {} for capsule '{}'",
                                    action,
                                    recorded_resource(ctx, resource),
                                    ctx.capsule_id,
                                );
                                return Ok(bridge_error_envelope(
                                    id,
                                    "cancelled",
                                    "the activation was stopped",
                                ));
                            }
                            let status = match tokio::time::Instant::now() < until {
                                true => {
                                    let request = ctx.pending_store.get_request(&request_id).await;
                                    request.map(|request| request.status)
                                }
                                // An answer that came at this moment is an answer.
                                false => waiting.let_stand().await,
                            };
                            match status {
                                Some(RequestStatus::Granted { token, .. }) => {
                                    waiting.disarm().await;
                                    break token;
                                }
                                Some(RequestStatus::Denied { reason, .. }) => {
                                    waiting.disarm().await;
                                    tracing::info!(
                                        "bridge: denied {} {} for capsule '{}': {}",
                                        action,
                                        recorded_resource(ctx, resource),
                                        ctx.capsule_id,
                                        reason,
                                    );
                                    return Ok(bridge_error_envelope(id, "denied", &reason));
                                }
                                Some(RequestStatus::Expired) => {
                                    let why = "capability request expired";
                                    return Ok(bridge_error_envelope(id, "expired", why));
                                }
                                Some(RequestStatus::Pending) | None => {}
                            }
                            if waiting.is_over() {
                                tracing::info!(
                                    "bridge: nobody answered yet: {} {} for capsule '{}' stands",
                                    action,
                                    recorded_resource(ctx, resource),
                                    ctx.capsule_id,
                                );
                                return Ok(still_waits(id));
                            }
                            let poll =
                                std::time::Duration::from_millis(CAPABILITY_APPROVAL_POLL_MS);
                            tokio::time::sleep(poll).await;
                        };
                        tracing::info!(
                            "bridge: shell granted {} {} to capsule '{}'",
                            action,
                            recorded_resource(ctx, resource),
                            ctx.capsule_id,
                        );
                        note_kept_answer(ctx, auth_dir.as_deref(), &token);
                        capability_token_response(&token)
                    }
                }
            } else {
                // Infrastructure trust domain: this capsule was launched without
                // a capability context (e.g. gateway service-plane capsules).
                // Capability requests are denied — infrastructure capsules should
                // not need user-facing capabilities.
                tracing::warn!(
                    "bridge: infrastructure capsule requested capability {} {} (denied)",
                    resource,
                    action_str,
                );
                serde_json::json!({
                    "type": "error",
                    "code": "infrastructure_capsule",
                    "message": "infrastructure capsules do not participate in user capability approval",
                })
            }
        }

        "ping" => serde_json::json!({"type": "pong"}),

        "get_runtime_info" => serde_json::json!({
            "type": "runtime_info",
            "version": env!("ELASTOS_VERSION"),
            "capsule_count": 0,
        }),

        request_type if is_runtime_control_request(request_type) => serde_json::json!({
            "type": "error",
            "code": "not_capsule_kernel_abi",
            "message": format!("{} is not exposed through the capsule kernel ABI", request_type),
        }),

        _ => serde_json::json!({
            "type": "error",
            "code": "unknown_request",
            "message": format!(say!("server.unknown_request_type_request_type"), request_type = request_type),
        }),
    };

    // The person answered whom the app means.
    let response = match (ctx, choosing) {
        (Some(ctx), Some(_one)) if response["type"] == "capability_token" => {
            use crate::collaboration_direct_messages::app_inbox::AppCall;
            let result = answer_message_call(ctx, Some(AppCall::Chosen)).await;
            serde_json::json!({ "type": "resource_result", "result": result })
        }
        _ => response,
    };

    Ok(serde_json::json!({
        "id": id,
        "response": response,
    }))
}

/// What this app asks its person, when an answer to it can be a kept one. A
/// visitor keeps none, a program that is no signed app has none, and a locked
/// Home reads none.
pub(super) fn lasting_ask<'a>(
    ctx: &'a BridgeContext,
    auth_dir: Option<&'a Path>,
    resource: &'a ResourceId,
    action: &'a str,
) -> Option<crate::app_answers::Ask<'a>> {
    let stop = ctx.stop.as_ref().filter(|stop| stop.guest.is_none())?;
    let (app, dir) = (stop.bundle_app.as_ref()?, auth_dir?);
    let ask = crate::app_answers::Ask {
        dir,
        person: ctx.principal_id.as_deref()?,
        publisher_did: &app.publisher_did,
        app_name: &app.name,
        resource: resource.as_str(),
        action,
    };
    (!crate::shared_files::home_is_locked(dir)).then_some(ask)
}

/// The person answered while the app waited. If they said "Always", the right
/// stands on a kept yes from its first use, and ends with it.
pub(super) fn note_kept_answer(
    ctx: &BridgeContext,
    auth_dir: Option<&Path>,
    token: &CapabilityToken,
) {
    use crate::app_answers::{given, said, Said};
    // "Only this time" stands on itself, also where an older "Always" is kept.
    if token.constraints().max_uses().is_some() {
        return;
    }
    let action = token.action().to_string();
    let Some(ask) = lasting_ask(ctx, auth_dir, token.resource(), &action) else {
        return;
    };
    let now = crate::auth::now_ts();
    if let Said::Yes(id) = said(&ask, now) {
        given(&ctx.capsule_id, *token.id(), ask.dir, &id, now);
    }
}

/// With so many rights, one run gets no more from the answers of before. Its
/// end writes all of them down at once, and there is room for as many as the
/// person can still be asked for at a time.
pub(super) const MOST_RIGHTS_WITHOUT_A_QUESTION: usize = crate::api::handlers::settle::PENDING_CAP
    - elastos_runtime::capability::pending::MAX_PENDING_PER_SESSION;

/// What the person of this app answered before, when their answers last. Home
/// gives the right for this run as after a press in Inbox: it stands in the
/// list of rights, every use of it is checked, and a revoke ends it. An app
/// that asks again gets the right that it has. `None` means that the person is
/// asked.
pub(super) async fn answered_before(
    ctx: &BridgeContext,
    auth_dir: Option<&Path>,
    resource: &ResourceId,
    action: Action,
    reason: &str,
) -> Option<std::result::Result<CapabilityToken, &'static str>> {
    use crate::app_answers::{given, said, stands_on, used, Said, SAID_NO};
    let action_name = action.to_string();
    let ask = lasting_ask(ctx, auth_dir, resource, &action_name)?;
    let now = crate::auth::now_ts();
    let before = said(&ask, now);
    let kept = match &before {
        Said::Nothing => return None,
        Said::No => return Some(Err(SAID_NO)),
        Said::ItsOwn => None,
        Said::Yes(id) => Some(id.as_str()),
    };
    let (run, did) = (ctx.capsule_id.as_str(), ctx.principal_did.as_deref());
    let rows = crate::api::handlers::capability::session_granted(&ctx.pending_store, run).await;
    for token in rows.iter().filter_map(|row| row.granted_token()) {
        // By its exact name: an app finds a right by the name it asked for.
        let same = token.resource() == resource
            && token.action() == action
            && token.constraints().max_uses().is_none()
            && kept.is_none_or(|id| stands_on(run, token.id(), id, now));
        let manager = &ctx.capability_manager;
        if same
            && manager
                .can_still_validate_for_principal(token, run, did)
                .await
        {
            // Whoever takes the answer back finds this right in the list.
            if said(&ask, now) != before {
                return None;
            }
            used(run, token.id(), now);
            return Some(Ok(token.clone()));
        }
    }
    if rows.len() >= MOST_RIGHTS_WITHOUT_A_QUESTION {
        return None;
    }
    let issue = || {
        ctx.capability_manager
            .issue_for_principal_did(
                &ctx.capsule_id,
                ctx.principal_did.clone(),
                resource.clone(),
                action,
                elastos_runtime::capability::TokenConstraints::default(),
                None,
            )
            .map_err(|_| NOBODY_SIGNED)
    };
    // The list of rights is held by another call for a moment only. When it
    // stays busy or full, the person is asked, as without an answer.
    let mut recorded = None;
    for _ in 0..64 {
        recorded = ctx
            .pending_store
            .record_approved_session_grant(
                elastos_runtime::session::SessionId(ctx.capsule_id.clone()),
                resource.clone(),
                action,
                reason.to_owned(),
                issue,
            )
            .ok();
        if recorded.is_some() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let (request, token) = recorded?;
    // Taken back meanwhile: whoever did that looked for this right before it
    // stood in the list, so it ends here.
    if said(&ask, now) != before {
        let why = "the answer behind it was taken back";
        let settler = elastos_runtime::capability::pending::Settler::Runtime;
        let _ = ctx.capability_manager.revoke(*token.id(), why).await;
        ctx.pending_store
            .revoke_request_by(request.as_str(), why, settler)
            .await;
        return None;
    }
    if let Some(id) = kept {
        given(&ctx.capsule_id, *token.id(), ask.dir, id, now);
    }
    Some(Ok(token))
}

pub(super) fn encode_bridge_capability_token(
    token: &elastos_runtime::capability::token::CapabilityToken,
) -> String {
    crate::app_grant_id::id_for_app(token).unwrap_or_default()
}

/// The guest's grant line. A once grant carries `max_uses`. An expiring
/// grant carries `expires_at_ms`. A session grant stays the two-field line.
pub(super) fn grant_line(
    id: &str,
    max_uses: Option<u64>,
    expires_at_ms: Option<u64>,
) -> serde_json::Value {
    let mut response = serde_json::Map::new();
    response.insert(
        "type".into(),
        serde_json::Value::String("capability_token".into()),
    );
    response.insert("token".into(), serde_json::Value::String(id.to_string()));
    if let Some(uses) = max_uses {
        response.insert("max_uses".into(), serde_json::json!(uses));
    }
    if let Some(at) = expires_at_ms {
        response.insert("expires_at_ms".into(), serde_json::json!(at));
    }
    serde_json::Value::Object(response)
}

pub(super) const NOBODY_SIGNED: &str = "nobody could sign the permission";

/// Gives this app the permission, or says that nobody could sign it now.
pub(super) fn give(
    ctx: &BridgeContext,
    resource: ResourceId,
    action: elastos_runtime::capability::Action,
    limits: elastos_runtime::capability::TokenConstraints,
) -> serde_json::Value {
    let person = ctx.principal_did.clone();
    let manager = &ctx.capability_manager;
    match manager.issue_for_principal_did(&ctx.capsule_id, person, resource, action, limits, None) {
        Ok(token) => capability_token_response(&token),
        Err(_) => resource_error_response("not_signed", NOBODY_SIGNED),
    }
}

/// What an app of this Runtime gets for its grant.
pub(super) fn capability_token_response(token: &CapabilityToken) -> serde_json::Value {
    let mut line = grant_line(
        &encode_bridge_capability_token(token),
        token.constraints().max_uses().map(u64::from),
        token
            .expiry()
            .map(|expiry| expiry.unix_secs.saturating_mul(1_000)),
    );
    // The app can have asked by a number, and holds the right to this person.
    let right = token.resource().as_str();
    if command_set::Reach::named(right).is_some() {
        line["resource"] = right.into();
    }
    line
}

/// What a program gets whose Runtime answers over HTTP. Only that Runtime can
/// open the id, so it says itself what limits the grant.
pub(super) fn remote_capability_token_response(
    id: &str,
    answer: &serde_json::Value,
) -> serde_json::Value {
    let limit = |name: &str| answer.get(name).and_then(serde_json::Value::as_u64);
    grant_line(id, limit("max_uses"), limit("expires_at_ms"))
}
