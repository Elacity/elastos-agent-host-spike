//! Home's service `inbox`: what an app may see and do of a person's Inbox.
//!
//! docs/UI_V03.md lists its operations. [`answer`] does the ones that read or
//! change, and refuses every other name. A yes is never an app's to give:
//! [`question`] says what Home asks the person, and [`settle`] does it after
//! the person's yes. The question is bound to the request as the person sees
//! it. When the request is another one by then, nothing is done.
//!
//! The requests, the answers and every check of who may give them are those
//! of `gateway_inbox`, so this service gives nobody a right.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use super::*;

#[path = "gateway_inbox_service/cards.rs"]
mod cards;
#[path = "gateway_inbox_service/words.rs"]
mod words;

#[cfg(test)]
#[path = "gateway_inbox_service/tests.rs"]
mod tests;

use cards::{start_of, Act, Card, Fact, Look, Opens, Passkey, Reply, Says, Standing};
pub(in crate::api) use words::Refusal;
use words::CHANGED;

/// What an operation needs: the right to read, the right to change, or the
/// person's own yes in Home's question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api) enum Kind {
    Read,
    Change,
    Asks,
}

/// The closed list.
pub(in crate::api) const KINDS: &[(&str, Kind)] = &[
    ("list", Kind::Read),
    ("seen", Kind::Change),
    ("dismiss", Kind::Change),
    ("refuse", Kind::Change),
    ("answer", Kind::Asks),
];

/// Entries in one answer of `list`, and ids in one `seen`.
const MOST: usize = 500;
/// One answer of a service is at most 1 MiB. This leaves room for the frame.
const LIST_BYTES: usize = 896 * 1024;
/// The words beside the whole request, for a page that shows a short question.
const SHORT: usize = 4 * 1024;
/// A look at the Inbox answers its later parts for this long.
const LOOK_LASTS: Duration = Duration::from_secs(60);
const LOOKS: usize = 32;
/// How long Home's question stands. The passkey step has its own shorter end.
const QUESTION_STANDS: Duration = Duration::from_secs(5 * 60);
const QUESTIONS: usize = 64;

const GONE: &str = say!("server.that_request_is_no_longer_available_select");
const WALLET_GONE: &str = say!("server.this_request_is_unavailable_go_back_to_the");

/// One look at the Inbox of one person.
struct Glance {
    /// Names this content, so a later part comes from the same one.
    at: String,
    cards: Vec<Card>,
}

impl Glance {
    /// The time of the entry that was shown: a newer one in its place stays.
    fn time_of(&self, id: &str) -> Option<u64> {
        let card = self.cards.iter().find(|card| card.id == id)?;
        Some(card.at)
    }

    fn find(&self, id: &str, mark: Option<&str>) -> Result<&Card, Refusal> {
        let gone = match id.starts_with("wallet-approval-request:") {
            true => WALLET_GONE,
            false => GONE,
        };
        let card = self.cards.iter().find(|card| card.id == id);
        let card = card.ok_or_else(|| Refusal::not_found(gone))?;
        match mark {
            Some(mark) if mark != card.mark => Err(Refusal::conflict(CHANGED)),
            _ => Ok(card),
        }
    }
}

/// Whose look it is.
#[derive(Clone, PartialEq, Eq)]
struct Whose {
    home: std::path::PathBuf,
    person: String,
    session: String,
}

impl Whose {
    fn of(state: &GatewayState, context: &HomeLaunchTokenContext) -> Self {
        Self {
            home: state.data_dir.clone(),
            person: context.principal_id().into(),
            session: context.session_id().into(),
        }
    }
}

type Looks = VecDeque<(Whose, Instant, Arc<Glance>)>;

fn looks() -> MutexGuard<'static, Looks> {
    static KEPT: OnceLock<Mutex<Looks>> = OnceLock::new();
    let kept = KEPT.get_or_init(Default::default);
    kept.lock().unwrap_or_else(|error| error.into_inner())
}

/// The questions that stand, each for one answer of one person. The page and
/// the app name a question by the request and the answer alone.
type Asked = VecDeque<(Whose, Instant, Arc<Question>)>;

fn asked() -> MutexGuard<'static, Asked> {
    static STANDING: OnceLock<Mutex<Asked>> = OnceLock::new();
    let standing = STANDING.get_or_init(Default::default);
    standing.lock().unwrap_or_else(|error| error.into_inner())
}

