//! Home's own services for an app with the larger screen: contacts, profile,
//! inbox, library, catalog, assistant and settings. `docs/UI_V03.md` lists
//! every operation, what goes in and what comes out.
//!
//! Nothing here decides anew who may do what. Each operation goes to the same
//! function that Home's own pages use, as the person who opened the app, so
//! that function's checks, its record and its words stay the only ones. The
//! right of the app itself was checked before, in `home_door.rs`. What comes
//! back is said again in the words of the contract: no token, no address of a
//! page and no place on the disk is among them.

use super::super::home_door::{App, KeepPart, KeepPlace, Over, ServiceCall, ServiceStep, Services};
use super::gateway_library_service::{self as library, Answer, Hand};
use super::*;
use crate::app_screens::SealedFile;
use axum::body::Body;
use axum::http::Method;
use elastos_compute::providers::screen::words::{
    Refused, Service, Why, MAX_FILE, MAX_PART, QUESTION_SECONDS, SERVICE_SECONDS,
};
use elastos_compute::providers::screen::{Answered, Spool};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tower::ServiceExt as _;

/// The largest answer of a page's function that is read here.
const MAX_ANSWER_BYTES: usize = 32 * 1024 * 1024;
/// Files that are on their way into Libraries.
const MAX_KEEPING: usize = 16;
const KEEPING: Duration = Duration::from_secs(10 * 60);
/// Packed files that wait for one person's apps to fetch them.
const MAX_PACKED: usize = 4;
const CHANGED: &str = "the file changed since this app read it";
/// Questions with a passkey that stand in front of people.
const MAX_STEPS: usize = 64;
/// Names that people were told are taken, until they replace those files.
const MAX_TAKEN: usize = 64;

pub(super) struct GatewayServices {
    router: Router,
    state: GatewayState,
    keeping: Mutex<HashMap<(String, String), Keeping>>,
    /// For one run of an app and one address: the version of the file that was
    /// there when its person heard that the name is taken. The oldest go first.
    taken: Mutex<VecDeque<((String, String), String)>>,
    packed: Mutex<Vec<Packed>>,
    steps: Mutex<Vec<Step>>,
}

/// One step with a passkey that Home asked a person for. The proof belongs to
/// one launch of the page whose function takes it, so that launch is kept
/// until the answer.
struct Step {
    /// The person and their sign-in.
    of: (String, String),
    operation: String,
    request: Value,
    launch: String,
    asked: Instant,
}

impl Step {
    fn is(&self, person: &HomeLaunchTokenContext, operation: &str, request: &Value) -> bool {
        self.of.0 == person.principal_id()
            && self.of.1 == person.session_id()
            && self.operation == operation
            && self.request == *request
            && self.asked.elapsed() < Duration::from_secs(QUESTION_SECONDS)
    }
}

struct Keeping {
    file: SealedFile,
    begun: Instant,
}

/// Several objects of a Library as one file, until the process that runs the
/// app has fetched it.
struct Packed {
    /// The person. They can go on in another window while it is fetched.
    of: String,
    name: String,
    size: u64,
    file: SealedFile,
    begun: Instant,
    last_read: Instant,
}

/// Whether an app of the installed release is there to be opened, and its name.
pub(in crate::api) fn release_app_title(data_dir: &std::path::Path, name: &str) -> Option<String> {
    let offered = capsule_is_offered(data_dir, name);
    (offered && resolve_capsule_dir(data_dir, name).is_some()).then(|| app_shell_title(name))
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

/// The fields of `from` that are there, under the names of the contract.
fn renamed(from: &Value, names: &[(&str, &str)]) -> Value {
    let kept = names.iter().filter_map(|(own, said)| {
        let value = from.get(*own).filter(|value| !value.is_null())?;
        Some(((*said).to_owned(), value.clone()))
    });
    Value::Object(kept.collect())
}

fn list<'a>(value: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    value[name].as_array().into_iter().flatten()
}

/// A text that an operation needs.
fn needed<'a>(params: &'a Value, name: &str) -> Answered<&'a str> {
    let found = params[name].as_str().map(str::trim);
    found
        .filter(|found| !found.is_empty() && found.len() <= 4096)
        .ok_or_else(|| Refused::invalid(format!("this operation needs {name:?}")))
}

fn yes_or_no(params: &Value, name: &str) -> Answered<bool> {
    let found = params[name].as_bool();
    found.ok_or_else(|| Refused::invalid(format!("this operation needs {name:?}, true or false")))
}

/// What a page's function refused, in its own words.
fn refusal(status: StatusCode, body: &Value, text: &str) -> Refused {
    let code = body["code"].as_str().unwrap_or_default();
    let said = ["message", "error"]
        .iter()
        .find_map(|name| body[*name].as_str())
        .unwrap_or(if body.is_null() { text } else { code });
    let said: String = said.chars().take(500).collect();
    let conflict = ["conflict", "stale", "revision", "exists"];
    if said.contains("revision precondition") {
        return Refused::conflict("this changed since the app looked at it");
    }
    let why = match status {
        _ if conflict.iter().any(|word| code.contains(word)) => Why::Conflict,
        StatusCode::CONFLICT => Why::Conflict,
        // It is no fault of the file, and it goes as soon as there is room.
        _ if code == "not_enough_space" => Why::Unavailable,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::LOCKED => Why::Denied,
        StatusCode::NOT_FOUND => Why::NotFound,
        status if status.is_client_error() => Why::Invalid,
        status if status.is_success() => Why::Invalid,
        _ => Why::Unavailable,
    };
    let said = match said.trim() {
        "" => "Home could not do this".to_owned(),
        said => said.to_owned(),
    };
    Refused::new(why, said)
}

impl GatewayServices {
    /// `router` has the functions of Home's own pages; it is called here and
    /// never through a connection.
    pub(super) fn new(router: Router, state: &GatewayState) -> Self {
        Self {
            router,
            state: state.clone(),
            keeping: Mutex::default(),
            taken: Mutex::default(),
            packed: Mutex::default(),
            steps: Mutex::default(),
        }
    }

    /// Answers for this Home's services from now on. Its door is there already.
    pub(super) fn serve(self) {
        let home = self.state.data_dir.clone();
        super::super::home_door::serve_services(&home, Arc::new(self));
    }

