//! Home's answers to the sealed WalletConnect screen. Wallet keeps its other
//! operations. A poll only looks; a change comes from a press.
use super::picture::{Closed, Window};
use super::requests::{Changed, Reviewed};
use super::*;
use crate::api::home_door::{App, ServiceCall, ServiceStep};
use elastos_compute::providers::screen::words::{
    operation as known, Kind, Refused as No, Service, Why, MAX_ANSWER,
};
use gateway_wallet_service::words::{could_take_money, parts_of, visible_name, who_asks, Parts};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex as StdMutex;

const NOT_SIGNED_IN: &str = say!("server.sign_in_to_home_again_then_open_wallet_again");
const NOT_DONE: &str = say!("server.home_could_not_do_this_try_again_later");
const GONE: &str = say!("server.this_request_is_not_there_any_more");
const CHANGED: &str = say!("server.this_request_changed_review_it_again_before");
const CANNOT_SHOW: &str = say!("server.wallet_cannot_show_what_this_would_sign_so_it");
const NOT_ASKED: &str = say!("server.your_connected_wallet_was_not_asked_nothing");
const ASKS: &str = say!("server.home_asks_the_person_for_this");
const MAX_REVIEW: usize = MAX_ANSWER - 64 * 1024;
const STANDS: Duration = Duration::from_secs(5 * 60);
const KEPT: Duration = Duration::from_secs(60 * 60);
const AT_ONCE: usize = 8;
/// So many ends wait for one person at most, over all their sign-ins.
const ENDS: usize = 100;
const WINDOWS: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    address: String,
    chain_id: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    request_id: String,
}

fn wanted<T: DeserializeOwned>(params: &Value) -> Result<T, No> {
    let unknown = say!("server.the_app_asked_for_something_home_does_not");
    serde_json::from_value(params.clone()).map_err(|_| No::new(Why::Invalid, unknown))
}

fn gone() -> No {
    No::new(
        Why::NotFound,
        say!("server.this_question_has_ended_start_again_in_wallet"),
    )
}

fn said_no() -> No {
    No::new(Why::Denied, say!("server.you_said_no_nothing_was_changed"))
}

fn nobody_knows() -> No {
    No::new(
        Why::Timeout,
        say!("server.home_does_not_know_what_your_wallet_did"),
    )
}

/// The address under which each person reached this screen. The phone shows it.
fn hosts() -> std::sync::MutexGuard<'static, Vec<(PathBuf, String, HeaderValue)>> {
    static HOSTS: StdMutex<Vec<(PathBuf, String, HeaderValue)>> = StdMutex::new(Vec::new());
    HOSTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A window of this screen speaks to Home. Its address is kept for the phone.
pub(in crate::api::gateway) fn reached(
    state: &GatewayState,
    app: &str,
    person: &str,
    headers: &HeaderMap,
) {
    if app != WALLET_WALLETCONNECT_CAPSULE_ID {
        return;
    }
    let host = validated_host_authority(headers).ok();
    let Some(host) = host.and_then(|host| HeaderValue::from_str(&host).ok()) else {
        return;
    };
    let mut hosts = hosts();
    hosts.retain(|(home, known, _)| *home != state.data_dir || known != person);
    if hosts.len() >= 4 * WINDOWS {
        hosts.remove(0);
    }
    hosts.push((state.data_dir.clone(), person.to_owned(), host));
}

