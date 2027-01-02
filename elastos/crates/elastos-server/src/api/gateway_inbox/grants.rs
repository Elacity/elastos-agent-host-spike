//! How Inbox decides a request for a right and settles its grant.

use super::*;

pub(super) async fn decide_capability(
    coords: &crate::runtime_control::RuntimeCoords,
    request_id: &str,
    approve: bool,
) -> anyhow::Result<String> {
    decide_capability_for(coords, request_id, approve.then_some("session")).await
}

/// `allowed` is how long the Runtime gives the right: for one use, or for this
/// run of the app. `None` is a no.
pub(super) async fn decide_capability_for(
    coords: &crate::runtime_control::RuntimeCoords,
    request_id: &str,
    allowed: Option<&str>,
) -> anyhow::Result<String> {
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let (path, body, done) = if let Some(duration) = allowed {
        (
            "grant",
            serde_json::json!({
                "request_id": request_id,
                "duration": duration,
                "rationale": "Approved in Inbox",
            }),
            "Approved.",
        )
    } else {
        (
            "deny",
            serde_json::json!({"request_id": request_id, "reason": "Denied in Inbox"}),
            "Denied.",
        )
    };
    let mut shell = cached_shell(&client, coords).await?;
    let mut response = client
        .post(format!("{}/api/capability/{path}", coords.api_url))
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .json(&body)
        .send()
        .await?;
    if response.status() == StatusCode::UNAUTHORIZED {
        forget_shell_url(&coords.api_url);
        shell = cached_shell(&client, coords).await?;
        response = client
            .post(format!("{}/api/capability/{path}", coords.api_url))
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .json(&body)
            .send()
            .await?;
    }
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let message = if text.trim().is_empty() {
            status.to_string()
        } else {
            text
        };
        return Err(anyhow::Error::new(PlaneStatus {
            code: status.as_u16(),
            message,
        }));
    }
    Ok(done.to_string())
}

pub(super) async fn approve_for(
    data_dir: &std::path::Path,
    request_id: &str,
    duration: &str,
) -> anyhow::Result<String> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    decide_capability_for(&coords, request_id, Some(duration)).await
}

pub(in super::super) async fn deny_runtime_capability_request(
    data_dir: &std::path::Path,
    request_id: &str,
) -> anyhow::Result<String> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    decide_capability(&coords, request_id, false).await
}