    /// One call of a function of Home's pages, as the page of `app` that this
    /// person opened.
    async fn page(
        &self,
        person: &HomeLaunchTokenContext,
        app: &str,
        what: (Method, &str),
        body: Value,
    ) -> Answered<Value> {
        self.page_as(self.launch_of(person, app)?, what, body).await
    }

    async fn page_as(
        &self,
        launch: String,
        (method, path): (Method, &str),
        body: Value,
    ) -> Answered<Value> {
        let body = match method {
            Method::GET => Body::empty(),
            _ => Body::from(body.to_string()),
        };
        let (status, answer) = self
            .ask_page(launch, (method, path), "application/json", body, None)
            .await?;
        Self::page_said(status, &answer)
    }

    fn page_said(status: StatusCode, answer: &Bytes) -> Answered<Value> {
        let value: Value = serde_json::from_slice(answer).unwrap_or_default();
        if !status.is_success() || value["status"] == "error" {
            return Err(refusal(status, &value, &String::from_utf8_lossy(answer)));
        }
        Ok(value)
    }

    /// A launch of the page of `app` for this person, as Home itself gives it.
    fn launch_of(&self, person: &HomeLaunchTokenContext, app: &str) -> Answered<String> {
        issue_home_projection_launch_token_with_context(&self.state.data_dir, app, app, person)
            .map_err(|error| unavailable(error.to_string()))
    }

    /// The page's launch for which the person's passkey was asked. It is good
    /// for one answer.
    fn launch_of_step(
        &self,
        person: &HomeLaunchTokenContext,
        app: &str,
        step: &Value,
    ) -> Answered<String> {
        let (operation, request) = (text(step, "operation"), &step["request"]);
        let mut steps = self.steps.lock().expect("steps with a passkey");
        let asked = steps
            .iter()
            .position(|known| known.is(person, operation, request));
        match asked {
            Some(place) => Ok(steps.remove(place).launch),
            None => self.launch_of(person, app),
        }
    }

    /// What this person was asked last for this passkey step, and its launch.
    fn newest_step(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
    ) -> Option<(Value, String)> {
        let mut steps = self.steps.lock().expect("steps with a passkey");
        let asked = steps
            .iter()
            .rposition(|step| step.is(person, operation, &step.request))?;
        let step = steps.remove(asked);
        Some((step.request, step.launch))
    }

