//! A question of an app for a service of another maker, and its answer.
//!
//! The app process has checked the app's manifest and the person's permission,
//! and Home's door has checked them again for this launch. Here Home checks the
//! service: the owner said yes to the bundle that runs under this name, and it
//! was this person who did.

use std::path::Path;
use std::time::Duration;

use elastos_common::outside_service as names;
use elastos_runtime::capability::Action;
use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::provider_install::{self as install, SchemeGrantLookup};
use crate::signed_form as form;

/// The whole question and the whole answer, as JSON.
pub(crate) const MAX_BYTES: usize = 192 * 1024;
/// Inside the 28 s of Home's door and the 30 s that the app waits.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(25);

/// What an app asks. The person and the app come from Home's own record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServiceCall {
    pub service: String,
    pub operation: String,
    pub question: Value,
}

impl ServiceCall {
    /// The call in a request that the app process has checked. Its `op` is the
    /// operation, which the call names itself.
    pub(crate) fn new(service: &str, operation: &str, mut question: Value) -> Result<Self, Value> {
        let too_large = || error("too_large", "The question is too large for a service.");
        if let Some(fields) = question.as_object_mut() {
            fields.remove("op");
            // Such a word would look like one of Home's own.
            if fields.keys().any(|field| field.starts_with("_runtime")) {
                return Err(error(
                    "invalid",
                    "The question has a field that only Home writes.",
                ));
            }
        }
        if serde_json::to_vec(&question).map_or(true, |bytes| bytes.len() > MAX_BYTES) {
            return Err(too_large());
        }
        Ok(Self {
            service: service.to_owned(),
            operation: operation.to_owned(),
            question,
        })
    }

    /// The resource a person allows for this call.
    pub(crate) fn resource(&self) -> String {
        resource(&self.service, &self.operation)
    }
}

pub(crate) fn resource(service: &str, operation: &str) -> String {
    format!("localhost://{service}/{operation}")
}

pub(crate) fn error(code: &str, message: &str) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

const NOT_HERE: &str = say!("server.this_service_is_not_on_this_home_or_its_owner");
const WITHDRAWN: &str = say!("server.the_publisher_of_this_service_withdrew_it");

/// The action a person allows for an operation, by the manifest of the bundle
/// that the owner said yes to. The app process asks this before Home does.
pub(crate) fn action(home: &Path, service: &str, operation: &str) -> Result<Action, String> {
    if operation == form::DESCRIBE {
        // Home answers this itself, for whoever may read from the service.
        names::parse(service).ok_or(NOT_HERE)?;
        return Ok(Action::Read);
    }
    let not_here = |_| NOT_HERE.to_string();
    names::parse(service).ok_or(NOT_HERE)?;
    let here = super::kept::here(home).map_err(not_here)?;
    let bundles = here.get(service).ok_or(NOT_HERE)?;
    let active = bundles.active.as_ref().ok_or(NOT_HERE)?;
    let known = super::stored(home, active, &bundles.publisher_did).map_err(not_here)?;
    let known = known.ok_or(NOT_HERE)?;
    let action = known.operations.get(operation).copied();
    action.ok_or_else(|| {
        format!(
            say!("server.the_service_word_has_no_operation_operation"),
            word = known.word,
            operation = operation
        )
    })
}

/// Asks the service. Whoever calls this has checked the app and its permission
/// for [`ServiceCall::resource`].
pub(crate) async fn ask(
    registry: &ProviderRegistry,
    home: &Path,
    person: Option<&str>,
    call: &ServiceCall,
) -> Value {
    ask_within(registry, home, person, call, ANSWER_WITHIN).await
}