pub(super) async fn answer_agent_ask(
    data_dir: &std::path::Path,
    caller: &str,
    request_id: &str,
    approve: bool,
) -> anyhow::Result<String> {
    let coords = crate::api::agent_plane::live_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("agent runtime is not running"))?;
    let pending = read_pending(&coords).await?;
    let Some(ask) = pending.iter().find(|row| row.request_id == request_id) else {
        let person = crate::auth::stored_principal_record(data_dir, caller)
            .ok()
            .flatten()
            .is_some_and(|record| record.kind == crate::auth::PrincipalKind::Human);
        if person && !crate::agents::owner_is_admin_now(data_dir, caller)? {
            anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
        }
        // The same answer as under the gate below: who comes a moment later hears no other.
        anyhow::bail!(super::super::QUESTION_OVER);
    };
    if ask.agent_id.is_empty() {
        anyhow::bail!("the asking session has ended");
    }
    let agents = owned_agents(data_dir);
    let Some(agent) = agents.iter().find(|agent| agent.id == ask.agent_id) else {
        anyhow::bail!("{}", not_owner(caller, "this agent"));
    };
    if agent.owner != caller {
        anyhow::bail!("{}", not_owner(caller, &agent.name));
    }
    if !crate::agents::owner_is_admin_now(data_dir, caller)? {
        anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
    }
    if let Err(error) = crate::agents::stored_agent(data_dir, caller, &ask.agent_id) {
        let _ = sign_agent_grant(data_dir, caller, ask, request_id, "denied", "denied");
        let _ = decide_capability(&coords, request_id, false).await;
        return Err(error);
    }
    if let Err(reason) = agent_ask_location(agent, ask) {
        sign_agent_grant(data_dir, caller, ask, request_id, "denied", "denied").map_err(
            |error| super::super::inbox_audit_refusal(error, say!("server.deny_this_ask_again")),
        )?;
        decide_capability(&coords, request_id, false).await?;
        anyhow::bail!("{reason}");
    }
    // One answer at a time, so two approvals of one ask mint one grant.
    #[cfg(test)]
    super::super::gateway_tests::seams::pause_before_answer_gate(data_dir).await;
    let _gate = grant_answer_gate().lock().await;
    // A demotion commits under this gate, so the role read here holds until the grant.
    if !crate::agents::owner_is_admin_now(data_dir, caller)? {
        anyhow::bail!(crate::agents::OWNER_NOT_ADMIN);
    }
    let again = read_pending(&coords).await?;
    let Some(row) = again.iter().find(|item| item.request_id == request_id) else {
        anyhow::bail!(super::super::QUESTION_OVER);
    };
    if !approve {
        sign_agent_grant(data_dir, caller, row, request_id, "denied", "denied").map_err(
            |error| super::super::inbox_audit_refusal(error, say!("server.deny_this_ask_again")),
        )?;
        return decide_capability(&coords, request_id, false).await;
    }
    // The signed approval exists before the mint. A crash before the send
    // leaves that row and no grant. `sent` is the marker that the request
    // left this process. After that marker, a crash, a timeout, or a failed
    // minted row is unresolved. `not_granted` is only a refusal the plane
    // answered before any mint.
    sign_agent_grant(data_dir, caller, row, request_id, "approved", "approved").map_err(
        |error| super::super::inbox_audit_refusal(error, say!("server.approve_this_ask_again")),
    )?;
    #[cfg(test)]
    if super::super::gateway_tests::seams::take_grant_kind(data_dir, "before-send") {
        anyhow::bail!("crash before the send");
    }
    sign_agent_grant(data_dir, caller, row, request_id, "sent", "sent").map_err(|error| {
        super::super::inbox_audit_refusal(
            error,
            say!("server.this_approval_is_settled_the_next_time_home"),
        )
    })?;
    #[cfg(test)]
    if super::super::gateway_tests::seams::grant_kind_is(data_dir, "timeout") {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()?;
        let shell = cached_shell(&client, &coords).await?;
        let hurried = reqwest::Client::builder()
            .timeout(Duration::from_millis(40))
            .build()?;
        let _ = hurried
            .post(format!("{}/api/capability/grant", coords.api_url))
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .json(&serde_json::json!({
                "request_id": request_id,
                "duration": "session",
                "rationale": "Approved in Inbox",
            }))
            .send()
            .await;
        let _ = sign_agent_grant(
            data_dir,
            caller,
            row,
            request_id,
            "unresolved",
            "the plane timed out",
        );
        anyhow::bail!("the plane timed out");
    }
    match decide_capability(&coords, request_id, true).await {
        Err(error) if plane_refused(&error) => {
            revoke_capability(&coords, request_id).await;
            let _ = sign_agent_grant(
                data_dir,
                caller,
                row,
                request_id,
                "not_granted",
                "not_granted",
            );
            Err(error)
        }
        Ok(answered) => {
            #[cfg(test)]
            if super::super::gateway_tests::seams::take_grant_kind(data_dir, "after-mint") {
                anyhow::bail!("crash after the mint");
            }
            match sign_agent_grant(data_dir, caller, row, request_id, "minted", "minted") {
                Ok(()) => Ok(answered),
                Err(error) => {
                    let _ = sign_agent_grant(
                        data_dir,
                        caller,
                        row,
                        request_id,
                        "unresolved",
                        "the minted row failed",
                    );
                    Err(error)
                }
            }
        }
        Err(error) => {
            let _ = sign_agent_grant(
                data_dir,
                caller,
                row,
                request_id,
                "unresolved",
                "the request was sent and the mint was not recorded",
            );
            Err(error)
        }
    }
}

pub(in crate::api) fn grant_answer_gate() -> &'static tokio::sync::Mutex<()> {
    static GATE: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    GATE.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[cfg(test)]
pub(super) fn plane_conflict(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<PlaneStatus>()
        .is_some_and(|status| status.code == 409)
}

pub(super) fn plane_refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<PlaneStatus>()
        .is_some_and(|status| (400..500).contains(&status.code))
}

pub(super) fn grant_reason(
    caller: &str,
    ask: &RuntimeCapabilityPendingRequest,
    cause: &str,
) -> String {
    serde_json::json!({
        "cause": cause,
        "principal": caller,
        "session": ask.session_id,
        "agent": ask.agent_id,
        "capsule": ask.agent_id,
        "resource": ask.resource,
    })
    .to_string()
}