    async fn ask_page(
        &self,
        token: String,
        (method, path): (Method, &str),
        kind: &str,
        body: Body,
        proof: Option<&str>,
    ) -> Answered<(StatusCode, Bytes)> {
        let mut request = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            // As the frame of that page, which has no origin of its own.
            .header("origin", "null")
            .header("content-type", kind)
            .header("x-elastos-home-token", token);
        // Some functions take what the passkey gave beside their request.
        if let Some(proof) = proof {
            request = request.header("x-elastos-step-up-token", proof);
        }
        let request = request
            .body(body)
            .map_err(|error| unavailable(error.to_string()))?;
        let answer = match self.router.clone().oneshot(request).await {
            Ok(answer) => answer,
            Err(never) => match never {},
        };
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), MAX_ANSWER_BYTES).await;
        Ok((
            status,
            bytes.map_err(|error| unavailable(error.to_string()))?,
        ))
    }

    /// An operation of a provider that Home's pages reach under this name.
    async fn provider(
        &self,
        person: &HomeLaunchTokenContext,
        app: &str,
        path: &str,
        body: Value,
    ) -> Answered<Value> {
        let path = format!("/api/provider/{path}");
        let mut answer = self.page(person, app, (Method::POST, &path), body).await?;
        Ok(match answer.get_mut("data") {
            Some(data) => data.take(),
            None => answer,
        })
    }

    async fn library(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        body: Value,
    ) -> Answered<Value> {
        let path = format!("object/{operation}");
        self.provider(person, LIBRARY_CAPSULE_ID, &path, body).await
    }

    /// What stands under this name in Library. Library does not say why it
    /// cannot show one; whether it is gone is in the list of its folder.
    async fn object_at(&self, person: &HomeLaunchTokenContext, uri: &str) -> Answered<Value> {
        let why = match self.library(person, "stat", json!({ "uri": uri })).await {
            Ok(mut found) => return Ok(found["object"].take()),
            Err(why) => why,
        };
        let folder = uri.trim_end_matches('/').rsplit_once('/');
        if let Some((folder, _)) = folder.filter(|_| why.why == Why::Invalid) {
            let beside = self.library(person, "list", json!({ "uri": folder })).await;
            let there = |found: &Value| list(found, "objects").any(|it| text(it, "uri") == uri);
            if beside.is_ok_and(|beside| !there(&beside)) {
                return Err(Refused::not_found("this is not in your Library any more"));
            }
        }
        Err(why)
    }

    async fn do_it(
        &self,
        (person, app, launch): (&HomeLaunchTokenContext, &App, &str),
        call: &ServiceCall,
        over: Over<'_>,
    ) -> Answered<Value> {
        let (operation, params) = (call.operation.as_str(), &call.params);
        if let Some((owner, why)) = only_for(call.service, operation) {
            if !app.is_own(owner) {
                return Err(Refused::denied(why));
            }
        }
        match call.service {
            Service::Contacts | Service::Profile => {
                let own = app.is_own(PEOPLE_CAPSULE_ID);
                let params = params.clone();
                people_service::answer(&self.state, person, own, call.service, operation, params)
                    .await
            }
            Service::Inbox => self.inbox(person, operation, params, &call.consent).await,
            Service::Library => match call.step {
                ServiceStep::More => self.more_of_packed(person, params),
                _ => self.files(person, operation, params, over).await,
            },
            // The market as anybody sees it, without what this person has.
            Service::Catalog if operation == "items" && !app.is_own(MARKETPLACE_CAPSULE_ID) => {
                let params = params.clone();
                super::gateway_catalog_service::items_for_any_app(&self.state, person, params)
                    .await
                    .map_err(of_catalog)
            }
            Service::Catalog => self.catalog(person, operation, params, &call.consent).await,
            Service::Assistant => match (operation, call.step) {
                // Every app hears an answer as Assistant does, to its last word.
                ("ask" | "follow", ServiceStep::More) => {
                    gateway_assistant_service::more(&self.state, person, params.clone()).await
                }
                ("ask", ServiceStep::Stop) => self.stop_answer(person, params).await,
                ("ask" | "read" | "write", _) => self.assistant(person, operation, params).await,
                _ => {
                    let params = params.clone();
                    gateway_assistant_service::answer(&self.state, person, operation, params).await
                }
            },
            Service::Settings => {
                self.settings(person, operation, params, &call.consent)
                    .await
            }
            Service::Wallet => self.wallet(person, call).await,
            Service::Browser => {
                let params = params.clone();
                gateway_browser_app::answer(&self.state, person, launch, operation, params).await
            }
        }
    }

    // -- the wallet ----------------------------------------------------------

    /// What Wallet does stands in `gateway_wallet_service`, with its words and
    /// its questions. The person's yes went to Home's own page, and waits there
    /// under the number that the window of the app brings.
    async fn wallet(&self, person: &HomeLaunchTokenContext, call: &ServiceCall) -> Answered<Value> {
        let consent = call.consent.as_ref();
        if let Some(number) = consent.and_then(|yes| yes["wallet_question"].as_str()) {
            return gateway_wallet_service::ended(&self.state, person, number);
        }
        let params = call.params.clone();
        gateway_wallet_service::answer(&self.state, person, &call.operation, params).await
    }

    /// The people of this person as Home's own functions show them.
    async fn people(&self, person: &HomeLaunchTokenContext) -> Answered<Value> {
        let path = (Method::GET, "/api/apps/people/summary");
        self.page(person, PEOPLE_CAPSULE_ID, path, Value::Null)
            .await
    }

    // -- inbox ---------------------------------------------------------------

    /// `gateway_inbox_service` has every request, its answers and the words.
    async fn inbox(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        params: &Value,
        consent: &Option<Value>,
    ) -> Answered<Value> {
        use super::gateway_inbox_service as inbox;
        if operation != "answer" {
            let answer = inbox::answer(&self.state, person, operation, params).await;
            return answer.map_err(of_inbox);
        }
        let token = step_up_token(consent);
        let step = inbox::step_of(&self.state, person, params).filter(|_| token.is_some());
        let step = step.map(|step| self.launch_of_step(person, INBOX_CAPSULE_ID, &step));
        let launch = step.transpose()?;
        let proof = token.zip(launch.as_deref());
        let proof = proof.map(|(token, launch)| inbox::Proof { token, launch });
        let done = inbox::settle(&self.state, person, params, proof).await;
        done.map(|done| done.for_the_app()).map_err(of_inbox)
    }

    // -- library -------------------------------------------------------------

    /// What `gateway_library_service.rs` hands on, the process that runs the app
    /// does: it gives the app its right, or passes on what Home opens.
    async fn files(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        params: &Value,
        over: Over<'_>,
    ) -> Answered<Value> {
        let done = library::answer(&self.state, person, operation, params.clone(), over).await?;
        let hand = match done {
            Answer::Done(said) => return Ok(said),
            Answer::Hand(hand) => hand,
        };
        Ok(match hand {
            Hand::File {
                id,
                name,
                media_type,
                size,
                may_change,
            } => {
                crate::app_screens::can_be_read_in_parts(size)?;
                json!({
                    "id": id,
                    "name": name,
                    "size": size,
                    "media_type": media_type,
                    "may_change": may_change,
                    // The right that the app gets ends with this.
                    "session": person.session_id(),
                })
            }
            Hand::Whole {
                name,
                media_type,
                bytes,
            } => {
                let size = bytes.len();
                let pack = self.hold_packed(person, bytes).await?;
                json!({ "pack": pack, "name": name, "media_type": media_type, "size": size })
            }
            Hand::Show { target, query } => json!({
                "library": params["id"],
                "viewer": target,
                "start": query,
            }),
            Hand::Play { name, media_type } => json!({
                "library": params["id"],
                "name": name,
                "media_type": media_type,
            }),
            Hand::ShareWith { id } => json!({ "share": id }),
        })
    }

    async fn hold_packed(&self, person: &HomeLaunchTokenContext, bytes: Bytes) -> Answered<String> {
        let name = hex::encode(rand::random::<[u8; 16]>());
        if bytes.is_empty() {
            // The reader asks for no parts of an empty file.
            return Ok(name);
        }
        let folder = self.state.data_dir.join("app-files");
        let size = bytes.len() as u64;
        let sealed = tokio::task::spawn_blocking(move || {
            let mut file = SealedFile::new(&folder)?;
            for (number, part) in bytes.chunks(MAX_PART).enumerate() {
                file.write((number * MAX_PART) as u64, part)?;
            }
            Ok::<_, Refused>(file)
        });
        let file = sealed
            .await
            .map_err(|error| unavailable(error.to_string()))??;
        let mut packed = self.packed.lock().expect("packed files");
        packed.retain(|file| file.begun.elapsed() < KEEPING);
        let ours = |file: &Packed| file.of == person.principal_id();
        let busy = || Refused::unavailable("too many files are on their way");
        if packed.iter().filter(|file| ours(file)).count() >= MAX_PACKED {
            // Reclaim an abandoned transfer, never one still fetching parts.
            let idle = Duration::from_secs(SERVICE_SECONDS);
            let abandoned = packed
                .iter()
                .position(|file| ours(file) && file.last_read.elapsed() >= idle);
            packed.remove(abandoned.ok_or_else(busy)?);
        }
        if packed.len() >= MAX_KEEPING {
            return Err(busy());
        }
        packed.push(Packed {
            of: person.principal_id().into(),
            name: name.clone(),
            size,
            file,
            begun: Instant::now(),
            last_read: Instant::now(),
        });
        Ok(name)
    }

    /// The next part of a packed file. It is gone with its last part.
    fn more_of_packed(&self, person: &HomeLaunchTokenContext, params: &Value) -> Answered<Value> {
        use base64::Engine as _;
        let name = needed(params, "pack")?;
        let from = params["from"].as_u64().unwrap_or_default();
        let mut packed = self.packed.lock().expect("packed files");
        packed.retain(|file| file.begun.elapsed() < KEEPING);
        let place = packed
            .iter()
            .position(|file| file.of == person.principal_id() && file.name == name);
        let gone = || Refused::not_found("Home does not hold this file any more");
        let place = place.ok_or_else(gone)?;
        let part = packed[place].file.read(from, MAX_PART)?;
        if from + part.len() as u64 >= packed[place].size {
            packed.remove(place);
        } else {
            packed[place].last_read = Instant::now();
        }
        Ok(json!({ "part": base64::engine::general_purpose::STANDARD.encode(part) }))
    }

    /// The names of the contacts that something is shared with.
    async fn shared_with(
        &self,
        person: &HomeLaunchTokenContext,
        params: &Value,
    ) -> Answered<Vec<String>> {
        let people = self.people(person).await?;
        let mut names = Vec::new();
        for with in list(params, "with").filter_map(Value::as_str) {
            let known = list(&people["people"], "contacts").find(|contact| {
                text(contact, "contact_id") == with
                    || text(&contact["profile_card"], "profile_id") == with
            });
            let unknown = || Refused::not_found("one of them is not among your contacts");
            names.push(text(known.ok_or_else(unknown)?, "display_name").to_owned());
        }
        Ok(names)
    }

    // -- catalog -------------------------------------------------------------

    /// `gateway_catalog_service` has every operation, its questions and words.
    async fn catalog(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        params: &Value,
        consent: &Option<Value>,
    ) -> Answered<Value> {
        use super::gateway_catalog_service as catalog;
        let token = step_up_token(consent);
        if let (Some(step_up_token), "allow-access") = (token, operation) {
            // Home can find out that it needs one address more while the person
            // still reads. Their yes is to those that stood in the question.
            if let Some((request, launch)) = self.newest_step(person, gateway_web_access::OPERATION)
            {
                let proof = catalog::Proof {
                    launch: &launch,
                    step_up_token,
                };
                let done = catalog::allow_shown(&self.state, person, &request, &proof).await;
                return done.map_err(of_catalog);
            }
        }
        let mut launch = None;
        if token.is_some() {
            let asked = catalog::question(&self.state, person, operation, params.clone()).await;
            if let Some((operation, request)) = asked.map_err(of_catalog)?.passkey {
                let step = json!({ "operation": operation, "request": request });
                launch = Some(self.launch_of_step(person, MARKETPLACE_CAPSULE_ID, &step)?);
            }
        }
        let proof = token.zip(launch.as_deref());
        let proof = proof.map(|(step_up_token, launch)| catalog::Proof {
            launch,
            step_up_token,
        });
        catalog::answer(
            &self.state,
            person,
            operation,
            params.clone(),
            proof.as_ref(),
        )
        .await
        .map_err(of_catalog)
    }

    // -- assistant -----------------------------------------------------------

    async fn model(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        body: Value,
    ) -> Answered<Value> {
        let path = format!("model/{operation}");
        self.provider(person, "assistant", &path, body).await
    }

    async fn models(&self, person: &HomeLaunchTokenContext) -> Answered<Vec<Value>> {
        let found = self.model(person, "offers_list", json!({})).await?;
        let speaks = |offer: &&Value| {
            ["input_modalities", "output_modalities"]
                .iter()
                .all(|side| list(offer, side).any(|kind| kind == "text/plain"))
        };
        Ok(list(&found, "offers").filter(speaks).cloned().collect())
    }

    async fn assistant(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        params: &Value,
    ) -> Answered<Value> {
        let workspace = "/api/apps/assistant/workspace-v2";
        match operation {
            "ask" => {
                let model = needed(params, "model")?;
                let offers = self.models(person).await?;
                let offer = offers.iter().find(|offer| text(offer, "id") == model);
                let offer = offer.ok_or_else(|| Refused::not_found("this model is not here"))?;
                let nonce = fresh_name();
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                let now = now.unwrap_or_default().as_millis();
                let begun = self
                    .model(
                        person,
                        "runs_create",
                        json!({
                            "offer_id": offer["id"],
                            "operation": offer["operation"],
                            "request_id": format!("model-v1:{now}:{nonce}"),
                            "input": model_input(offer, params)?,
                        }),
                    )
                    .await?;
                let run = text(&begun, "run_id");
                if run.is_empty() {
                    return Err(Refused::unavailable("the model did not begin"));
                }
                Ok(gateway_assistant_service::from_its_first_word(run))
            }
            "read" => {
                let path = (Method::GET, workspace);
                let kept = self.page(person, "assistant", path, Value::Null).await?;
                Ok(renamed(
                    &kept,
                    &[
                        ("revision", "revision"),
                        ("schema", "schema"),
                        ("document", "workspace"),
                        ("migration_revision", "earlier_revision"),
                        ("legacy", "earlier"),
                    ],
                ))
            }
            "write" => {
                let revision = params["revision"].as_u64();
                let revision = revision
                    .ok_or_else(|| Refused::invalid("this operation needs \"revision\""))?;
                let mut body = json!({
                    "schema": params["schema"].as_str()
                        .unwrap_or("elastos.assistant.workspace/v2"),
                    "if_revision": revision,
                    "document": params["workspace"],
                });
                if let Some(earlier) = params["earlier_revision"].as_str() {
                    body["migration_revision"] = earlier.into();
                }
                let path = (Method::PUT, workspace);
                let kept = self.page(person, "assistant", path, body).await;
                let kept = kept.map_err(|why| match why.said.contains("conflict") {
                    true => Refused::conflict(why.said),
                    false => why,
                })?;
                Ok(json!({ "revision": kept["revision"] }))
            }
            _ => Err(unknown()),
        }
    }

    async fn stop_answer(
        &self,
        person: &HomeLaunchTokenContext,
        params: &Value,
    ) -> Answered<Value> {
        let body = json!({
            "run_id": needed(params, "run")?,
            "request_id": fresh_name(),
        });
        self.model(person, "runs_cancel", body).await?;
        Ok(json!({}))
    }

    // -- settings ------------------------------------------------------------

    async fn system(&self, person: &HomeLaunchTokenContext) -> Answered<Value> {
        let path = (Method::GET, "/api/apps/system/summary");
        self.page(person, SYSTEM_CAPSULE_ID, path, Value::Null)
            .await
    }

    async fn settings(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        params: &Value,
        consent: &Option<Value>,
    ) -> Answered<Value> {
        let post = |path: &'static str, body: Value| {
            self.page(person, SYSTEM_CAPSULE_ID, (Method::POST, path), body)
        };
        match operation {
            "read" => {
                let system = self.system(person).await?;
                let joined = (Method::GET, "/api/apps/system/community");
                let joined = self
                    .page(person, SYSTEM_CAPSULE_ID, joined, Value::Null)
                    .await;
                let update = &system["runtime_update"];
                let version = ["available_version", "version"];
                let version = version.iter().find_map(|name| update[*name].as_str());
                Ok(json!({
                    "version": system["source"]["installed_version"],
                    "channel": system["source"]["channel"],
                    "update": version.map(|version| json!({ "version": version })),
                    "appearance": appearance_of(&system["appearance"]),
                    "guests": system["access"]["guest_registration_enabled"],
                    "role": system["access"]["role"],
                    "community": joined.is_ok_and(|joined| joined["joined"] == true),
                }))
            }
            "appearance" => {
                let known = [
                    "theme",
                    "accent",
                    "accent_custom",
                    "dock_auto_hide",
                    "sounds",
                    "focus_mode",
                ];
                if !params.as_object().is_some_and(|fields| {
                    fields.len() == 1 && fields.keys().all(|name| known.contains(&name.as_str()))
                }) {
                    return Err(Refused::invalid("choose one appearance setting"));
                }
                let path = "/api/apps/system/appearance/preferences";
                let now = post(path, params.clone()).await?;
                let now = now.get("appearance").unwrap_or(&now);
                Ok(json!({ "appearance": appearance_of(now) }))
            }
            "channel" => {
                let channel = needed(params, "channel")?;
                let source = self.system(person).await?["source"]["name"].take();
                let step = channel_step(source.clone(), channel);
                let launch = self.launch_of_step(person, SYSTEM_CAPSULE_ID, &step)?;
                let body = json!({
                    "source_name": source,
                    "channel": channel,
                    "step_up_token": step_up_token(consent).unwrap_or_default(),
                });
                let path = (Method::POST, "/api/apps/system/update-channel");
                self.page_as(launch, path, body).await?;
                Ok(json!({ "channel": channel }))
            }
            "guests" => {
                let on = yes_or_no(params, "on")?;
                let launch = match guests_step(person, on) {
                    Some(step) => self.launch_of_step(person, SYSTEM_CAPSULE_ID, &step)?,
                    None => self.launch_of(person, SYSTEM_CAPSULE_ID)?,
                };
                let path = (Method::POST, "/api/apps/system/access/guest-registration");
                let body = Body::from(json!({ "enabled": on }).to_string());
                let proof = step_up_token(consent);
                let (status, answer) = self
                    .ask_page(launch, path, "application/json", body, proof)
                    .await?;
                Self::page_said(status, &answer)?;
                Ok(json!({ "on": on }))
            }
            "open" => {
                let page = needed(params, "page")?;
                if !SETTINGS_PAGES.contains(&page) {
                    let why = format!(
                        say!("server.system_has_no_page_named_page"),
                        page = format_args!("{:?}", page)
                    );
                    return Err(Refused::not_found(why));
                }
                // The agent that the person pressed. Home's page stands at it
                // and asks for the passkey only after a press of its own.
                let agent = params["agent"].as_str().filter(|_| page == "agents");
                match agent {
                    Some(agent) if !is_agent_id(agent) => Err(Refused::invalid(
                        "this is not the id of an agent".to_string(),
                    )),
                    Some(agent) if params["task"] == true => {
                        Ok(json!({ "system": page, "agent": agent, "task": true }))
                    }
                    Some(agent) => Ok(json!({ "system": page, "agent": agent })),
                    None => Ok(json!({ "system": page })),
                }
            }
            _ => Err(unknown()),
        }
    }

    // -- Home's own question -------------------------------------------------

    /// What the person reads before Home does this. The app has no part in the
    /// words; names of files and apps come from Home's own look at them.
    async fn question(
        &self,
        person: &HomeLaunchTokenContext,
        call: &ServiceCall,
    ) -> Answered<Value> {
        let params = &call.params;
        let asked = |title: String, text: &str, yes: &str, danger: bool| {
            Ok(asked_with(title, text, yes, danger))
        };
        match (call.service, call.operation.as_str()) {
            (Service::Browser, operation) => {
                let question = gateway_browser_app::question(operation).ok_or_else(unknown)?;
                serde_json::to_value(question).map_err(|error| unavailable(error.to_string()))
            }
            (Service::Library, operation) => {
                let people = match operation {
                    "share" => self.shared_with(person, params).await?,
                    _ => Vec::new(),
                };
                let asked =
                    library::question(&self.state, person, operation, params.clone(), &people);
                let asked = asked.await?;
                Ok(json!({
                    "title": asked.title, "text": asked.text, "yes": asked.yes, "danger": asked.danger,
                    "noted": asked.trash.map(|revision| json!({ "revision": revision })),
                }))
            }
            (Service::Catalog, operation) => {
                use super::gateway_catalog_service as catalog;
                let asked = catalog::question(&self.state, person, operation, params.clone());
                let asked = asked.await.map_err(of_catalog)?;
                let mut question = asked_with(
                    asked.title,
                    &asked.says.join("\n"),
                    &asked.yes,
                    asked.danger,
                );
                if let Some((operation, request)) = asked.passkey {
                    question["passkey"] = json!({ "operation": operation, "request": request });
                }
                Ok(question)
            }
            (Service::Inbox, "answer") => self.inbox_question(person, params).await,
            (Service::Settings, "channel") => {
                let channel = needed(params, "channel")?;
                let source = self.system(person).await?["source"]["name"].take();
                let label = match channel {
                    "canary" => say!("system.test_versions"),
                    "stable" => say!("system.stable"),
                    other => other,
                };
                let mut question = asked(
                    format!(say!("server.get_updates_from_channel"), channel = label),
                    say!("server.home_looks_there_for_new_versions_from_now_on"),
                    "Change",
                    false,
                )?;
                question["passkey"] = channel_step(source, channel);
                Ok(question)
            }
            (Service::Settings, "guests") => {
                let on = yes_or_no(params, "on")?;
                let mut question = match on {
                    true => asked(
                        say!("server.let_new_people_make_an_account_here").into(),
                        say!("server.anyone_who_can_open_this_home_can_then_sign"),
                        "Allow",
                        false,
                    ),
                    false => asked(
                        say!("server.stop_new_accounts").into(),
                        say!("server.people_who_have_an_account_keep_it"),
                        "Stop",
                        false,
                    ),
                }?;
                if let Some(step) = guests_step(person, on) {
                    question["passkey"] = step;
                }
                Ok(question)
            }
            _ => Err(unknown()),
        }
    }

    /// The question, and with a passkey also the launch its proof is for.
    async fn put_question(
        &self,
        person: &HomeLaunchTokenContext,
        call: &ServiceCall,
    ) -> Answered<Value> {
        if call.service == Service::Wallet {
            let params = call.params.clone();
            return gateway_wallet_service::put(&self.state, person, &call.operation, params).await;
        }
        let question = self.question(person, call).await?;
        let step = &question["passkey"];
        if !step.is_null() {
            let page = match call.service {
                Service::Settings => SYSTEM_CAPSULE_ID,
                Service::Catalog => MARKETPLACE_CAPSULE_ID,
                _ => INBOX_CAPSULE_ID,
            };
            let launch = self.launch_of(person, page)?;
            let limit = Duration::from_secs(QUESTION_SECONDS);
            let mut steps = self.steps.lock().expect("steps with a passkey");
            steps.retain(|step| step.asked.elapsed() < limit);
            if steps.len() >= MAX_STEPS {
                return Err(Refused::unavailable(
                    "too many questions wait for an answer",
                ));
            }
            steps.push(Step {
                of: (person.principal_id().into(), person.session_id().into()),
                operation: text(step, "operation").to_owned(),
                request: step["request"].clone(),
                launch,
                asked: Instant::now(),
            });
        }
        Ok(question)
    }

    async fn inbox_question(
        &self,
        person: &HomeLaunchTokenContext,
        params: &Value,
    ) -> Answered<Value> {
        let asked = super::gateway_inbox_service::question(&self.state, person, params).await;
        Ok(asked.map_err(of_inbox)?.for_the_page())
    }

    // -- a file that the person keeps ----------------------------------------

    async fn keep_part(
        &self,
        person: &HomeLaunchTokenContext,
        launch: &str,
        part: &KeepPart,
    ) -> Answered<Value> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&part.part);
        let bytes = bytes.map_err(|_| Refused::invalid("this is no part of a file"))?;
        if part.total > MAX_FILE || part.from + bytes.len() as u64 > part.total {
            return Err(Refused::invalid("this file is over its size limit"));
        }
        let name = (launch.to_owned(), part.file.clone());
        let begun = {
            let mut keeping = self.keeping.lock().expect("files on their way");
            keeping.retain(|_, file| file.begun.elapsed() < KEEPING);
            if part.from == 0 {
                if keeping.len() >= MAX_KEEPING {
                    return Err(Refused::unavailable("too many files are on their way"));
                }
                let folder = self.state.data_dir.join("app-files");
                SealedFile::new(&folder).map(Some)?
            } else {
                None
            }
        };
        let begun = begun.map(|file| {
            let begun = Instant::now();
            Keeping { file, begun }
        });
        let kept = begun.or_else(|| self.keeping.lock().expect("files").remove(&name));
        let gone = || Refused::not_found("Home does not wait for this file any more");
        let mut kept = kept.ok_or_else(gone)?;
        if !bytes.is_empty() {
            kept.file.write(part.from, &bytes)?;
        }
        if part.from + (bytes.len() as u64) < part.total {
            self.keeping.lock().expect("files").insert(name, kept);
            return Ok(json!({}));
        }
        let mut whole = Vec::with_capacity(part.total as usize);
        while (whole.len() as u64) < part.total {
            let next = kept.file.read(whole.len() as u64, 1024 * 1024)?;
            if next.is_empty() {
                return Err(gone());
            }
            whole.extend(next);
        }
        self.keep_whole(person, launch, part, whole).await
    }

    /// The person replaces the file that was there when they heard of it. Of
    /// another one that came since they hear first.
    fn may_replace(&self, launch: &str, uri: &str, there: &str, replace: bool) -> bool {
        let mut taken = self.taken.lock().expect("names that are taken");
        let about = |(run, name): &(String, String)| run == launch && name == uri;
        let known = taken.iter().position(|(key, _)| about(key));
        let known = known.and_then(|at| taken.remove(at));
        if replace && known.is_some_and(|(_, seen)| seen == there) {
            return true;
        }
        if taken.len() >= MAX_TAKEN {
            taken.pop_front();
        }
        taken.push_back(((launch.to_owned(), uri.to_owned()), there.to_owned()));
        false
    }

    async fn keep_whole(
        &self,
        person: &HomeLaunchTokenContext,
        launch: &str,
        part: &KeepPart,
        whole: Vec<u8>,
    ) -> Answered<Value> {
        let (uri, revision) = match &part.place {
            KeepPlace::Over { resource, revision } => {
                let there = self.revision_of(person, resource).await?;
                let there =
                    there.ok_or_else(|| Refused::conflict("the file is not there any more"))?;
                let revision = match revision {
                    // From a save before this one.
                    Some(seen) if seen.starts_with("rev:") => seen.clone(),
                    Some(seen) => {
                        self.is_what_was_read(person, resource, seen, &there)
                            .await?;
                        there
                    }
                    // The app never read it, so nobody can say what would go.
                    None => return Err(Refused::conflict(CHANGED)),
                };
                (resource.clone(), Some(revision))
            }
            KeepPlace::New(place) => {
                let uri = format!("{}/{}", place.folder.trim_end_matches('/'), place.name);
                let there = self.revision_of(person, &uri).await?;
                let known = there.as_deref();
                if known.is_some_and(|it| !self.may_replace(launch, &uri, it, place.replace)) {
                    let why = format!(
                        say!("server.there_is_a_file_named_name_already"),
                        name = place.name
                    );
                    return Err(Refused::conflict(why));
                }
                (uri, there)
            }
        };
        let path = {
            let mut query = form_urlencoded::Serializer::new(String::new());
            query.append_pair("uri", &uri);
            if let Some(revision) = &revision {
                query.append_pair("if_revision", revision);
            }
            format!("/api/provider/object/upload?{}", query.finish())
        };
        let (status, answer) = self
            .ask_page(
                self.launch_of(person, LIBRARY_CAPSULE_ID)?,
                (Method::PUT, &path),
                &part.media_type,
                Body::from(whole),
                None,
            )
            .await?;
        let value: Value = serde_json::from_slice(&answer).unwrap_or_default();
        if !status.is_success() || value["status"] == "error" {
            // The app still holds the file, so it can ask again once there is room.
            if value["code"] == "not_enough_space" {
                return Err(Refused::invalid(library::FULL));
            }
            let why = refusal(status, &value, &String::from_utf8_lossy(&answer));
            let changed = why.said.contains("revision") || why.said.contains("changed");
            return Err(match changed {
                true => Refused::conflict(CHANGED),
                false => why,
            });
        }
        let data = value.get("data").unwrap_or(&value);
        Ok(json!({ "revision": data["object"]["revision"] }))
    }

    /// Whether the version `there`, as Library names it, is the one that an app
    /// read. Where an app reads, a version has another name, `seen`. Both names
    /// are made from the bytes of the file.
    async fn is_what_was_read(
        &self,
        person: &HomeLaunchTokenContext,
        uri: &str,
        seen: &str,
        there: &str,
    ) -> Answered {
        use base64::Engine as _;
        let read = self.library(person, "read", json!({ "uri": uri })).await?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(text(&read, "data"));
        let bytes = bytes.map_err(|error| unavailable(error.to_string()))?;
        let read = crate::auth::principal_root_object_revision(person.principal_id(), uri, &bytes);
        let same = format!("rev:{}", hex::encode(Sha256::digest(&bytes))) == there;
        match same && read == seen {
            true => Ok(()),
            false => Err(Refused::conflict(CHANGED)),
        }
    }

    async fn revision_of(
        &self,
        person: &HomeLaunchTokenContext,
        uri: &str,
    ) -> Answered<Option<String>> {
        match self.object_at(person, uri).await {
            Ok(object) => Ok(object["revision"].as_str().map(str::to_owned)),
            Err(why) if why.why == Why::NotFound => Ok(None),
            // Something is there that Home cannot read now. Nothing goes over it.
            Err(why) => Err(why),
        }
    }

    /// The bytes of a picture that an answer named.
    async fn picture(&self, person: &HomeLaunchTokenContext, name: &str) -> Answered<Vec<u8>> {
        let gone = || Refused::not_found("this picture is not there");
        if name.starts_with("assistant/") {
            return gateway_assistant_service::picture(&self.state, person, name).await;
        }
        if name.starts_with("catalog/") {
            let picture = super::gateway_catalog_service::picture(&self.state, person, name).await;
            return picture.map_err(of_catalog);
        }
        if name.starts_with(super::gateway_system_app::BACKGROUND) {
            let read = super::gateway_home_system::background_picture(&self.state.data_dir, person);
            let found = read.map_err(|error| unavailable(format!("{error:#}")))?;
            return found.ok_or_else(gone);
        }
        if name.starts_with("photo:") || name.starts_with("photo-large:") {
            let picture = super::gateway_photos::picture(&self.state, person, name).await;
            return Ok(picture.map_err(library::of_photos)?.1);
        }
        let uri = name.strip_prefix(library::PICTURE).ok_or_else(gone)?;
        let found = self.library(person, "stat", json!({ "uri": uri })).await?;
        if !library::has_picture(&found["object"]) {
            return Err(gone());
        }
        let read = self.library(person, "read", json!({ "uri": uri })).await?;
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(text(&read, "data"));
        bytes.map_err(|_| gone())
    }
}