/// What Home asks the person before it does an answer.
pub(in crate::api) struct Question {
    pub title: String,
    pub body: String,
    /// The parts of both that somebody else wrote.
    pub outside: Vec<String>,
    pub facts: Vec<Fact>,
    /// The body ends with this point in time.
    pub on: Option<u64>,
    pub site: Option<String>,
    /// The words over the two buttons, when there are any.
    pub sure: Option<&'static str>,
    pub yes: String,
    pub no: &'static str,
    pub danger: bool,
    /// The passkey step, over exactly the request that is shown.
    pub passkey: Option<Step>,
    id: String,
    answer: String,
    mark: String,
}

/// The passkey step that Home's page makes with its own launch of Inbox.
pub(in crate::api) struct Step {
    pub operation: &'static str,
    pub request: Value,
}

impl Question {
    /// For Home's page: the fields that every service gives, and the whole
    /// request beside them, which the page shows in their place. A long text is
    /// in it once, because one message of Home has at most 2 MiB.
    pub(in crate::api) fn for_the_page(&self) -> Value {
        let body = match self.facts.is_empty() {
            true => self.body.as_str(),
            // The facts stand on the page in place of the body.
            false => "",
        };
        let passkey = self
            .passkey
            .as_ref()
            .map(|step| json!({ "operation": step.operation, "request": step.request }));
        let mut shown = json!({
            "title": start_of(&self.title, SHORT),
            "text": start_of(&self.body, SHORT),
            "yes": self.yes,
            "danger": self.danger,
            "passkey": passkey,
            "request": {
                "title": self.title,
                "body": body,
                "outside": self.outside,
                "facts": self.facts,
                "on": self.on,
                "site": self.site,
                "sure": self.sure,
                "yes": self.yes,
                "no": self.no,
                "danger": self.danger,
                "passkey": passkey,
            },
        });
        // The name of a contact to choose stays as it is in every language.
        if self.answer.starts_with("person-") {
            shown["request"]["yes_is_name"] = true.into();
        }
        shown
    }
}

/// What was done after a yes.
#[derive(Debug)]
pub(in crate::api) struct Done {
    pub message: String,
    /// What the person can go on with now, such as the app they allowed.
    pub opens: Option<Opens>,
}

impl Done {
    /// For the app that asked.
    pub(in crate::api) fn for_the_app(&self) -> Value {
        let mut answer = json!({ "message": self.message });
        if let Some(opens) = &self.opens {
            answer["opens"] = json!(opens);
        }
        answer
    }
}

/// Does an operation that reads or changes, for the person who opened the app.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    operation: &str,
    params: &Value,
) -> Result<Value, Refusal> {
    let kind = KINDS.iter().find(|(name, _)| *name == operation);
    match (operation, kind) {
        ("list", _) => list(state, context, params).await,
        ("seen", _) => seen(state, context, params).await,
        ("dismiss", _) => dismiss(state, context, params).await,
        ("refuse", _) => refuse(state, context, params).await,
        (_, Some(_)) => Err(Refusal::denied("Home asks the person for this answer")),
        (_, None) => Err(Refusal::not_found(format!(
            "inbox has no operation named {operation}"
        ))),
    }
}

fn list_params(params: &Value) -> Result<(usize, usize, Option<String>), Refusal> {
    if !params.is_object() {
        return Err(Refusal::invalid("params are a JSON object"));
    }
    let from = number(params, "from")?.unwrap_or(0);
    let max = number(params, "max")?.unwrap_or(MOST).min(MOST);
    if max == 0 {
        return Err(Refusal::invalid("max is at least 1"));
    }
    Ok((from, max, text(params, "at")?))
}

/// `{from?, max?, at?}` gives one part of the entries, the newest first.
async fn list(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
) -> Result<Value, Refusal> {
    let (from, max, at) = list_params(params)?;
    let kept = at.as_deref().and_then(|at| {
        let whose = Whose::of(state, context);
        let looks = looks();
        let kept = looks
            .iter()
            .find(|(of, since, look)| *of == whose && since.elapsed() < LOOK_LASTS && look.at == at)
            .map(|(_, _, look)| look.clone());
        kept
    });
    let look = match kept {
        // A kept look answers for a session that still stands.
        Some(look) => {
            launch(state, context).await?;
            look
        }
        None => look(state, context).await?,
    };
    if at.is_some_and(|at| at != look.at) {
        return Err(Refusal::conflict(say!(
            "server.the_list_changed_read_it_again"
        )));
    }
    let count = |of: fn(&Card) -> bool| look.cards.iter().filter(|card| of(card)).count();
    let mut answer = json!({
        "at": look.at,
        "total": look.cards.len(),
        "unread": count(|card| !card.read),
        "attention": count(|card| card.severity == "attention"),
        "pending": count(|card| card.counts),
    });
    let mut bytes = answer.to_string().len() + 64;
    let mut entries = Vec::new();
    for card in look.cards.iter().skip(from).take(max) {
        let shown = card.shown_within(LIST_BYTES);
        bytes += shown.to_string().len() + 1;
        if bytes > LIST_BYTES && !entries.is_empty() {
            break;
        }
        entries.push(shown);
    }
    // Looked at after the entries: what stands here still has no answer.
    let over = over(state, context, &look);
    if !over.is_empty() {
        answer["over"] = over.into();
    }
    let next = from + entries.len();
    if next < look.cards.len() && !entries.is_empty() {
        answer["next"] = next.into();
    }
    answer["entries"] = entries.into();
    Ok(answer)
}