pub(super) fn sign_agent_grant(
    data_dir: &std::path::Path,
    caller: &str,
    ask: &RuntimeCapabilityPendingRequest,
    request_id: &str,
    kind: &str,
    cause: &str,
) -> anyhow::Result<()> {
    #[cfg(test)]
    if kind == "minted"
        && super::super::gateway_tests::seams::take_grant_kind(data_dir, "minted-row")
    {
        anyhow::bail!("the minted row failed");
    }
    #[cfg(test)]
    if kind == "sent" && super::super::gateway_tests::seams::take_grant_kind(data_dir, "sent") {
        anyhow::bail!("injected agent grant audit failure");
    }
    #[cfg(test)]
    if super::super::gateway_tests::seams::take_grant_fault(data_dir, false) {
        anyhow::bail!("injected agent grant audit failure");
    }
    crate::auth::append_audit_event(
        data_dir,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!(
                "audit:{}",
                super::super::gateway_home_token::uuid_like_token()
            ),
            event_type: format!("agent.grant.{kind}"),
            principal_id: Some(caller.to_string()),
            proof_binding_id: None,
            session_id: Some(ask.session_id.clone()),
            challenge_id: Some(request_id.to_string()),
            capsule_id: Some(ask.agent_id.clone()),
            result: kind.to_string(),
            reason: grant_reason(caller, ask, cause),
            occurred_at: now_ts(),
            signer_did: None,
            signature: None,
        },
    )
}

/// Withdraws grants of an app in the Runtime that runs apps. The caller has
/// ended the right in `home_door` first. A grant that is gone already is no
/// error. `true` when the Runtime ended every one of them now.
#[cfg(unix)]
pub(in super::super) async fn withdraw_app_grants(
    data_dir: &std::path::Path,
    request_ids: &[String],
) -> anyhow::Result<bool> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let shell = home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await?;
    let mut ended = Ok(true);
    for id in request_ids {
        let mut url = reqwest::Url::parse(&coords.api_url)?;
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("local runtime has no address"))?
            .extend(["api", "capability", id]);
        // Without an answer the others would wait for theirs in vain too.
        let answer = client
            .delete(url)
            .header(AUTHORIZATION, format!("Bearer {shell}"))
            .send()
            .await?;
        // The Runtime answers 404 for one it does not know and 400 for one
        // that is not granted any more.
        match answer.status() {
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST => ended = ended.map(|_| false),
            _ => {
                if let Err(error) = answer.error_for_status() {
                    ended = Err(error.into());
                }
            }
        }
    }
    ended
}

/// Withdraws an agent's grant in the Runtime behind `coords`. An app's right
/// is also on record in `home_door`; `gateway_app_rights` ends both.
pub(super) async fn revoke_capability(
    coords: &crate::runtime_control::RuntimeCoords,
    request_id: &str,
) {
    let Ok(client) = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return;
    };
    let Ok(shell) = home_attach_shell(&client, &coords.api_url, &coords.attach_secret).await else {
        return;
    };
    let url = format!("{}/api/capability/{request_id}", coords.api_url);
    let _ = client
        .delete(url)
        .header(AUTHORIZATION, format!("Bearer {shell}"))
        .send()
        .await;
}

pub(super) fn copied_grant(
    event: &elastos_runtime::auth::RuntimeAuditEventV1,
) -> (String, RuntimeCapabilityPendingRequest) {
    let mut principal = event.principal_id.clone().unwrap_or_default();
    let mut ask = RuntimeCapabilityPendingRequest {
        request_id: event.challenge_id.clone().unwrap_or_default(),
        agent_id: event.capsule_id.clone().unwrap_or_default(),
        session_id: event.session_id.clone().unwrap_or_default(),
        resource: String::new(),
        ..Default::default()
    };
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&event.reason) {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        if !text("principal").is_empty() {
            principal = text("principal");
        }
        if !text("session").is_empty() {
            ask.session_id = text("session");
        }
        if !text("agent").is_empty() {
            ask.agent_id = text("agent");
        }
        if ask.agent_id.is_empty() && !text("capsule").is_empty() {
            ask.agent_id = text("capsule");
        }
        if !text("resource").is_empty() {
            ask.resource = text("resource");
        }
    }
    if ask.resource.is_empty() {
        ask.resource = event.reason.clone();
    }
    (principal, ask)
}