/// What only one of Home's own apps gets: its name, and what another app hears.
/// The question in Inbox (`service_question` in `gateway_inbox.rs`) says nothing
/// of these, so a yes to it does not give them.
fn only_for(service: Service, operation: &str) -> Option<(&'static str, &'static str)> {
    use elastos_compute::providers::screen::words::{operation as kind_of, Kind};
    let named = |names: &[&str]| names.contains(&operation);
    match service {
        // Home's sheet stands in front of Library and of no other app.
        Service::Library => named(&["share-with"]).then_some((
            LIBRARY_CAPSULE_ID,
            say!("server.only_library_opens_homes_sheet_for_sharing"),
        )),
        Service::Assistant => named(&["agents", "stop-agent", "keep"]).then_some((
            "assistant",
            say!("server.only_assistant_and_system_can_do_this_for"),
        )),
        // The person reads that Home asks them each time. So another app gets
        // the changes that Home asks about, and sees no contacts, no sales and
        // nothing that they bought.
        Service::Catalog => {
            let changes_unasked = matches!(kind_of(service, operation), Ok(Kind::Change));
            let hidden = named(&[
                "mine",
                "item",
                "pass",
                "passes",
                "copies",
                "channel-access",
                "shared-models",
            ]);
            (changes_unasked || hidden).then_some((
                MARKETPLACE_CAPSULE_ID,
                say!("server.only_marketplace_can_do_this_for_you"),
            ))
        }
        _ => None,
    }
}