fn headers_for(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    token: &str,
    shown: bool,
) -> Result<HeaderMap, No> {
    let token = HeaderValue::from_str(token);
    let token = token.map_err(|_| No::new(Why::Denied, NOT_SIGNED_IN))?;
    let host = hosts()
        .iter()
        .find(|(home, person, _)| *home == state.data_dir && person == context.principal_id())
        .map(|(_, _, host)| host.clone());
    let host = match host {
        Some(host) => host,
        // What the phone shows names the address of the window.
        None if shown => return Err(No::new(Why::Denied, NOT_SIGNED_IN)),
        None => HeaderValue::from_static("localhost"),
    };
    let mut headers = HeaderMap::new();
    headers.insert(axum::http::header::HOST, host);
    headers.insert(axum::http::header::ORIGIN, HeaderValue::from_static("null"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("x-elastos-home-token", token);
    Ok(headers)
}

fn may_change(state: &GatewayState, context: &HomeLaunchTokenContext) -> Result<(), No> {
    let kept = state.why_nothing_is_kept(context);
    kept.map_or(Ok(()), |why| Err(No::denied(why)))
}

/// What the screen hears of one act. The pairing text stays with Home.
async fn act(state: &GatewayState, headers: &HeaderMap, wish: Act) -> Result<Value, No> {
    let (state, headers) = (state.clone(), headers.clone());
    let done = tokio::spawn(async move { do_act(&state, &headers, wish).await }).await;
    match done.map_err(anyhow::Error::from).and_then(|done| done) {
        Ok(mut view) => {
            if let Some(view) = view.as_object_mut() {
                view.remove("code");
            }
            Ok(view)
        }
        Err(error) if error.is::<InternetOff>() => Ok(json!({"error": error.to_string()})),
        Err(error) if error.is::<Changed>() => Err(No::new(Why::Conflict, CHANGED)),
        Err(error) if error.is::<Closed>() => Err(gone()),
        Err(error) => match code_of(&error) {
            Some(code) => Ok(json!({"code": code})),
            None => {
                tracing::warn!(%error, "the phone of WalletConnect did not answer");
                Err(No::new(Why::Unavailable, NOT_DONE))
            }
        },
    }
}

/// One call of the wallet service that is for this screen. `launch_of` makes a
/// launch of a page for the person who opened the screen.
pub(in crate::api::gateway) async fn serve(
    state: &GatewayState,
    (context, app, launch): (&HomeLaunchTokenContext, &App, &str),
    call: &ServiceCall,
    launch_of: impl Fn(&str) -> Result<String, No>,
) -> Result<Value, No> {
    let token = || launch_of(WALLET_WALLETCONNECT_CAPSULE_ID);
    let operation = call.operation.as_str();
    let kind = known(Service::Wallet, operation)?;
    if !app.is_own(WALLET_WALLETCONNECT_CAPSULE_ID) || !operation.starts_with("phone-") {
        return Err(No::denied(say!(
            "server.the_app_asked_for_something_home_does_not"
        )));
    }
    let window = Window {
        launch: launch.to_owned(),
        context: context.clone(),
    };
    if !window.is_open(state) {
        return Err(No::new(Why::Denied, NOT_SIGNED_IN));
    }
    if gateway_frontdoor::is_locked(&state.data_dir).await {
        return Err(No::denied(say!("server.unlock_home_first")));
    }
    if kind != Kind::Read {
        may_change(state, context)?;
    }
    if operation == "phone-permission" {
        wanted::<Nothing>(&call.params)?;
        return match call.step {
            ServiceStep::Question => permission::put(state, window, token()?, &launch_of).await,
            ServiceStep::Do => {
                let consent = call.consent.as_ref();
                let number = consent.and_then(|yes| yes["wallet_question"].as_str());
                let number = number.ok_or_else(|| No::denied(ASKS))?;
                ended(state, &window, None, number)
            }
            ServiceStep::More | ServiceStep::Stop => Err(No::denied(ASKS)),
        };
    }
    if operation == "phone-review" {
        let Review { request_id } = wanted(&call.params)?;
        return match call.step {
            ServiceStep::Question => put(state, window, token()?, request_id).await,
            ServiceStep::Do => {
                let consent = call.consent.as_ref();
                let number = consent.and_then(|yes| yes["wallet_question"].as_str());
                let number = number.ok_or_else(|| No::denied(ASKS))?;
                ended(state, &window, Some(&request_id), number)
            }
            ServiceStep::More | ServiceStep::Stop => Err(No::denied(ASKS)),
        };
    }
    if call.step != ServiceStep::Do || call.consent.is_some() {
        return Err(No::new(
            Why::NotFound,
            say!("server.home_asks_nothing_before_this"),
        ));
    }
    let wish = match operation {
        "phone-state" => wanted::<Nothing>(&call.params).map(|_| Act::Look)?,
        "phone-connect" => wanted::<Nothing>(&call.params).map(|_| Act::Show(window.clone()))?,
        "phone-disconnect" => wanted::<Nothing>(&call.params).map(|_| Act::End)?,
        "phone-link" => {
            let Link { address, chain_id } = wanted(&call.params)?;
            Act::Link {
                address,
                chain: chain_id,
            }
        }
        _ => return Err(gateway_app_services::unknown()),
    };
    let token = token()?;
    let shown = matches!(wish, Act::Show(_) | Act::Link { .. });
    let headers = headers_for(state, context, &token, shown)?;
    watch(state, &window, token);
    let mut said = act(state, &headers, wish).await?;
    permission::offer(state, context, &mut said);
    Ok(said)
}

// -- change events -----------------------------------------------------------

struct Watching {
    home: PathBuf,
    window: Window,
    token: String,
    telling: bool,
}

fn watching() -> std::sync::MutexGuard<'static, Vec<Watching>> {
    static ALL: StdMutex<Vec<Watching>> = StdMutex::new(Vec::new());
    ALL.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn watch(state: &GatewayState, window: &Window, token: String) {
    let mut all = watching();
    // One launch for each window: each one would open a session of its own.
    let known = |one: &Watching| one.home == state.data_dir && one.window.launch == window.launch;
    if all.iter().any(known) {
        return;
    }
    all.retain(|one| {
        let person = one.window.context.principal_id();
        crate::api::home_door::opened_by(&one.home, &one.window.launch, person)
    });
    if all.len() >= WINDOWS {
        all.remove(0);
    }
    all.push(Watching {
        home: state.data_dir.clone(),
        window: window.clone(),
        token,
        telling: false,
    });
}

/// Tells the screens of this person that there is something new to look at.
pub(super) fn changed(state: &GatewayState, principal: &str) {
    let mut all = watching();
    for one in all.iter_mut() {
        let theirs = one.home == state.data_dir && one.window.context.principal_id() == principal;
        if !theirs || one.telling {
            continue;
        }
        one.telling = true;
        let (state, token, launch) = (state.clone(), one.token.clone(), one.window.launch.clone());
        tokio::spawn(async move {
            let app = WALLET_WALLETCONNECT_CAPSULE_ID;
            gateway_screen::service_changed_of(&state, &token, &launch, app, "wallet").await;
            let mut all = watching();
            let same =
                |one: &&mut Watching| one.home == state.data_dir && one.window.launch == launch;
            if let Some(one) = all.iter_mut().find(same) {
                one.telling = false;
            }
        });
    }
}

/// The picture of a code, for the run of the screen that asked for it.
pub(in crate::api::gateway) async fn picture(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    app: &str,
    query: &str,
    name: &str,
) -> Option<Vec<u8>> {
    if app != WALLET_WALLETCONNECT_CAPSULE_ID || gateway_frontdoor::is_locked(&state.data_dir).await
    {
        return None;
    }
    let mut pairs = form_urlencoded::parse(query.as_bytes());
    let (_, launch) = pairs.find(|(key, _)| key == "run")?;
    let window = Window {
        launch: launch.into_owned(),
        context: context.clone(),
    };
    picture::bytes(state, &window, name).await
}

pub(in crate::api::gateway) fn is_picture(name: &str) -> bool {
    name.starts_with(picture::PREFIX)
}

// -- the review --------------------------------------------------------------

type Whose = (PathBuf, String, String);

fn whose(state: &GatewayState, context: &HomeLaunchTokenContext) -> Whose {
    let (person, session) = (context.principal_id(), context.session_id());
    (state.data_dir.clone(), person.into(), session.into())
}

struct Question {
    title: &'static str,
    parts: Parts,
    danger: bool,
    token: String,
    about: About,
}

enum About {
    Review(Box<Reviewed>),
    Permission(Box<permission::Asked>),
}

impl Question {
    fn window(&self) -> &Window {
        match &self.about {
            About::Review(reviewed) => &reviewed.window,
            About::Permission(asked) => &asked.window,
        }
    }

    fn yes(&self) -> &'static str {
        match self.about {
            About::Review(_) => "Approve",
            About::Permission(_) => say!("server.allow"),
        }
    }
}

struct Open {
    whose: Whose,
    launch: String,
    /// `None`: the question about the permission.
    request_id: Option<String>,
    since: std::time::Instant,
    question: Option<Question>,
    ended: Option<Result<Value, No>>,
}

fn all() -> std::sync::MutexGuard<'static, HashMap<String, Open>> {
    static OPEN: OnceLock<StdMutex<HashMap<String, Open>>> = OnceLock::new();
    let all = OPEN.get_or_init(Default::default).lock();
    let mut all = all.unwrap_or_else(std::sync::PoisonError::into_inner);
    // Nobody said no to a question that ran out of time. No phone was asked.
    let ran_out = |open: &Open| open.question.is_some() && open.since.elapsed() >= STANDS;
    let ran_out = all.iter().filter(|(_, open)| ran_out(open));
    let ran_out: Vec<_> = ran_out.map(|(number, _)| number.clone()).collect();
    for number in ran_out {
        keep(&mut all, &number, Err(gone()));
    }
    all.retain(|_, open| open.question.is_some() || open.since.elapsed() < KEPT);
    all
}

