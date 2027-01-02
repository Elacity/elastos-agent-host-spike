//! System's part for the key of a person's own identity: the renewal file, and
//! the exchange of a stolen key. `collaboration_profile_authority::renewal`
//! decides; this only asks who is there and for the passkey yes of this act.
use super::*;
use crate::collaboration_profile_authority as authority;
use crate::identity_renewal::RenewalRefusal;

pub(super) const EXCHANGE_AGENT_KEY: &str = "system.agent.exchange_key";
const KEEP_FILE: &str = "system.identity_key.keep_file";
const EXCHANGE: &str = "system.identity_key.exchange";
const CONFIRM_SECS: u64 = 180;

fn refuse(status: StatusCode, why: impl ToString) -> Response {
    (status, Json(serde_json::json!({"error": why.to_string()}))).into_response()
}

/// What the person can do something about is said to them. Anything else is
/// Home's own trouble and stays in its log.
fn answer<T: Serialize>(result: anyhow::Result<T>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => match error.downcast_ref::<RenewalRefusal>() {
            Some(refusal) => refuse(StatusCode::CONFLICT, refusal),
            None => {
                tracing::warn!("an identity key request failed: {error:#}");
                refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    say!("server.home_could_not_do_this_nothing_was_changed"),
                )
            }
        },
    }
}

/// The person at System, on a session that their own passkey opened.
struct Person {
    context: HomeLaunchTokenContext,
    principal_id: String,
    localhost_root: String,
    proof_binding_id: String,
}

fn person(state: &GatewayState, headers: &HeaderMap) -> Result<Person, RenewalRefusal> {
    let refused = || RenewalRefusal::new(say!("server.sign_in_with_your_passkey_first"));
    let context = require_home_launch_token_context(&state.data_dir, headers, SYSTEM_CAPSULE_ID)
        .map_err(|_| refused())?;
    // A visitor has no Profile that outlives the visit.
    if !state.keeps_reads(&context) {
        return Err(refused());
    }
    let principal_id = home_browser_principal_id(&context);
    let proof_binding_id = context
        .proof_binding_id()
        .filter(|proof| proof.starts_with("proof:passkey:"))
        .map(str::to_string)
        .ok_or_else(refused)?;
    authority::require_profile_authority_passkey_binding(
        &state.data_dir,
        &principal_id,
        Some(&proof_binding_id),
    )
    .map_err(|_| refused())?;
    Ok(Person {
        localhost_root: home_browser_localhost_root(&context),
        principal_id,
        proof_binding_id,
        context,
    })
}

/// Uses up the passkey yes for exactly this act.
pub(super) fn confirmed(
    state: &GatewayState,
    headers: &HeaderMap,
    token: &str,
    operation: &str,
    request: &serde_json::Value,
) -> anyhow::Result<()> {
    require_home_launch_token_binding(&state.data_dir, headers, &[SYSTEM_CAPSULE_ID])
        .and_then(|launch| {
            consume_passkey_step_up_token(
                &state.data_dir,
                token,
                &launch,
                CONFIRM_SECS,
                operation,
                request,
            )
        })
        .map_err(|error| {
            tracing::debug!("an identity key request was not confirmed: {error:#}");
            RenewalRefusal::new(say!("server.confirm_this_with_your_passkey_and_try_again")).into()
        })
}

/// A yes is for the very files that the person chose.
fn digest(file: &str) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(file.as_bytes()))
}

#[derive(Serialize)]
struct IdentityKeyView {
    has_profile: bool,
    /// The person has a renewal file, as far as Home knows.
    renewal_file_kept: bool,
    exchanges: usize,
    can_be_exchanged: bool,
    /// What the person reads out to contacts who are on hold with them.
    digits: Option<String>,
    contacts: Vec<ContactView>,
}

#[derive(Serialize)]
struct ContactView {
    name: String,
    /// Whether their Home confirmed the present key; `null` while this Home
    /// has not heard from it since it started.
    confirmed: Option<bool>,
}