/// The questions that Home still asks although their request is gone, or is
/// another one by now. A yes to them changes nothing any more, so the app that
/// asked can take them away from in front of the person. A question whose yes
/// is being done is not among them.
fn over(state: &GatewayState, context: &HomeLaunchTokenContext, look: &Glance) -> Vec<Value> {
    let whose = Whose::of(state, context);
    let asked = asked();
    let stand = asked
        .iter()
        .filter(|(of, since, _)| *of == whose && since.elapsed() < QUESTION_STANDS);
    stand
        .filter(|(_, _, question)| look.find(&question.id, Some(&question.mark)).is_err())
        .map(|(_, _, question)| json!({ "id": question.id, "answer": question.answer }))
        .collect()
}

/// `{id, mark?}` or `{ids, marks?}`. Only news becomes read by being shown: a request
/// that waits for an answer stays new until it has one. Of many, some may be
/// gone. With `marks`, one for each id, an entry that is another one by now
/// stays new, and `changed` names it: a chat has one entry for all messages.
async fn seen(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
) -> Result<Value, Refusal> {
    let one = text(params, "id")?;
    let ids = match (one.clone(), params.get("ids")) {
        (Some(id), None) => vec![id],
        (None, Some(Value::Array(ids))) if ids.len() <= MOST => ids
            .iter()
            .map(|id| id.as_str().map(Into::into))
            .collect::<Option<Vec<String>>>()
            .ok_or_else(|| Refusal::invalid("ids are texts"))?,
        (None, Some(Value::Array(_))) => {
            return Err(Refusal::invalid(format!("ids has at most {MOST} entries")))
        }
        _ => return Err(Refusal::invalid("seen needs id or ids")),
    };
    let marks = match params.get("marks") {
        None | Some(Value::Null) if one.is_some() => text(params, "mark")?.map(|mark| vec![mark]),
        None | Some(Value::Null) => None,
        Some(Value::Array(marks)) if marks.len() == ids.len() && one.is_none() => marks
            .iter()
            .map(|mark| mark.as_str().map(Into::into))
            .collect::<Option<Vec<String>>>()
            .map(Some)
            .ok_or_else(|| Refusal::invalid("marks are texts"))?,
        Some(_) => return Err(Refusal::invalid("marks has one entry for each of ids")),
    };
    let look = look(state, context).await?;
    if let Some(id) = &one {
        look.find(id, None)?;
    }
    let launch = launch(state, context).await?;
    let card = |id: &str| look.cards.iter().find(|card| card.id == id);
    let mut changed = Vec::new();
    let mut shown = Vec::new();
    for (place, id) in ids.iter().enumerate() {
        let mark = marks.as_ref().map(|marks| &marks[place]);
        match card(id) {
            Some(card) if mark.is_some_and(|mark| *mark != card.mark) => changed.push(id),
            Some(card) if card.reads && !card.read => shown.push(id),
            _ => {}
        }
    }
    // The notice of an update keeps for each account whether it was read.
    let (of_update, stored): (Vec<_>, Vec<_>) = shown
        .into_iter()
        .map(|id| (id.as_str(), look.time_of(id)))
        .partition(|(id, _)| id.starts_with("home-update:") || id.starts_with("home-storage:"));
    if !stored.is_empty() {
        gateway_inbox::mark_all_read(&state.data_dir, &launch.context, &stored)
            .map_err(words::of_error)?;
        forget(state, context);
    }
    for (id, seen) in of_update {
        act(state, &launch, format!("notification-read:{id}"), seen).await?;
    }
    match changed.is_empty() {
        true => Ok(json!({})),
        false => Ok(json!({ "changed": changed })),
    }
}