pub(super) async fn grant_was_minted(data_dir: &std::path::Path, request_id: &str) -> bool {
    let Some(runtime) = crate::api::agent_plane::plane_runtime(data_dir) else {
        return false;
    };
    let Some((store, _, _)) = runtime.instance_authority_plane() else {
        return false;
    };
    store
        .get_request(request_id)
        .await
        .is_some_and(|request| request.is_granted())
}

/// An approved row with no later close is settled once. No `sent` marker means
/// the request never left, so the close is `not_sent`. A `sent` marker means
/// the request left: `crash after the mint` when the grant is still live, and
/// otherwise that the mint was not recorded. The close copies the approved
/// row's principal, session, agent, capsule, and resource.
pub(crate) async fn settle_unminted_agent_grants(data_dir: &std::path::Path) -> anyhow::Result<()> {
    let chain = crate::auth::reads::AuditChainView::read(data_dir)?;
    let mut open = Vec::new();
    let mut sent = std::collections::HashSet::new();
    for event in chain.rows() {
        let Some(id) = event.challenge_id.clone() else {
            continue;
        };
        match event.event_type.as_str() {
            "agent.grant.not_granted"
            | "agent.grant.minted"
            | "agent.grant.unresolved"
            | "agent.grant.not_sent" => {
                open.retain(|row: &elastos_runtime::auth::RuntimeAuditEventV1| {
                    row.challenge_id.as_deref() != Some(id.as_str())
                });
                sent.remove(&id);
            }
            "agent.grant.sent" => {
                sent.insert(id);
            }
            "agent.grant.approved"
                if open
                    .iter()
                    .all(|row| row.challenge_id.as_deref() != Some(id.as_str())) =>
            {
                open.push(event.clone());
            }
            _ => {}
        }
    }
    for event in &open {
        let id = event.challenge_id.clone().unwrap_or_default();
        let (principal, ask) = copied_grant(event);
        let (kind, cause) = if sent.contains(&id) {
            if grant_was_minted(data_dir, &id).await {
                ("unresolved", "crash after the mint")
            } else {
                (
                    "unresolved",
                    "the request was sent and the mint was not recorded",
                )
            }
        } else {
            ("not_sent", "crash before the send")
        };
        if let Err(error) = sign_agent_grant(data_dir, &principal, &ask, &id, kind, cause) {
            eprintln!("[gateway] grant settle skipped for {id}: {error:#}");
        }
    }
    Ok(())
}