#[cfg(test)]
/// Puts the question that much further back in time.
pub(in crate::api::gateway) fn age_for_test(number: &str, by: Duration) {
    let mut all = all();
    let open = all.get_mut(number).expect("question still there");
    open.since = open.since.checked_sub(by).expect("the machine runs longer");
}

/// Whose oldest end gave way to a newer one, and when that last happened.
fn dropped() -> std::sync::MutexGuard<'static, HashMap<(PathBuf, String), std::time::Instant>> {
    static DROPPED: OnceLock<StdMutex<HashMap<(PathBuf, String), std::time::Instant>>> =
        OnceLock::new();
    let dropped = DROPPED.get_or_init(Default::default).lock();
    let mut dropped = dropped.unwrap_or_else(std::sync::PoisonError::into_inner);
    dropped.retain(|_, at| at.elapsed() < KEPT);
    dropped
}

/// Keeps the end of a question for the screen. Nobody may ever fetch it, so
/// the person's oldest end gives way when there are too many.
fn keep(all: &mut HashMap<String, Open>, number: &str, ended: Result<Value, No>) {
    let Some(open) = all.get_mut(number) else {
        return;
    };
    open.since = std::time::Instant::now();
    open.question = None;
    open.ended = Some(ended);
    let (home, person, _) = open.whose.clone();
    let mut ends: Vec<_> = all
        .iter()
        .filter(|(_, open)| open.ended.is_some())
        .filter(|(_, open)| open.whose.0 == home && open.whose.1 == person)
        .map(|(number, open)| (open.since, number.clone()))
        .collect();
    if ends.len() > ENDS {
        ends.sort();
        all.remove(&ends[0].1);
        dropped().insert((home, person), std::time::Instant::now());
    }
}