/// Steps that Home does itself and an app may lead to. Home's page knows where
/// each one is (`home-own-page.js`).
const SETTINGS_PAGES: &[&str] = &[
    "passkeys",
    "recovery",
    "lock",
    "opening",
    "update",
    "storage",
    "models",
    "agents",
    "connection",
    "numbers",
    "licences",
    "permissions",
    "language",
];

/// What Home calls an agent: `agent:` and signs that need no care in an address.
fn is_agent_id(id: &str) -> bool {
    let sign = |byte: u8| byte.is_ascii_alphanumeric() || b":._-".contains(&byte);
    id.starts_with("agent:") && id.len() <= 200 && id.bytes().all(sign)
}

/// A name for one request that nobody can guess.
fn fresh_name() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

fn unavailable(error: String) -> Refused {
    tracing::warn!(%error, "one of Home's services did not answer");
    Refused::unavailable("Home could not do this now")
}

/// The step before new people can make an account here. Letting more people in
/// takes the passkey each time, and so does each change of an owner who signed
/// in with a wallet, as on Home's own page.
fn guests_step(person: &HomeLaunchTokenContext, on: bool) -> Option<Value> {
    let by_wallet = person
        .proof_binding_id()
        .is_some_and(|id| id.starts_with("proof:signin-wallet:"));
    (on || by_wallet).then(|| {
        json!({
            "operation": "auth.account.guest-registration",
            "request": { "enabled": on },
        })
    })
}