/// `{id, mark?}`: what the person read is put away, and nothing that came in
/// its place since then.
async fn dismiss(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
) -> Result<Value, Refusal> {
    let id = needed(params, "id")?;
    let mark = text(params, "mark")?;
    let look = look(state, context).await?;
    if !look.find(&id, mark.as_deref())?.dismiss {
        return Err(Refusal::denied(say!(
            "server.this_request_stays_until_it_has_an_answer"
        )));
    }
    let launch = launch(state, context).await?;
    act(
        state,
        &launch,
        format!("notification-dismiss:{id}"),
        look.time_of(&id),
    )
    .await?;
    Ok(json!({}))
}

/// `{id, answer?, mark?}`: a no that takes nothing away. Without `answer` it
/// is the first no there is.
async fn refuse(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
) -> Result<Value, Refusal> {
    let id = needed(params, "id")?;
    let (named, mark) = (text(params, "answer")?, text(params, "mark")?);
    let look = look(state, context).await?;
    let card = look.find(&id, mark.as_deref())?;
    let reply = match &named {
        Some(name) => card.reply(name),
        None => card.no(),
    };
    let reply = reply.ok_or_else(|| no_answer(named.as_deref().unwrap_or("no")))?;
    if reply.asks() {
        return Err(Refusal::denied("Home asks the person for this answer"));
    }
    let Act::Send(action) = &reply.act else {
        return Err(no_answer(&reply.id));
    };
    let launch = launch(state, context).await?;
    let message = act(state, &launch, action.clone(), None).await?;
    Ok(json!({ "message": message }))
}

/// `{id, answer, mark?}`: what Home asks before it does this answer. The
/// question stands until its answer, for five minutes, or until the same thing
/// is asked again.
pub(in crate::api) async fn question(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
) -> Result<Arc<Question>, Refusal> {
    let id = needed(params, "id")?;
    let named = needed(params, "answer")?;
    let mark = text(params, "mark")?;
    let launch = launch(state, context).await?;
    let mut look = look(state, context).await?;
    let act = {
        let card = look.find(&id, mark.as_deref())?;
        let reply = card.reply(&named);
        reply.ok_or_else(|| no_answer(&named))?.act.clone()
    };
    // The decision that is shown has ended or was a no. Home asks again, and
    // the question is about the new request.
    if !matches!(act, Act::Send(_)) {
        let asked = match act {
            Act::AskBrowserAgain => gateway_browser_internet::ask_again(state, context).await,
            _ => gateway_walletconnect::ask_again(state, context).await,
        };
        asked.map_err(words::of_error)?;
        look = self::look(state, context).await?;
    }
    let card = look.find(&id, None)?;
    let reply = card.reply(&named).ok_or_else(|| no_answer(&named))?;
    if !matches!(reply.act, Act::Send(_)) {
        return Err(Refusal::conflict(CHANGED));
    }
    let passkey = step(state, &launch, reply).await?;
    let taking = reply.says == Says::No;
    let question = Arc::new(Question {
        title: card.title.clone(),
        body: card.body.clone(),
        outside: card.outside.clone(),
        facts: card.facts.clone(),
        on: card.on,
        site: card.site.clone(),
        sure: reply.sure,
        yes: reply.label.to_string(),
        no: if taking {
            say!("server.cancel")
        } else {
            say!("server.not_now")
        },
        danger: reply.look == Look::Danger,
        passkey,
        id,
        answer: named,
        mark: card.mark.clone(),
    });
    let whose = Whose::of(state, context);
    let mut asked = asked();
    asked.retain(|(of, since, known)| {
        let same = *of == whose && known.id == question.id && known.answer == question.answer;
        !same && since.elapsed() < QUESTION_STANDS
    });
    if asked.len() >= QUESTIONS {
        asked.pop_front();
    }
    asked.push_back((whose, Instant::now(), question.clone()));
    Ok(question)
}

/// What the person's passkey brought: the proof, and the launch of Inbox that
/// Home asked for it with.
pub(in crate::api) struct Proof<'a> {
    pub(in crate::api) token: &'a str,
    pub(in crate::api) launch: &'a str,
}

