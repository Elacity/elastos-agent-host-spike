//! The question of an app, over the app that asks, and the answers that fit it.
//!
//! Inbox shows the same request. Both answer through [`answer_app`], after the
//! same checks: the request is open, it belongs to this person, and this person
//! saw it. An app never sees the question and cannot answer it.

use super::*;
use crate::app_answers;
use crate::app_right_words::{question, Part, Right};
use crate::principal_did::MESSAGING_CHOOSE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub(super) enum Answer {
    /// Until the person takes it back.
    Always,
    /// Until the app ends.
    Run,
    /// For one use.
    Once,
    No,
    /// This contact, when the app asks whom the person means.
    Person(ContactMark),
}

/// Names a contact in the answers to one question. It is made of the question
/// and their identity, so it holds for this one question and tells no identity.
type ContactMark = [u8; 16];

fn mark(request_id: &str, did: &str) -> ContactMark {
    use sha2::{Digest, Sha256};
    let mark = Sha256::digest(format!("{request_id}\n{did}"));
    mark[..16].try_into().expect("16 bytes")
}

/// The same answers in the words of the page.
const WORDS: [(&str, Answer); 4] = [
    ("always", Answer::Always),
    ("run", Answer::Run),
    ("once", Answer::Once),
    ("no", Answer::No),
];
const PERSON_WORD: &str = "person:";

impl From<Answer> for String {
    fn from(answer: Answer) -> Self {
        if let Answer::Person(mark) = answer {
            return format!("{PERSON_WORD}{}", hex::encode(mark));
        }
        let word = WORDS.iter().find(|(_, known)| *known == answer);
        word.map_or("no", |(word, _)| word).into()
    }
}

impl TryFrom<String> for Answer {
    type Error = &'static str;

    fn try_from(word: String) -> Result<Self, Self::Error> {
        let known = WORDS.iter().find(|(known, _)| *known == word);
        let known = known.map(|(_, answer)| *answer);
        known
            .or_else(|| Self::person(word.strip_prefix(PERSON_WORD)?))
            .ok_or(NOT_OFFERED)
    }
}

/// Before the request and the mark of the contact, in an Inbox action.
pub(in crate::api::gateway) const CHOOSE_ACTION: &str = "capability-person-request:";

/// What an answer is called in an Inbox action.
const ACTIONS: [(&str, Answer); 4] = [
    ("capability-approve-request:", Answer::Run),
    ("capability-deny-request:", Answer::No),
    ("capability-always-request:", Answer::Always),
    ("capability-once-request:", Answer::Once),
];

const NOT_OFFERED: &str = say!("server.this_answer_does_not_fit_this_request_open");
const KEPT_FOR_LATER: &str = say!("server.saved_the_app_can_use_it_when_it_asks_again");
const ANSWER_IN_INBOX: &str = say!("server.you_signed_in_with_a_wallet_answer_this_in");

impl Answer {
    fn person(mark: &str) -> Option<Self> {
        let mark = hex::decode(mark).ok()?;
        Some(Self::Person(mark.try_into().ok()?))
    }

    pub(super) fn of_action(action_id: &str) -> Option<(&str, Answer)> {
        if let Some(rest) = action_id.strip_prefix(CHOOSE_ACTION) {
            let (request, mark) = rest.rsplit_once(':')?;
            return Some((request, Self::person(mark)?));
        }
        ACTIONS
            .iter()
            .find_map(|(prefix, answer)| Some((action_id.strip_prefix(prefix)?, *answer)))
    }

    pub(super) fn action(self, request_id: &str) -> String {
        if let Answer::Person(mark) = self {
            return format!("{CHOOSE_ACTION}{request_id}:{}", hex::encode(mark));
        }
        let named = ACTIONS.iter().find(|(_, answer)| *answer == self);
        format!("{}{request_id}", named.map_or("", |(prefix, _)| prefix))
    }

    pub(super) fn is_yes(self) -> bool {
        self != Answer::No
    }