/// The connection that stands now, after the time was looked at.
async fn connection(state: &GatewayState, headers: &HeaderMap) -> Result<String, No> {
    let owner = owner(state, headers).await.map_err(refusal)?;
    let place = state
        .walletconnect
        .phones
        .slot(owner.verified_context().principal_id());
    let mut slot = place.lock().await;
    let fresh;
    let held = match slot.as_mut().filter(|held| !held.lost) {
        Some(held) => {
            let step = held.talk.tick(now());
            held.take(state, step).map_err(refusal)?;
            &*held
        }
        None => {
            let mut opened = Held::open(state, &owner).map_err(refusal)?;
            let _ = opened.talk.tick(now());
            fresh = opened;
            &fresh
        }
    };
    let stands = held.talk.connection().and_then(|_| held.talk.mark());
    stands.ok_or_else(|| No::new(Why::Conflict, NOT_ASKED))
}

fn refusal(error: anyhow::Error) -> No {
    match code_of(&error) {
        Some(_) => No::new(Why::Conflict, NOT_ASKED),
        None if error.is::<InternetOff>() => No::new(Why::Denied, NOT_DONE),
        None => {
            tracing::warn!(%error, "the phone of WalletConnect did not answer");
            No::new(Why::Unavailable, NOT_DONE)
        }
    }
}