pub(super) async fn ask_within(
    registry: &ProviderRegistry,
    home: &Path,
    person: Option<&str>,
    call: &ServiceCall,
    limit: Duration,
) -> Value {
    if names::parse(&call.service).is_none() || !call.question.is_object() {
        return error("invalid", "This is not a question for a service.");
    }
    let granted = {
        let (home, service) = (home.to_path_buf(), call.service.clone());
        let known = move || {
            let withdrawn = crate::bundle_revocation::current_revocations(&home)?;
            anyhow::Ok((install::grant_for_scheme(&home, &service)?, withdrawn))
        };
        tokio::task::spawn_blocking(known).await
    };
    let (grant, withdrawn) = match granted {
        Ok(Ok((SchemeGrantLookup::Unique(grant), withdrawn))) => (grant, withdrawn),
        _ => return error("unavailable", NOT_HERE),
    };
    // The service keeps what it is told, so it is told things of one person only.
    if person != Some(grant.granted_by_principal_id.as_str()) {
        return error(
            "denied",
            "Only the person who said yes to this service can use it.",
        );
    }
    if call.operation == form::DESCRIBE {
        return describe(home, &grant, &withdrawn).await;
    }
    let Some((owner, provider)) = registry.get_with_owner(&call.service).await else {
        return error("unavailable", "This service does not run now. Try again.");
    };
    // While an update takes over, the old version still answers what it was
    // approved for.
    let of_owner = grant.owner_operations(&owner);
    if !of_owner.is_some_and(|operations| operations.contains(&call.operation)) {
        return error("denied", "The owner did not say yes to this operation.");
    }
    // Home stops what is withdrawn. Until it did, nobody is answered.
    let runs = |(maker, cid): &(String, String)| {
        *maker == grant.request.publisher_did && owner.starts_with(&format!("capsule:{cid}:"))
    };
    if withdrawn.keys().any(runs) {
        return error("unavailable", WITHDRAWN);
    }
    // What the running version signed about this operation, if it said anything.
    // When that cannot be read, nobody could hold the service to it.
    let Some(service) = described(home, &owner, &grant.request.publisher_did).await else {
        return error("unavailable", NOT_HERE);
    };
    let method = service.methods.get(&call.operation).cloned();
    if let Some(method) = &method {
        if let Err(why) = form::fits("the question", &method.takes, &call.question) {
            return error("invalid", &why);
        }
    }
    let mut question = call.question.clone();
    question["op"] = call.operation.clone().into();
    let asked = provider.send_raw_fenced(&question, None);
    let why = match tokio::time::timeout(limit, asked).await {
        Ok(Ok(answer)) => match clean(answer) {
            Some(answer) => {
                let said = method.filter(|_| answer["status"] == "ok");
                let kept = said.map(|it| form::fits("the answer", &it.gives, &answer["data"]));
                let Some(Err(why)) = kept else { return answer };
                // It is whole and in its turn, so the service may go on.
                tracing::warn!(service = %call.service, %why, "A service broke its word");
                return error(
                    "unavailable",
                    say!("server.the_service_answered_something_else_than_it_says"),
                );
            }
            None => "its answer was too large or not an answer",
        },
        Ok(Err(error)) => {
            tracing::warn!(%error, service = %call.service, "A service failed");
            "it failed"
        }
        Err(_) => "it did not answer in time",
    };
    // What it says next could be the rest of this answer. So this copy of the
    // service ends, and Home starts a new one.
    tracing::warn!(service = %call.service, why, "Home stops a service");
    super::limits::note(
        home,
        &call.service,
        format!(say!("server.home_stopped_it_because_why"), why = why),
    );
    let home = home.to_path_buf();
    // It goes on when the app no longer waits.
    tokio::spawn(async move {
        if let Err(error) = install::stop_launch(&home, &owner).await {
            tracing::warn!(%error, "A service that failed did not stop");
        }
    });
    error(
        "unavailable",
        "The service did not answer well, so Home starts it again. Try again.",
    )
}

/// The service in the bundle that runs under `owner`.
async fn described(
    home: &Path,
    owner: &str,
    publisher_did: &str,
) -> Option<std::sync::Arc<super::Service>> {
    let cid = owner
        .strip_prefix("capsule:")?
        .split(':')
        .next()?
        .to_owned();
    let (home, did) = (home.to_path_buf(), publisher_did.to_owned());
    let read = tokio::task::spawn_blocking(move || super::stored(&home, &cid, &did));
    read.await.ok()?.ok()?
}

/// What the service says of itself, from the bundle that the owner said yes to.
/// The service is not asked, so it says the same to everybody, also while it
/// does not run.
async fn describe(
    home: &Path,
    grant: &install::SchemeGrant,
    withdrawn: &crate::bundle_revocation::RevocationSet,
) -> Value {
    let (did, cid) = (&grant.request.publisher_did, &grant.request.bundle_cid);
    if withdrawn.contains_key(&(did.clone(), cid.clone())) {
        return error("unavailable", WITHDRAWN);
    }
    let Some(service) = described(home, &format!("capsule:{cid}"), did).await else {
        return error("unavailable", NOT_HERE);
    };
    if service.methods.is_empty() {
        return error(
            "not_found",
            say!("server.this_service_does_not_say_what_it_takes_and"),
        );
    }
    let interface = service.interface();
    json!({"status": "ok", "data": {
        "schema": "elastos.interface/v1",
        "service": service.name,
        "publisher_did": service.publisher_did,
        "interface": interface,
        "tools": form::tools(&interface),
    }})
}

/// The answer as an app may read it: `ok` with data, or an error in words.
fn clean(answer: Value) -> Option<Value> {
    let text = |field: &str, most: usize| -> String {
        let text = answer[field].as_str().unwrap_or_default();
        text.chars().take(most).collect()
    };
    let clean = match answer["status"].as_str()? {
        "ok" => json!({"status": "ok", "data": answer.get("data").cloned().unwrap_or(json!({}))}),
        "error" => error(&text("code", 64), &text("message", 400)),
        _ => return None,
    };
    let bytes = serde_json::to_vec(&clean).ok()?;
    (bytes.len() <= MAX_BYTES).then_some(clean)
}