/// The step before Home takes updates from another channel.
fn channel_step(source: Value, channel: &str) -> Value {
    json!({
        "operation": "system.source.switch-channel",
        "request": { "source_name": source, "channel": channel },
    })
}

fn asked_with(title: String, text: &str, yes: &str, danger: bool) -> Value {
    json!({ "title": title, "text": text, "yes": yes, "danger": danger })
}

fn of_catalog(refusal: super::gateway_catalog_service::Refusal) -> Refused {
    use super::gateway_catalog_service::Why as Known;
    let why = match refusal.kind {
        Known::Denied => Why::Denied,
        Known::NotFound => Why::NotFound,
        Known::Invalid => Why::Invalid,
        Known::Conflict => Why::Conflict,
        Known::Unavailable => Why::Unavailable,
    };
    Refused::new(why, refusal.text)
}

pub(super) fn unknown() -> Refused {
    Refused::not_found("Home has no such operation")
}

fn step_up_token(consent: &Option<Value>) -> Option<&str> {
    let token = consent.as_ref()?["step_up_token"].as_str()?;
    (!token.is_empty()).then_some(token)
}

fn appearance_of(found: &Value) -> Value {
    let names = [
        "theme",
        "accent",
        "accent_custom",
        "dock_auto_hide",
        "sounds",
        "focus_mode",
    ];
    renamed(found, &names.map(|name| (name, name)))
}