/// The passkey step of the question that these params asked, while it stands.
pub(in crate::api) fn step_of(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
) -> Option<Value> {
    let whose = Whose::of(state, context);
    let asked = asked();
    let known = asked.iter().find(|(of, since, question)| {
        *of == whose
            && since.elapsed() < QUESTION_STANDS
            && params["id"] == question.id.as_str()
            && params["answer"] == question.answer.as_str()
    });
    let step = known?.2.for_the_page()["passkey"].take();
    (!step.is_null()).then_some(step)
}

/// The person said yes to the question that these params asked. A question is
/// good for one answer.
pub(in crate::api) async fn settle(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    params: &Value,
    proof: Option<Proof<'_>>,
) -> Result<Done, Refusal> {
    let (id, named) = (needed(params, "id")?, needed(params, "answer")?);
    // The session can end while the question stands.
    let own = launch(state, context).await?;
    let step_up_token = proof.as_ref().map(|proof| proof.token.to_string());
    let launch = match &proof {
        Some(proof) => launch_of_the_step(state, context, proof.launch)?,
        None => own,
    };
    let question = {
        let whose = Whose::of(state, context);
        let mut asked = asked();
        asked.retain(|(_, since, _)| since.elapsed() < QUESTION_STANDS);
        let place = asked.iter().position(|(of, _, question)| {
            *of == whose && question.id == id && question.answer == named
        });
        place
            .and_then(|place| asked.remove(place))
            .map(|(_, _, question)| question)
    };
    let look = look(state, context).await?;
    let Some(question) = question else {
        look.find(&id, None)?;
        return Err(Refusal::conflict(say!("server.home_no_longer_asks_this")));
    };
    let card = look.find(&question.id, Some(&question.mark))?;
    let answer = &question.answer;
    let reply = card.reply(answer).ok_or_else(|| no_answer(answer))?;
    let Act::Send(action) = &reply.act else {
        return Err(Refusal::conflict(CHANGED));
    };
    if question.passkey.is_some() && step_up_token.is_none() {
        return Err(Refusal::denied(say!(
            "server.your_passkey_is_needed_for_this_answer"
        )));
    }
    let shown = InboxActionRequest {
        action_id: action.clone(),
        step_up_token,
        request_binding: reply.binding.clone(),
        step_up_request: card.approved.clone(),
        seen: Some(card.at),
    };
    let message = gateway_inbox::act(state, &launch, &shown).await;
    forget(state, context);
    let (message, _) = message.map_err(words::of_error)?;
    Ok(Done {
        message,
        opens: reply.then.clone(),
    })
}

/// The person's yes to WalletConnect, given in Home's own question over the
/// screen of WalletConnect. It is the same answer as Inbox's, with its checks.
#[cfg(unix)]
pub(in crate::api) async fn allow_walletconnect(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    id: &str,
    proof: Proof<'_>,
) -> Result<(), Refusal> {
    let launch = launch_of_the_step(state, context, proof.launch)?;
    let action = InboxActionRequest {
        action_id: format!("walletconnect-internet-allow:{id}"),
        step_up_token: Some(proof.token.to_owned()),
        request_binding: None,
        step_up_request: None,
        seen: None,
    };
    let done = gateway_inbox::act(state, &launch, &action).await;
    forget(state, context);
    done.map(|_| ()).map_err(words::of_error)
}

fn no_answer(name: &str) -> Refusal {
    Refusal::invalid(format!("this request has no answer named {name}"))
}

/// An answer that needs no question.
async fn act(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    action_id: String,
    seen: Option<u64>,
) -> Result<String, Refusal> {
    let action = InboxActionRequest {
        action_id,
        step_up_token: None,
        request_binding: None,
        step_up_request: None,
        seen,
    };
    let done = gateway_inbox::act(state, launch, &action).await;
    forget(state, &launch.context);
    let (message, _) = done.map_err(words::of_error)?;
    Ok(message)
}

/// The passkey step of this answer. Browser and WalletConnect keep the request
/// that it is over themselves, and this is the one they compare with later.
async fn step(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    reply: &Reply,
) -> Result<Option<Step>, Refusal> {
    let Some(passkey) = &reply.passkey else {
        return Ok(None);
    };
    let (operation, request) = match passkey {
        Passkey::Over(operation, request) => (*operation, Ok(request.clone())),
        Passkey::Browser(operation) => (
            *operation,
            gateway_browser_internet::step_up_request(state, launch, operation).await,
        ),
        Passkey::WalletConnect(operation) => (
            *operation,
            gateway_walletconnect::step_up_request(state, launch, operation).await,
        ),
    };
    let request = request.map_err(words::of_error)?;
    Ok(Some(Step { operation, request }))
}