#[rustfmt::skip]
pub(in super::super) fn provider_install_owner(data: &std::path::Path, launch: &RequiredHomeLaunchToken) -> anyhow::Result<()> {
    anyhow::ensure!(launch.launch_context.executable_actor == INBOX_CAPSULE_ID && launch.context.root().kind() == Some(crate::auth::PrincipalKind::Human), "admin passkey required for provider install");
    ensure_admin_context(data, &launch.context)
}
/// The other install cards list what a separate, confined program may do. A
/// connection module has no such list: it is part of Home.
pub(super) fn connection_module_card(
    data: &std::path::Path,
    request: &crate::provider_install::InstallRequest,
) -> (String, String) {
    let name = crate::provider_install::stored_bundle_name(data, &request.bundle_cid)
        .unwrap_or_else(|| "without a readable name".into());
    let next = if crate::connection_module::SUPPORTED {
        say!("server.after_you_approve_it_choose_it_in_system")
    } else {
        crate::connection_module::UNSUPPORTED
    };
    // Without a readable manifest there is nothing to say about a pass, and the
    // approval refuses it.
    let pass = crate::provider_install::stored_pass(data, &request.bundle_cid);
    let next = match pass.ok().flatten() {
        Some(pass) => format!(
            say!("server.this_module_comes_with_a_pass_you_can"),
            pass = pass.canonical_item_id(),
            next = next
        ),
        None => next.to_string(),
    };
    (
        say!("server.install_a_connection_module").into(),
        format!(
            say!("server.module_name_this_module_connects_your_home_to"),
            name = name.escape_debug(),
            next = next,
            publisher_did = request
                .publisher_did
                .strip_prefix("did:key:")
                .unwrap_or(&request.publisher_did),
            bundle_cid = request.bundle_cid
        ),
    )
}
#[rustfmt::skip]
pub(super) fn provider_install_answer(state: &GatewayState, launch: &RequiredHomeLaunchToken, cid: &str, approve: bool, token: Option<&str>) -> anyhow::Result<String> {
    let data = &state.data_dir; provider_install_owner(data, launch)?;
    let decision = if approve { "approved" } else { "denied" };
    // An approval names the passkey that approved it, which differs from the
    // session's proof when the admin signed in with a wallet. The token is
    // checked when it is consumed below, and must name this same passkey; a
    // token that cannot be read is refused there with its own error.
    let session_proof = launch.context.proof_binding_id.clone();
    let approver = match (approve, &session_proof) {
        (true, Some(session)) => Some(passkey_step_up_token_approver_unchecked(token.unwrap_or_default()).unwrap_or_else(|_| session.clone())),
        _ => session_proof.clone(),
    };
    let mut service = String::new();
    let audit = crate::provider_install::with_store(data, false, |store| {
        let request = store.pending.get(cid).context("provider install request is not pending")?.clone();
        service.clone_from(&request.scheme);
        if approve { crate::provider_install::ensure_scheme_free(store, &request)?; }
        let event = elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.into(), event_id: format!("audit:{}", gateway_home_token::uuid_like_token()),
            event_type: format!("provider.install.{decision}"), principal_id: Some(launch.context.principal_id().into()),
            proof_binding_id: approver.clone(), session_id: Some(launch.context.session_id().into()),
            challenge_id: Some(cid.into()), capsule_id: Some(INBOX_CAPSULE_ID.into()), result: decision.into(),
            reason: serde_json::to_string(&request)?, occurred_at: now_ts(), signer_did: None, signature: None,
        };
        #[cfg(test)]
        if super::super::gateway_tests::seams::take_grant_fault(data, false) { return Err(super::super::inbox_audit_refusal(anyhow::anyhow!("injected provider install audit failure"), "Review the install request and try again.")); }
        let event = crate::provider_install::sign_decision(data, event)?;
        if approve {
            let granted_at = crate::provider_install::claim_age(store, &request.scheme, cid).map_or(event.occurred_at, |age| age.min(event.occurred_at));
            store.grants.insert(cid.into(), crate::provider_install::Grant {
                request: request.clone(), granted_by_principal_id: launch.context.principal_id().into(),
                proof_binding_id: approver.clone().context("admin passkey required")?,
                granted_at, signed_approval: Some(event.clone()),
            });
        }
        if !approve { store.replacements.remove(cid); }
        store.pending.remove(cid);
        store.update_cards.remove(cid);
        // Check the complete candidate, including its signed receipt, before spending proof.
        crate::provider_install::validate_store(store)?;
        provider_install_owner(data, launch)?;
        if approve {
            let approved_by = consume_passkey_step_up_token_with_approver(data, token.unwrap_or_default(), launch, 180, crate::provider_install::APPROVE, &serde_json::to_value(&request)?)?;
            anyhow::ensure!(Some(approved_by) == approver, "passkey step-up approver changed");
            provider_install_owner(data, launch)?;
        } else {
            crate::auth::append_audit_event(data, event.clone())?;
        }
        Ok((event, true))
    })?;
    if approve {
        // The grant and authoritative signed approval are already one durable record.
        // Failure or interruption of this optional audit-feed copy cannot split them.
        #[cfg(test)]
        if super::super::gateway_tests::seams::take_grant_fault(data, true) { anyhow::bail!("injected interruption after durable install approval"); }
        if let Err(error) = crate::auth::append_audit_event(data, audit) {
            tracing::warn!(%error, "install approval saved; audit feed copy failed");
        }
    }
    let Some((_, word)) = crate::outside_services::told_name(&service) else {
        return Ok(format!(say!("server.install_request_decision"), decision = decision));
    };
    if approve {
        return Ok(format!(say!("server.the_service_word_starts_now"), word = word));
    }
    // The answer stands. What is left of the files goes with the next no.
    if let Err(error) = crate::outside_services::said_no(data, &service, cid) {
        tracing::warn!(%error, "The files of a declined service stay");
    }
    Ok(format!(say!("server.you_said_no_to_the_service_word"), word = word))
}