/// The conversation in the words of the model contract.
fn model_input(offer: &Value, params: &Value) -> Answered<Value> {
    let mut messages = Vec::new();
    for message in list(params, "messages") {
        let role = match text(message, "who") {
            "person" => "user",
            "assistant" => "assistant",
            "system" => "system",
            _ => {
                return Err(Refused::invalid(
                    "a message is from \"person\", \"assistant\" or \"system\"",
                ))
            }
        };
        messages.push((role, text(message, "text")));
    }
    if messages.is_empty() {
        return Err(Refused::invalid("this operation needs \"messages\""));
    }
    let many = "elastos.model.input.text/v2";
    let mut input = if list(offer, "input_schemas").any(|schema| schema == many) {
        let messages = messages
            .iter()
            .map(|(role, text)| json!({ "role": role, "content": text }));
        json!({ "schema": many, "messages": messages.collect::<Vec<_>>() })
    } else {
        let lines = messages
            .iter()
            .map(|(role, text)| format!("{role}: {text}"));
        let prompt = lines.collect::<Vec<_>>().join("\n\n");
        json!({ "schema": "elastos.model.input.text/v1", "prompt": prompt })
    };
    if let Some(words) = params["max_words"]
        .as_u64()
        .filter(|_| offer["context"].is_object())
    {
        // A word has about four thirds of a token.
        input["max_output_tokens"] = (words * 4 / 3).clamp(1, 1 << 20).into();
    }
    Ok(input)
}