/// Who asks, as Wallet's own question says it.
fn asker(state: &GatewayState, owner: &RuntimeWalletAuthority, binding: &Value) -> Parts {
    use gateway_transaction_effects::{
        wallet_display_transaction_bound, BROWSER_TRANSACTION_SOURCE,
    };
    let summary = system_wallet_approval_summary(binding);
    let mut row = summary
        .and_then(|summary| serde_json::to_value(summary).ok())
        .unwrap_or_else(|| json!({"address": binding["address"], "intent": binding["intent"]}));
    let name = row["requesting_app_name"]
        .as_str()
        .or(binding["requested_by_actor"].as_str())
        .unwrap_or_default();
    row["requesting_app_name"] = json!(visible_name(name));
    let shown = binding["intent"] != "transaction_intent"
        || wallet_display_transaction_bound(state, owner, binding, BROWSER_TRANSACTION_SOURCE);
    if let Some(site) = wallet_request_display_origin(binding).filter(|_| shown) {
        row["requesting_origin"] = json!(visible_name(&site));
    }
    who_asks(&row)
}

/// Home's question before the phone is asked. Home keeps the hash of what it shows.
async fn put(
    state: &GatewayState,
    window: Window,
    token: String,
    request_id: String,
) -> Result<Value, No> {
    let headers = headers_for(state, &window.context, &token, false)?;
    let connection = connection(state, &headers).await?;
    let owner = owner(state, &headers)
        .await
        .map_err(|_| No::new(Why::Denied, NOT_SIGNED_IN))?;
    let binding = walletconnect_request_binding(state, &owner, &request_id, "pending")
        .await
        .map_err(|_| No::new(Why::NotFound, GONE))?;
    let cannot = || No::new(Why::Invalid, CANNOT_SHOW);
    let payload_hash = stored_payload_hash(&binding).ok_or_else(cannot)?;
    let mut review = managed_signing_review(&binding).ok_or_else(cannot)?;
    let payment = binding["intent"] == "transaction_intent";
    let words = match payment {
        true => None,
        false => Some(requests::shown_words(&binding, &review).ok_or_else(cannot)?),
    };
    if payment {
        use gateway_transaction_effects::{
            wallet_display_transaction_bound, NATIVE_TRANSACTION_SOURCE,
        };
        let native =
            || wallet_display_transaction_bound(state, &owner, &binding, NATIVE_TRANSACTION_SOURCE);
        if let Some(purchase) = purchase_review(&binding["payload"]).filter(|_| native()) {
            review["purchase"] = purchase;
        }
    }
    let address = binding["address"].as_str().unwrap_or_default();
    let parts = parts_of(&review, address).ok_or_else(cannot)?;
    let mut shown = asker(state, &owner, &binding);
    shown.extend(parts);
    if json!(shown).to_string().len() > MAX_REVIEW {
        return Err(cannot());
    }
    let question = Question {
        title: match payment {
            true => say!("server.send_this_transaction"),
            false => say!("server.sign_this"),
        },
        parts: shown,
        danger: could_take_money(&review),
        token,
        about: About::Review(Box::new(Reviewed {
            request_id: request_id.clone(),
            payload_hash,
            binding,
            connection,
            words,
            window: window.clone(),
        })),
    };
    stand(state, window, Some(request_id), question)
}

fn stand(
    state: &GatewayState,
    window: Window,
    request_id: Option<String>,
    question: Question,
) -> Result<Value, No> {
    let number = gateway_home_token::uuid_like_token();
    let answer = json!({
        "title": question.title,
        "text": say!("server.home_shows_you_the_whole_of_it"),
        "yes": question.yes(),
        "danger": question.danger,
        "passkey": {"wallet_question": number},
    });
    let whose = whose(state, &window.context);
    let mut all = all();
    let open = |open: &&Open| open.whose == whose && open.ended.is_none();
    if all.values().filter(open).count() >= AT_ONCE {
        let text = say!("server.answer_the_questions_that_home_has_asked");
        return Err(No::new(Why::Unavailable, text));
    }
    let open = Open {
        whose,
        launch: window.launch,
        request_id,
        since: std::time::Instant::now(),
        question: Some(question),
        ended: None,
    };
    all.insert(number, open);
    Ok(answer)
}