/// Inbox's own launch for this person, for a moment. Its making and its
/// reading check the session, the passkey and the account as for the page of
/// Inbox.
async fn launch(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<RequiredHomeLaunchToken, Refusal> {
    let made = (|| {
        let home = &state.data_dir;
        let now = now_ts();
        let token = gateway_home_token::issue_home_launch_token_at(
            home,
            &HomeLaunchContext::projection(INBOX_CAPSULE_ID, INBOX_CAPSULE_ID),
            context,
            now,
            gateway_home_token::LaunchExpiry::Cap(now + 60),
        )?;
        let allowed = [INBOX_CAPSULE_ID];
        gateway_home_token::require_carried_home_launch_token(home, &token, &allowed)
    })();
    made.context("home launch token")
        .map_err(|error| words::signed_out(&error))
}

/// A passkey step belongs to the launch of Inbox that it was made with, and
/// this one must be of the same sign-in.
fn launch_of_the_step(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    token: &str,
) -> Result<RequiredHomeLaunchToken, Refusal> {
    let launch = gateway_home_token::require_carried_home_launch_token(
        &state.data_dir,
        token,
        &[INBOX_CAPSULE_ID],
    )
    .map_err(|error| words::signed_out(&error))?;
    let same = launch.context.principal_id() == context.principal_id()
        && launch.context.session_id() == context.session_id()
        && launch.context.grant_id() == context.grant_id();
    match same {
        true => Ok(launch),
        false => Err(Refusal::denied(say!(
            "server.this_question_was_for_another_session"
        ))),
    }
}

/// Everything in the Inbox of this person now, the newest first. What has no
/// time and waits for an answer stands before all.
async fn look(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
) -> Result<Arc<Glance>, Refusal> {
    let launch = launch(state, context).await?;
    let authority = runtime_wallet_authority(&state.data_dir, &launch).map_err(words::of_error)?;
    let content = gateway_inbox::content(state, &authority)
        .await
        .map_err(words::of_error)?;
    let standing = Standing {
        wallet_session: content.wallet_session,
        browser_is_stopping: !gateway_browser_internet::is_allowed(&state.data_dir),
        walletconnect_is_stopping: !gateway_walletconnect::is_allowed(&state.data_dir),
    };
    #[cfg(unix)]
    let hosted: Vec<_> = content
        .hosted_routes
        .iter()
        .filter_map(|route| Card::hosted(route, standing))
        .collect();
    #[cfg(not(unix))]
    let hosted = Vec::new();
    let entries = content.notifications.entries.into_iter();
    let mut cards: Vec<_> = entries
        .map(|entry| Card::read(entry, standing))
        .chain(hosted)
        .collect();
    cards.sort_by_key(|card| {
        let waits_without_time = card.at == 0 && card.severity == "attention";
        (!waits_without_time, std::cmp::Reverse(card.at))
    });
    let mut names = Sha256::new();
    for card in &cards {
        names.update([u8::from(card.read), u8::from(card.elsewhere)]);
        names.update(card.mark.as_bytes());
    }
    let look = Arc::new(Glance {
        at: hex::encode(names.finalize()),
        cards,
    });
    let whose = Whose::of(state, context);
    let mut kept = looks();
    kept.retain(|(of, since, _)| *of != whose && since.elapsed() < LOOK_LASTS);
    if kept.len() >= LOOKS {
        kept.pop_front();
    }
    kept.push_back((whose, Instant::now(), look.clone()));
    Ok(look)
}

/// Something changed for this person, so the next part is a new look.
fn forget(state: &GatewayState, context: &HomeLaunchTokenContext) {
    let whose = Whose::of(state, context);
    looks().retain(|(of, _, _)| *of != whose);
}

fn text(params: &Value, name: &str) -> Result<Option<String>, Refusal> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !text.is_empty() && text.len() <= 1024 => {
            Ok(Some(text.clone()))
        }
        Some(_) => Err(Refusal::invalid(format!(
            "{name} is a text of 1 to 1,024 bytes"
        ))),
    }
}

fn needed(params: &Value, name: &str) -> Result<String, Refusal> {
    text(params, name)?.ok_or_else(|| Refusal::invalid(format!("{name} is missing")))
}

fn number(params: &Value, name: &str) -> Result<Option<usize>, Refusal> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| Refusal::invalid(format!("{name} is a whole number"))),
    }
}

#[test]
fn method_examples_inbox() {
    crate::api::method_examples::check("inbox/sealed", "requests.list", |v| {
        list_params(&v).is_ok()
    });
}