fn of_inbox(refusal: super::gateway_inbox_service::Refusal) -> Refused {
    let why = match refusal.kind {
        "denied" => Why::Denied,
        "not-found" => Why::NotFound,
        "invalid" => Why::Invalid,
        "conflict" => Why::Conflict,
        "unavailable" => Why::Unavailable,
        "timeout" => Why::Timeout,
        _ => Why::Internal,
    };
    Refused::new(why, refusal.text)
}

fn said(answer: Answered<Value>) -> Value {
    match answer {
        Ok(data) => json!({ "status": "ok", "data": data }),
        Err(why) => {
            json!({ "status": "error", "code": why.why, "message": why.said })
        }
    }
}

impl Services for GatewayServices {
    fn service<'a>(
        &'a self,
        asker: (&'a HomeLaunchTokenContext, &'a App, &'a str),
        call: &'a ServiceCall,
        over: Over<'a>,
    ) -> BoxFuture<'a, Value> {
        let answered = async move {
            if call.service == Service::Wallet {
                let (person, app, _) = asker;
                let owner = crate::principal_did::wallet_app_of(&call.operation);
                if owner != WALLET_CAPSULE_ID || !app.is_own(WALLET_CAPSULE_ID) {
                    let launch_of = |page: &str| self.launch_of(person, page);
                    let phone = gateway_walletconnect::phone::service::serve;
                    return said(phone(&self.state, asker, call, launch_of).await);
                }
            }
            said(match call.step {
                ServiceStep::Question => self.put_question(asker.0, call).await,
                _ => self.do_it(asker, call, over).await,
            })
        };
        if matches!(call.service, Service::Settings) && asker.1.is_own(SYSTEM_CAPSULE_ID) {
            return Box::pin(in_system_run(asker.2, answered));
        }
        Box::pin(answered)
    }

    fn keep<'a>(
        &'a self,
        person: &'a HomeLaunchTokenContext,
        launch: &'a str,
        part: &'a KeepPart,
    ) -> BoxFuture<'a, Value> {
        Box::pin(async move { said(self.keep_part(person, launch, part).await) })
    }

    fn step(
        &self,
        person: &HomeLaunchTokenContext,
        operation: &str,
        request: &Value,
    ) -> Option<String> {
        let steps = self.steps.lock().expect("steps with a passkey");
        let asked = steps
            .iter()
            .find(|step| step.is(person, operation, request));
        asked.map(|step| step.launch.clone())
    }

    fn picture<'a>(
        &'a self,
        person: &'a HomeLaunchTokenContext,
        name: &'a str,
    ) -> BoxFuture<'a, Answered<Vec<u8>>> {
        Box::pin(self.picture(person, name))
    }
}