/// What Home's own page draws. `None`: this is no question of this screen.
pub(in crate::api::gateway) fn read(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    number: &str,
) -> Option<Result<Value, No>> {
    let all = all();
    let open = all
        .get(number)
        .filter(|open| open.whose == whose(state, context))?;
    let question = open
        .question
        .as_ref()
        .filter(|question| question.window().is_open(state));
    Some(question.map_or_else(
        || Err(gone()),
        |question| {
            let (app_token, passkey) = match &question.about {
                About::Review(_) => ("", Value::Null),
                About::Permission(asked) => (asked.inbox.as_str(), asked.step()),
            };
            Ok(json!({
                "title": question.title,
                "parts": question.parts,
                "yes": question.yes(),
                "danger": question.danger,
                "asks_for_key": false,
                "app_token": app_token,
                "passkey": passkey,
                "wallet": null,
            }))
        },
    ))
}

/// A no ends a question that still stands. It undoes no yes.
pub(in crate::api::gateway) fn no(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    number: &str,
) -> bool {
    let mut all = all();
    let Some(open) = all
        .get(number)
        .filter(|open| open.whose == whose(state, context))
    else {
        return false;
    };
    if open.question.is_some() {
        keep(&mut all, number, Err(said_no()));
    }
    true
}

struct Settling {
    number: String,
    ended: Option<Result<Value, No>>,
}

impl Drop for Settling {
    fn drop(&mut self) {
        let ended = self.ended.take().unwrap_or_else(|| Err(nobody_knows()));
        keep(&mut all(), &self.number, ended);
    }
}

/// The person's yes. It is taken once, whatever becomes of it.
pub(in crate::api::gateway) async fn yes(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    number: &str,
    proof: &str,
) -> Option<Result<(), No>> {
    let question = {
        let mut all = all();
        let open = all
            .get_mut(number)
            .filter(|open| open.whose == whose(state, context))?;
        open.question.take()
    };
    let Some(question) = question else {
        return Some(Err(gone()));
    };
    let settling = Settling {
        number: number.to_owned(),
        ended: None,
    };
    let state = state.clone();
    let context = context.clone();
    let proof = proof.to_owned();
    // A page that goes away in the middle does not leave the yes half used.
    let done = tokio::spawn(async move {
        let mut settling = settling;
        let done = settle(&state, &context, question, proof).await;
        let told = match &done {
            Ok(view) if view["schema"] == "elastos.wallet.phone/v1" => Ok(()),
            Ok(_) => Err(No::new(Why::Conflict, NOT_ASKED)),
            Err(why) => Err(why.clone()),
        };
        settling.ended = Some(done);
        told
    });
    Some(done.await.unwrap_or_else(|_| Err(nobody_knows())))
}

async fn settle(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    question: Question,
    proof: String,
) -> Result<Value, No> {
    may_change(state, context)?;
    let headers = headers_for(state, context, &question.token, false)?;
    match question.about {
        About::Review(reviewed) => act(state, &headers, Act::Reviewed(reviewed)).await,
        About::Permission(asked) => {
            permission::allow(state, context, *asked, &proof).await?;
            act(state, &headers, Act::Look).await
        }
    }
}

/// What the screen hears after its window brought the number back.
fn ended(
    state: &GatewayState,
    window: &Window,
    request_id: Option<&str>,
    number: &str,
) -> Result<Value, No> {
    let mut all = all();
    let open = all.get(number).filter(|open| {
        open.whose == whose(state, &window.context)
            && open.launch == window.launch
            && open.request_id.as_deref() == request_id
    });
    let Some(open) = open else {
        // It may be the end of a yes that gave way to newer ones.
        let (home, person, _) = whose(state, &window.context);
        if !all.contains_key(number) && dropped().contains_key(&(home, person)) {
            return Err(nobody_knows());
        }
        return Err(said_no());
    };
    if open.question.is_some() {
        return Err(said_no());
    }
    if open.ended.is_none() {
        return Err(nobody_knows());
    }
    all.remove(number)
        .and_then(|open| open.ended)
        .unwrap_or_else(|| Err(said_no()))
}

/// Home's question whether WalletConnect may connect wallets. The screen asks
/// for it; Home's own page shows it, and the person's passkey decides.
mod permission {
    use super::*;
    use gateway_inbox_service::{allow_walletconnect, Proof};

    const OFF: &str = "walletconnect_internet_off";
    const ADMIN: &str = say!("server.an_admin_of_this_home_allows_walletconnect");
    const CLEANUP: &str = say!("server.finish_clearing_the_previous_walletconnect");