fn view(state: &GatewayState, person: &Person) -> anyhow::Result<IdentityKeyView> {
    let known = authority::identity_key_state(
        &state.data_dir,
        &person.principal_id,
        &person.localhost_root,
    )?;
    let Some(known) = known else {
        return Ok(IdentityKeyView {
            has_profile: false,
            renewal_file_kept: false,
            exchanges: 0,
            can_be_exchanged: false,
            digits: None,
            contacts: Vec::new(),
        });
    };
    let mut contacts = Vec::new();
    // Who has not confirmed is of interest only after an exchange.
    let service = state.collaboration_discovery_service.as_ref();
    if let Some(service) = service.filter(|_| known.step > 0) {
        if let Some(mine) = gateway_home_system::load_configured_contact_authority_for_context(
            &state.data_dir,
            &person.context,
            Some(service),
        )? {
            let revision = mine.profile.document().revision;
            for contact in mine.store.snapshot()?.contacts() {
                contacts.push(ContactView {
                    name: contact.remote_display_name().to_string(),
                    confirmed: service.profile_update_service().contact_confirmed(
                        &known.profile_did,
                        contact.remote_profile_did(),
                        revision,
                    ),
                });
            }
        }
    }
    Ok(IdentityKeyView {
        has_profile: true,
        renewal_file_kept: known.renewal_file_kept,
        exchanges: known.step,
        can_be_exchanged: known.can_be_renewed,
        digits: known.digits,
        contacts,
    })
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    match person(&state, &headers) {
        Ok(person) => answer(view(&state, &person)),
        Err(refusal) => refuse(StatusCode::FORBIDDEN, refusal),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewFile {
    /// For the exchange after the one that is about to happen, instead of for
    /// the next one.
    after_exchange: bool,
}

/// Makes a renewal file and hands it over. Home keeps nothing of it, and it
/// counts only once it was given back.
pub(super) async fn new_file(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(wanted): Json<NewFile>,
) -> Response {
    let person = match person(&state, &headers) {
        Ok(person) => person,
        Err(refusal) => return refuse(StatusCode::FORBIDDEN, refusal),
    };
    let purpose = match wanted.after_exchange {
        true => authority::RenewalFileFor::AfterRenewal,
        false => authority::RenewalFileFor::NextRenewal,
    };
    let made = authority::new_renewal_file(
        &state.data_dir,
        &person.principal_id,
        &person.localhost_root,
        &person.proof_binding_id,
        purpose,
    )
    .and_then(|file| Ok(String::from_utf8(file.to_bytes()?.to_vec())?));
    let mut response = answer(made.map(|file| serde_json::json!({ "file": file })));
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeepFile {
    file: String,
    step_up_token: String,
}

/// The person gave the file back: from now on Home tells their contacts.
pub(super) async fn keep_file(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(kept): Json<KeepFile>,
) -> Response {
    let person = match person(&state, &headers) {
        Ok(person) => person,
        Err(refusal) => return refuse(StatusCode::FORBIDDEN, refusal),
    };
    let result = authority::keep_renewal_file(
        &state.data_dir,
        &person.principal_id,
        &person.localhost_root,
        &person.proof_binding_id,
        kept.file.as_bytes(),
        || {
            let request = serde_json::json!({ "file": digest(&kept.file) });
            confirmed(&state, &headers, &kept.step_up_token, KEEP_FILE, &request)
        },
    );
    if result.is_ok() {
        note(&state, &person, "identity.renewal_file.kept");
        gateway_home_system::refresh_runtime_owned_contexts_after_profile_change(
            &state.data_dir,
            state.collaboration_discovery_service.as_ref(),
        );
    }
    answer(result.and_then(|()| view(&state, &person)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    /// The renewal file, or none when the person never made one.
    file: Option<String>,
    next_file: String,
    step_up_token: String,
}

/// Exchanges the person's key. They stay the same person, here and for every
/// contact who confirms the new key.
pub(super) async fn exchange(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(wanted): Json<Exchange>,
) -> Response {
    let person = match person(&state, &headers) {
        Ok(person) => person,
        Err(refusal) => return refuse(StatusCode::FORBIDDEN, refusal),
    };
    let result = authority::renew_identity_key(
        &state.data_dir,
        &person.principal_id,
        &person.localhost_root,
        &person.proof_binding_id,
        authority::RenewalFiles {
            this_time: wanted.file.as_deref().map(str::as_bytes),
            next_time: wanted.next_file.as_bytes(),
        },
        now_ts(),
        || {
            let request = serde_json::json!({
                "file": wanted.file.as_deref().map(digest),
                "next_file": digest(&wanted.next_file),
            });
            confirmed(&state, &headers, &wanted.step_up_token, EXCHANGE, &request)
        },
    );
    if result.is_ok() {
        note(&state, &person, "identity.key.exchanged");
        gateway_home_system::refresh_runtime_owned_contexts_after_profile_change(
            &state.data_dir,
            state.collaboration_discovery_service.as_ref(),
        );
    }
    answer(result.and_then(|_| view(&state, &person)))
}

/// Adds the act to this Home's signed record. The act is done; a record that
/// cannot be written is no reason to tell the person that it is not.
fn note(state: &GatewayState, person: &Person, event_type: &str) {
    let noted = crate::collaboration_core::random_hex_128().and_then(|number| {
        crate::auth::append_audit_event(
            &state.data_dir,
            elastos_runtime::auth::RuntimeAuditEventV1 {
                schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: format!("audit:identity-key:{number}"),
                event_type: event_type.to_string(),
                principal_id: Some(person.principal_id.clone()),
                proof_binding_id: Some(person.proof_binding_id.clone()),
                session_id: Some(person.context.session_id().to_string()),
                challenge_id: None,
                capsule_id: Some(SYSTEM_CAPSULE_ID.to_string()),
                result: "ok".to_string(),
                reason: "confirmed with a passkey".to_string(),
                occurred_at: now_ts(),
                signer_did: None,
                signature: None,
            },
        )
    });
    if let Err(error) = noted {
        tracing::warn!(event_type, "Home's record misses an act: {error:#}");
    }
}