    /// How long the Runtime gives the right for this run of the app.
    fn duration(self) -> &'static str {
        match self {
            Answer::Once | Answer::Person(_) => "once",
            _ => "session",
        }
    }

    fn label(self, file: bool) -> &'static str {
        match self {
            Answer::Always if file => say!("server.always_for_this_file"),
            Answer::Always => say!("server.always_for_this_folder"),
            Answer::Run => say!("system.until_the_app_ends"),
            Answer::Once => say!("server.only_this_time"),
            // Their name stands there, see [`Choice`].
            Answer::Person(_) => "",
            Answer::No => say!("library.no"),
        }
    }
}

/// The request as the list of kept answers knows it, when the app runs for the
/// person who answers.
struct Keepable {
    dir: PathBuf,
    person: String,
}

impl Keepable {
    fn of(
        data_dir: &std::path::Path,
        context: &HomeLaunchTokenContext,
        ask: &RuntimeCapabilityPendingRequest,
    ) -> Option<Self> {
        // Home's own question about old files is asked once, and about them only.
        if ask.asking.place == crate::old_app_files::PLACE {
            return None;
        }
        let theirs = folder_of(data_dir, context)?;
        (ask.agent_id.is_empty() && ask.asking.folder == theirs).then(|| Self {
            dir: crate::runtime::shared_home_bundle_and_trust_dir(data_dir),
            person: context.principal_id().to_owned(),
        })
    }

    fn ask<'a>(&'a self, ask: &'a RuntimeCapabilityPendingRequest) -> app_answers::Ask<'a> {
        app_answers::Ask {
            dir: &self.dir,
            person: &self.person,
            publisher_did: &ask.asking.publisher_did,
            app_name: &ask.asking.app,
            resource: &ask.resource,
            action: &ask.action,
        }
    }
}

fn right<'a>(ask: &'a RuntimeCapabilityPendingRequest, folder: &'a str) -> Right<'a> {
    Right {
        resource: &ask.resource,
        action: &ask.action,
        own_place: &ask.asking.place,
        folder,
    }
}

/// One answer as it stands in a button.
struct Choice {
    answer: Answer,
    label: String,
}

/// Whom an app can be given, when it asks whom the person means.
pub(super) enum People {
    /// The app asks for something else.
    NotAsked,
    /// Home cannot say now who the contacts are.
    Unknown,
    Known(Vec<(String, String)>),
}