    /// The request that Home shows, and the launch of Inbox that its passkey step
    /// is for.
    pub(super) struct Asked {
        id: String,
        request: Value,
        pub(super) inbox: String,
        pub(super) window: Window,
    }

    impl Asked {
        pub(super) fn step(&self) -> Value {
            json!({"operation": GRANT, "request": self.request})
        }
    }

    /// What this person can do while WalletConnect is off.
    fn can(state: &GatewayState, context: &HomeLaunchTokenContext) -> &'static str {
        if ensure_admin_context(&state.data_dir, context).is_err() {
            return "admin";
        }
        match load(&state.data_dir) {
            Ok(Some(consent)) if consent.cleanup_pending => "cleanup",
            Ok(_) if may_change(state, context).is_ok() => "ask",
            _ => "",
        }
    }

    /// Tells the screen of a WalletConnect that is off whether it may ask.
    pub(super) fn offer(state: &GatewayState, context: &HomeLaunchTokenContext, said: &mut Value) {
        if said["error"] != OFF {
            return;
        }
        let can = can(state, context);
        if !can.is_empty() {
            said["permission"] = json!(can);
        }
    }

    /// Home's question about the permission. Home makes the request that the
    /// passkey signs.
    pub(super) async fn put(
        state: &GatewayState,
        window: Window,
        token: String,
        launch_of: &impl Fn(&str) -> Result<String, No>,
    ) -> Result<Value, No> {
        let context = &window.context;
        match can(state, context) {
            "ask" => {}
            "admin" => return Err(No::denied(ADMIN)),
            "cleanup" => return Err(No::new(Why::Conflict, CLEANUP)),
            _ => return Err(No::new(Why::Unavailable, NOT_DONE)),
        }
        let headers = headers_for(state, context, &token, false)?;
        connector_launch_authority(&state.data_dir, &headers)
            .map_err(|_| No::new(Why::Denied, NOT_SIGNED_IN))?;
        verify_sdk(state)
            .await
            .map_err(|_| No::new(Why::Unavailable, NOT_DONE))?;
        ask_again(state, context).await.map_err(|error| {
            if error.is::<AdminConsentRequired>() {
                No::denied(ADMIN)
            } else {
                tracing::warn!(%error, "WalletConnect could not ask for its permission");
                No::new(Why::Conflict, NOT_DONE)
            }
        })?;
        let consent = load(&state.data_dir)
            .ok()
            .flatten()
            .filter(|consent| consent.status == "requested")
            .ok_or_else(|| No::new(Why::Conflict, CHANGED))?;
        let request = request(&consent).map_err(|_| No::new(Why::Conflict, CHANGED))?;
        let inbox = launch_of(INBOX_CAPSULE_ID)?;
        let question = Question {
            title: say!("server.allow_walletconnect_to_connect_wallets"),
            parts: vec![json!({"note": say!("server.walletconnect_connects_through_its_relay")})],
            danger: false,
            token,
            about: About::Permission(Box::new(Asked {
                id: consent.id,
                request,
                inbox,
                window: window.clone(),
            })),
        };
        stand(state, window, None, question)
    }

    /// The person's yes with their passkey, for the request that was shown.
    pub(super) async fn allow(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        asked: Asked,
        proof: &str,
    ) -> Result<(), No> {
        if !asked.window.is_open(state) {
            return Err(gone());
        }
        if gateway_frontdoor::is_locked(&state.data_dir).await {
            return Err(No::denied(say!("server.unlock_home_first")));
        }
        if proof.is_empty() {
            return Err(No::denied(say!(
                "server.confirm_with_your_passkey_to_go_on"
            )));
        }
        let now = load(&state.data_dir).ok().flatten();
        let same = now.is_some_and(|consent| {
            consent.status == "requested" && request(&consent).ok() == Some(asked.request)
        });
        if !same {
            return Err(No::new(Why::Conflict, CHANGED));
        }
        let proof = Proof {
            token: proof,
            launch: &asked.inbox,
        };
        allow_walletconnect(state, context, &asked.id, proof)
            .await
            .map_err(|refusal| match refusal.kind {
                "conflict" => No::new(Why::Conflict, CHANGED),
                "denied" => No::denied(say!("server.confirm_with_your_passkey_to_go_on")),
                _ => No::new(Why::Unavailable, NOT_DONE),
            })
    }
}