impl People {
    /// The contacts of this person, when one of `asks` is about them.
    pub(super) async fn of(
        data_dir: &std::path::Path,
        context: &HomeLaunchTokenContext,
        asks: &[RuntimeCapabilityPendingRequest],
    ) -> Self {
        if !asks.iter().any(|ask| ask.resource == MESSAGING_CHOOSE) {
            return Self::NotAsked;
        }
        #[cfg(unix)]
        {
            use super::super::super::home_door;
            let known = home_door::contacts(data_dir, context.principal_id()).await;
            known.map_or(Self::Unknown, |known| {
                Self::Known(known.into_iter().map(|it| (it.did, it.name)).collect())
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (data_dir, context);
            Self::Unknown
        }
    }

    fn known(&self) -> &[(String, String)] {
        match self {
            Self::Known(known) => known,
            Self::NotAsked | Self::Unknown => &[],
        }
    }

    fn marked(&self, request_id: &str, wanted: ContactMark) -> Option<String> {
        let mut known = self.known().iter();
        let found = known.find(|(did, _)| mark(request_id, did) == wanted)?;
        Some(found.0.clone())
    }
}

/// The answers to this request, as they stand in its buttons.
fn choices(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    ask: &RuntimeCapabilityPendingRequest,
    people: &People,
) -> Vec<Choice> {
    if ask.resource == MESSAGING_CHOOSE {
        let each = |(did, name): &(String, String)| Choice {
            answer: Answer::Person(mark(&ask.request_id, did)),
            label: name.clone(),
        };
        let nobody = Choice {
            answer: Answer::No,
            label: say!("server.nobody").into(),
        };
        return people.known().iter().map(each).chain([nobody]).collect();
    }
    let file = !ask.resource.ends_with("/*");
    let offered = offered(data_dir, context, ask).into_iter();
    let choice = |answer: Answer| Choice {
        answer,
        label: answer.label(file).into(),
    };
    offered.map(choice).collect()
}

/// The answers that this person can give, the first one being the wide one.
/// "Always" is there only for one folder or file, and only when the owner of
/// this Home chose that answers last.
fn offered(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    ask: &RuntimeCapabilityPendingRequest,
) -> Vec<Answer> {
    let keepable = Keepable::of(data_dir, context, ask);
    if keepable.is_some_and(|it| app_answers::can_keep(&it.ask(ask))) {
        return vec![Answer::Always, Answer::Once, Answer::No];
    }
    let folder = folder_of(data_dir, context).unwrap_or_default();
    let about_files = question("", &right(ask, &folder)).is_some() && ask.asking.place.is_empty();
    match about_files {
        true => vec![Answer::Run, Answer::Once, Answer::No],
        false => vec![Answer::Run, Answer::No],
    }
}

/// The answers for the cards in Inbox that have others than yes and no, by the
/// card's name: those that can hold for longer than one run, and the contacts
/// that the person can choose from.
pub(super) fn more_answers(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    asks: &[RuntimeCapabilityPendingRequest],
    people: &People,
) -> Vec<(String, Vec<HomeNotificationAnswerSummary>)> {
    let of_ask = |ask: &RuntimeCapabilityPendingRequest| {
        let choices = choices(data_dir, context, ask, people);
        let named = |choice: Choice| HomeNotificationAnswerSummary {
            action_id: choice.answer.action(&ask.request_id),
            label: choice.label,
        };
        let card = format!("capability-request:{}", ask.request_id);
        let lasts = choices.iter().any(|choice| choice.answer == Answer::Always);
        (lasts || ask.resource == MESSAGING_CHOOSE)
            .then(|| (card, choices.into_iter().map(named).collect()))
    };
    asks.iter().filter_map(of_ask).collect()
}

/// The person answers one open request of an app.
pub(super) async fn answer_app(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    request_id: &str,
    answer: Answer,
) -> anyhow::Result<String> {
    // Sheet and Inbox can both hold this request: the second press finds it closed.
    let _press = app_answers::ONE_PRESS.lock().await;
    // No right is taken back in System meanwhile.
    #[cfg(unix)]
    let _one = grant_answer_gate().lock().await;
    // The card is taken before the answer: once the child has it, the request
    // is no longer open. An approval counts here first, because the app can use
    // it at once.
    #[cfg(unix)]
    let card = card_to_answer(data_dir, context.principal_id(), request_id).await?;
    let ask = open_ask(data_dir, request_id).await?;
    let people = People::of(data_dir, context, std::slice::from_ref(&ask)).await;
    let chosen = match answer {
        Answer::Person(mark) => people.marked(request_id, mark),
        _ => None,
    };
    let fits = match ask.resource == MESSAGING_CHOOSE {
        // Only one contact, or nobody, is an answer to that.
        true => chosen.is_some() || answer == Answer::No,
        false => {
            let usual = matches!(answer, Answer::Run | Answer::No);
            usual || offered(data_dir, context, &ask).contains(&answer)
        }
    };
    anyhow::ensure!(fits, NOT_OFFERED);
    let keepable = Keepable::of(data_dir, context, &ask);
    let saved = match (answer, &keepable) {
        // Saved first. A yes that cannot be kept is not given.
        (Answer::Always, Some(it)) => Some(app_answers::keep(&it.ask(&ask), true, now_ts())?),
        _ => None,
    };
    // Whom the person chose is there before the app hears that they did.
    #[cfg(unix)]
    if ask.resource == MESSAGING_CHOOSE {
        super::super::super::home_door::choose(data_dir, &ask.session_id, chosen);
    }
    #[cfg(unix)]
    let given = card
        .filter(|_| answer.is_yes() && ask.resource != MESSAGING_CHOOSE)
        .inspect(|given| super::super::super::home_door::allow(data_dir, given));
    let answered = match answer {
        Answer::No => deny_runtime_capability_request(data_dir, request_id).await,
        _ => approve_for(data_dir, request_id, answer.duration()).await,
    };
    // The grant can be there although its answer is lost. Then it is ended
    // here, or it stays in System until somebody ends it.
    #[cfg(unix)]
    if let (Err(error), Some(given)) = (&answered, &given) {
        super::super::super::home_door::doubt(data_dir, given);
        let grant = [request_id.to_string()];
        let ended = withdraw_app_grants(data_dir, &grant).await;
        if ended.is_ok_and(|ended| ended || plane_refused(error)) {
            super::super::super::home_door::confirm_gone(data_dir, &grant);
        }
    }
    match (saved, &answered, &keepable) {
        (Some(saved), Err(_), Some(it)) => {
            let open = open_asks(data_dir).await;
            if open.is_ok_and(|open| open.iter().all(|one| one.request_id != request_id)) {
                // The app stopped waiting. The answer is there for the next time.
                return Ok(KEPT_FOR_LATER.into());
            }
            // The question stays, and the person can still answer it otherwise.
            if let Err(error) = app_answers::put_back(&it.dir, saved, now_ts()) {
                tracing::warn!(%error, "a yes that did not reach the app is still kept");
            }
        }
        (None, Ok(_), Some(it)) if !answer.is_yes() && app_answers::can_keep(&it.ask(&ask)) => {
            if let Err(error) = app_answers::keep(&it.ask(&ask), false, now_ts()) {
                tracing::warn!(%error, "a no to an app was not kept");
            }
        }
        _ => {}
    }
    answered
}

async fn open_asks(
    data_dir: &std::path::Path,
) -> anyhow::Result<Vec<RuntimeCapabilityPendingRequest>> {
    let coords = load_live_runtime_coords(data_dir)
        .await
        .ok_or_else(|| anyhow::anyhow!("local runtime is not running"))?;
    read_pending(&coords).await
}

async fn open_ask(
    data_dir: &std::path::Path,
    request_id: &str,
) -> anyhow::Result<RuntimeCapabilityPendingRequest> {
    let open = open_asks(data_dir).await?;
    open.into_iter()
        .find(|ask| ask.request_id == request_id)
        .ok_or_else(|| anyhow::anyhow!(say!("server.this_request_is_no_longer_open")))
}

#[derive(Serialize)]
struct ChoiceSummary {
    answer: Answer,
    label: String,
}

#[derive(Serialize)]
struct QuestionSummary {
    id: String,
    app: String,
    /// The key of the app's publisher, as Inbox and Marketplace show it.
    #[serde(skip_serializing_if = "Option::is_none")]
    maker: Option<String>,
    title: Vec<Part>,
    note: String,
    /// The request by its address, for somebody who wants to read it.
    exactly: String,
    /// Empty when the person has to answer in Inbox.
    answers: Vec<ChoiceSummary>,
}

#[derive(Deserialize)]
pub(in crate::api::gateway) struct AppQuestionQuery {
    #[serde(default)]
    app: String,
}

fn signed_in_with_wallet(context: &HomeLaunchTokenContext) -> bool {
    let proof = context.proof_binding_id();
    proof.is_some_and(|id| id.starts_with("proof:signin-wallet:"))
}

/// The person that Home's page speaks for, as for the app's screen.
fn looker(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<HomeLaunchTokenContext, Box<Response>> {
    let launch = gateway_home_token::require_frame_launch(&state.data_dir, headers);
    let (context, _) = launch.map_err(|error| Box::new(home_error_response(error)))?;
    match gateway_home_system::home_frame_binding_refusal(&state.data_dir, &context) {
        Some(reason) => Err(Box::new((StatusCode::FORBIDDEN, reason).into_response())),
        None => Ok(context),
    }
}

/// GET /api/apps/home/frame/question: what the app on screen waits for, when
/// this person can answer it. The oldest request comes first.
pub(in crate::api::gateway) async fn home_app_question(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<AppQuestionQuery>,
) -> Response {
    let context = match looker(&state, &headers) {
        Ok(context) => context,
        Err(refusal) => return *refusal,
    };
    let data_dir = &state.data_dir;
    // Asked when Home's news say so, and every two seconds while they are not
    // heard, so without another look whether the Runtime is well. The answer is
    // given only after that look.
    let mut open = match gateway_home_system::frame_coords(data_dir) {
        Some(coords) if !query.app.is_empty() && query.app.len() <= 128 => {
            match read_pending(&coords).await {
                Ok(open) => open,
                // Not "no question": the page keeps the one it shows.
                Err(error) => {
                    tracing::debug!(%error, "the questions of the open apps were not read");
                    let why = say!("server.home_did_not_answer_try_again");
                    return (StatusCode::SERVICE_UNAVAILABLE, why).into_response();
                }
            }
        }
        _ => Vec::new(),
    };
    open.sort_by_key(|ask| ask.requested_at);
    let folder = folder_of(data_dir, &context).unwrap_or_default();
    let admin = ensure_admin_context(data_dir, &context).is_ok();
    let people = People::of(data_dir, &context, &open).await;
    let asked = open.into_iter().find_map(|ask| {
        let shown = ask.session_id == query.app || ask.asking.app == query.app;
        let theirs = !folder.is_empty() && ask.asking.folder == folder;
        let mine = (!folder.is_empty()).then_some(folder.as_str());
        if !shown || !theirs || !may_answer(&ask, context.principal_did(), mine, admin) {
            return None;
        }
        // Inbox decides here, too, whether this person sees the request.
        let body = capability_request_body(data_dir, context.principal_id(), &ask)?;
        Some(summary(data_dir, &context, &folder, (ask, body), &people))
    });
    (
        [(CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "question": asked })),
    )
        .into_response()
}

/// The questions that [`home_app_question`] can show this person now. `open` is
/// what Inbox read; without it they are read as that page reads them. The
/// session may have got its identity after Home's news began, so the identity
/// it has now counts.
pub(super) async fn waiting_questions(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    folder: &str,
    admin: bool,
    open: Option<&[RuntimeCapabilityPendingRequest]>,
) -> Vec<String> {
    if folder.is_empty() {
        return Vec::new();
    }
    let read;
    let open = match open {
        Some(open) => open,
        None => {
            let Some(coords) = gateway_home_system::frame_coords(data_dir) else {
                return Vec::new();
            };
            read = read_pending(&coords).await.unwrap_or_default();
            &read
        }
    };
    let mut theirs = open
        .iter()
        .filter(|ask| ask.asking.folder == folder)
        .peekable();
    if theirs.peek().is_none() {
        return Vec::new();
    }
    let now = match context.proof_binding_id() {
        Some(_) => crate::auth::load_active_session_grant(
            &home_launch_auth_data_dir(data_dir),
            context.session_id(),
            now_ts(),
        )
        .map_or_else(
            |_| context.principal_did().map(ToString::to_string),
            |grant| grant.principal_did,
        ),
        None => context.principal_did().map(ToString::to_string),
    };
    let mut waiting: Vec<String> = theirs
        .filter(|ask| may_answer(ask, now.as_deref(), Some(folder), admin))
        .filter(|ask| capability_request_body(data_dir, context.principal_id(), ask).is_some())
        .map(|ask| {
            format!(
                "question:{}:{}:{}",
                ask.request_id, ask.session_id, ask.asking.app
            )
        })
        .collect();
    waiting.sort();
    waiting
}

fn summary(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
    folder: &str,
    (ask, body): (RuntimeCapabilityPendingRequest, String),
    people: &People,
) -> QuestionSummary {
    let (title, mut note) = question(&ask.asking.app, &right(&ask, folder))
        .map(|(title, note)| (title, note.to_owned()))
        .unwrap_or_else(|| {
            (
                vec![Part::Words(say!("server.an_app_asks_you").into())],
                body,
            )
        });
    match people {
        People::Known(known) if known.is_empty() && ask.resource == MESSAGING_CHOOSE => {
            note = say!("server.you_have_no_contacts_yet_add_one_in_people").into();
        }
        People::Unknown if ask.resource == MESSAGING_CHOOSE => {
            note = say!("server.home_cannot_read_your_contacts_now").into();
        }
        _ => {}
    }
    if ask.stands {
        note = format!("{note} {}", gateway_inbox::WENT_ON);
    }
    let answers = match signed_in_with_wallet(context) {
        true => Vec::new(),
        false => choices(data_dir, context, &ask, people)
            .into_iter()
            .map(|Choice { answer, label }| ChoiceSummary { answer, label })
            .collect(),
    };
    let maker = crate::crypto::decode_did_key(&ask.asking.publisher_did).ok();
    QuestionSummary {
        maker: maker.map(|key| crate::publisher_key::fingerprint(&key)),
        title,
        note,
        exactly: format!("{} {}", ask.action, ask.resource),
        answers,
        id: ask.request_id,
        app: ask.asking.app,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct AppAnswerRequest {
    id: String,
    answer: Answer,
}

/// POST /api/apps/home/frame/answer: the person's press in Home's own sheet.
pub(in crate::api::gateway) async fn home_app_answer(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<AppAnswerRequest>,
) -> Response {
    let context = match looker(&state, &headers) {
        Ok(context) => context,
        Err(refusal) => return *refusal,
    };
    let answered = async {
        let yes = request.answer.is_yes();
        anyhow::ensure!(!(yes && signed_in_with_wallet(&context)), ANSWER_IN_INBOX);
        ensure_may_answer(&state.data_dir, &context, &request.id).await?;
        answer_app(&state.data_dir, &context, &request.id, request.answer).await
    };
    match answered.await {
        Ok(message) => Json(serde_json::json!({ "message": message })).into_response(),
        Err(error) => inbox_error_response(error),
    }
}

#[derive(Deserialize)]
pub(in crate::api::gateway) struct ChooserPictureQuery {
    uri: String,
}

/// GET /api/apps/home/frame/picture: one of the person's pictures, small in
/// Home's own window for choosing a file. The app that waits hears nothing.
pub(in crate::api::gateway) async fn home_chooser_picture(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<ChooserPictureQuery>,
) -> Response {
    let context = match looker(&state, &headers) {
        Ok(context) => context,
        Err(refusal) => return *refusal,
    };
    let (data_dir, person) = (state.data_dir.clone(), context.principal_id().to_owned());
    let read = tokio::task::spawn_blocking(move || {
        crate::library::file_picker_picture(&data_dir, &person, &query.uri)
    });
    match read.await {
        Ok(Ok(Some((kind, bytes)))) => (
            [
                (CONTENT_TYPE, kind),
                (CACHE_CONTROL, "no-store"),
                (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    axum::http::header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; sandbox",
                ),
            ],
            bytes,
        )
            .into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The answers of the page and of Inbox come back as the same answer. One
    /// that names nobody, or somebody in another question, is none.
    #[test]
    fn an_answer_that_names_a_contact_holds_for_its_own_question() {
        let (ann, bob) = ("did:key:ann", "did:key:bob");
        let known = [(ann, "Ann"), (bob, "Bob")];
        let known = known.map(|(did, name)| (did.to_string(), name.to_string()));
        let people = People::Known(known.to_vec());
        let answer = Answer::Person(mark("q-1", bob));
        let word = String::from(answer);
        assert!(!word.contains("bob"), "{word}");
        assert_eq!(Answer::try_from(word), Ok(answer));
        let action = answer.action("q-1");
        assert_eq!(Answer::of_action(&action), Some(("q-1", answer)));
        assert!(super::super::needs_account_passkey(&action));
        assert_eq!(people.marked("q-1", mark("q-1", bob)).as_deref(), Some(bob));
        assert_eq!(people.marked("q-2", mark("q-1", bob)), None);
        assert_eq!(People::Unknown.marked("q-1", mark("q-1", bob)), None);
        for word in ["person:", "person:zz", "person:00", "perhaps", ""] {
            assert!(Answer::try_from(word.to_string()).is_err(), "{word}");
        }
        for (word, answer) in WORDS {
            assert_eq!(Answer::try_from(word.to_string()), Ok(answer));
            assert_eq!(String::from(answer), word);
        }
    }
}
