use super::*;

/// The questions that Home has put in front of a person. Home's own page gets
/// one by its number, straight from here, and brings the person's yes straight
/// back. The window of the app only carries the number.
mod open {
    use super::*;
    use std::time::Instant;

    const STANDS: Duration = Duration::from_secs(5 * 60);
    /// What became of a yes waits for the app much longer: the person can read
    /// what Home shows them, and without it the app would hear of a no.
    const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
    const AT_ONCE: usize = 8;
    /// So many ends wait for one person at most, over all their sign-ins.
    const ENDS: usize = 100;

    /// The Home, the person and the sign-in that a question belongs to.
    type Whose = (PathBuf, String, String);

    struct Open {
        whose: Whose,
        /// When it was asked, and once it has ended, when that was.
        since: Instant,
        question: Option<Question>,
        ended: Option<Result<Value, Refused>>,
    }

    fn all() -> std::sync::MutexGuard<'static, HashMap<String, Open>> {
        static OPEN: OnceLock<Mutex<HashMap<String, Open>>> = OnceLock::new();
        let all = OPEN.get_or_init(Default::default).lock();
        let mut all = all.unwrap_or_else(|error| error.into_inner());
        // Nobody said no to a question that ran out of time. Another wallet may
        // have the request by then, and only that wallet knows the end.
        let ran_out = |(number, open): (&String, &Open)| {
            let question = open.question.as_ref();
            let question = question.filter(|_| open.since.elapsed() >= STANDS)?;
            let theirs = question.wallet.is_some();
            Some((number.clone(), if theirs { nobody_knows() } else { gone() }))
        };
        let ran_out: Vec<_> = all.iter().filter_map(ran_out).collect();
        for (number, why) in ran_out {
            keep(&mut all, &number, Err(why));
        }
        all.retain(|_, open| open.question.is_some() || open.since.elapsed() < KEPT);
        all
    }

    /// Whose oldest end gave way to a newer one, and when that last happened.
    fn dropped() -> std::sync::MutexGuard<'static, HashMap<(PathBuf, String), Instant>> {
        static DROPPED: OnceLock<Mutex<HashMap<(PathBuf, String), Instant>>> = OnceLock::new();
        let dropped = DROPPED.get_or_init(Default::default).lock();
        let mut dropped = dropped.unwrap_or_else(|error| error.into_inner());
        dropped.retain(|_, at| at.elapsed() < KEPT);
        dropped
    }

    /// Keeps the end of a question for the app. Nobody may ever fetch it, so
    /// the person's oldest end gives way when there are too many.
    fn keep(all: &mut HashMap<String, Open>, number: &str, ended: Result<Value, Refused>) {
        let Some(open) = all.get_mut(number) else {
            return;
        };
        open.since = Instant::now();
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
            dropped().insert((home, person), Instant::now());
        }
    }

    fn said_no() -> Refused {
        Refused::new(Why::Denied, say!("server.you_said_no_nothing_was_changed"))
    }

    /// Records the end of a yes. One that stops midway, because Home's page
    /// went away, ends here too.
    struct Settling<'a> {
        number: &'a str,
        ended: Option<Result<Value, Refused>>,
    }

    impl Drop for Settling<'_> {
        fn drop(&mut self) {
            let ended = self.ended.take().unwrap_or_else(|| Err(nobody_knows()));
            keep(&mut all(), self.number, ended);
        }
    }

    fn whose(state: &GatewayState, context: &HomeLaunchTokenContext) -> Whose {
        let (person, session) = (context.principal_id(), context.session_id());
        (state.data_dir.clone(), person.into(), session.into())
    }

    fn gone() -> Refused {
        Refused::new(
            Why::NotFound,
            say!("server.this_question_has_ended_start_again_in_wallet"),
        )
    }

    /// Keeps the question. The answer is what the window of the app hands on:
    /// `passkey.wallet_question` names the question for Home's own page.
    pub(in crate::api) async fn put(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        operation: &str,
        params: Value,
    ) -> Result<Value, Refused> {
        let question = question(state, context, operation, params).await?;
        let number = gateway_home_token::uuid_like_token();
        let shown = json!({
            "title": question.title,
            "text": say!("server.home_shows_you_the_whole_of_it"),
            "yes": question.yes,
            "danger": question.danger,
            "passkey": {"wallet_question": number},
        });
        let whose = whose(state, context);
        let mut all = all();
        let open = |open: &&Open| open.whose == whose && open.ended.is_none();
        if all.values().filter(open).count() >= AT_ONCE {
            let text = say!("server.answer_the_questions_that_home_has_asked");
            return Err(Refused::new(Why::Unavailable, text));
        }
        let open = Open {
            whose,
            since: Instant::now(),
            question: Some(question),
            ended: None,
        };
        all.insert(number, open);
        Ok(shown)
    }

    /// What Home's own page draws, for the person whose question it is.
    pub(super) fn read(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        number: &str,
    ) -> Result<Value, Refused> {
        let all = all();
        let open = all
            .get(number)
            .filter(|open| open.whose == whose(state, context));
        let question = open
            .and_then(|open| open.question.as_ref())
            .ok_or_else(gone)?;
        Ok(json!({
            "title": question.title,
            "parts": question.parts,
            "yes": question.yes,
            "danger": question.danger,
            "asks_for_key": question.asks_for_key,
            "app_token": question.app_token,
            "passkey": question.passkey.as_ref().map(|step| {
                json!({"operation": step.operation, "request": step.request})
            }),
            "wallet": question.wallet.as_ref().map(|step| {
                json!({
                    "connector": step.connector,
                    "token": step.token,
                    "action": step.action,
                    "confirms": step.confirms,
                })
            }),
        }))
    }

    /// The person's yes. It is taken once, whatever becomes of it. The answer
    /// is for Home's page alone: a recovery key, or nothing. With a refusal comes
    /// whether Home looked and knows that no other wallet signed anything.
    pub(super) async fn yes(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        number: &str,
        proof: Proof,
    ) -> Result<Option<elastos_wallet_contract::WipingJson>, (Refused, bool)> {
        let question = {
            let mut all = all();
            let open = all
                .get_mut(number)
                .filter(|open| open.whose == whose(state, context));
            open.and_then(|open| open.question.take())
                .ok_or_else(|| (gone(), false))?
        };
        let theirs = matches!(question.act, Act::HandOver(_));
        let mut settling = Settling {
            number,
            ended: None,
        };
        let done = settle(state, context, question, proof).await;
        let (ended, shows) = match done {
            Ok(done) => (Ok(done.answer), Ok(done.shows)),
            Err(why) => {
                let unsigned = theirs && why.why != Why::Timeout;
                (Err(why.clone()), Err((why, unsigned)))
            }
        };
        settling.ended = Some(ended);
        shows
    }

    /// A no ends a question that still stands. It undoes no yes.
    pub(super) fn no(state: &GatewayState, context: &HomeLaunchTokenContext, number: &str) {
        let whose = whose(state, context);
        let mut all = all();
        let stands = |open: &Open| open.whose == whose && open.question.is_some();
        if all.get(number).is_some_and(stands) {
            keep(&mut all, number, Err(said_no()));
        }
    }

    #[cfg(test)]
    /// Take the yes without settling, so a test can read the in-flight end.
    pub(in crate::api) fn hold_yes_for_test(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        number: &str,
    ) -> Question {
        let mut all = all();
        let open = all
            .get_mut(number)
            .filter(|open| open.whose == whose(state, context));
        open.and_then(|open| open.question.take())
            .expect("question still open")
    }

    #[cfg(test)]
    /// Puts the question that much further back in time.
    pub(in crate::api) fn age_for_test(number: &str, by: Duration) {
        let mut all = all();
        let open = all.get_mut(number).expect("question still there");
        open.since = open.since.checked_sub(by).expect("the machine runs longer");
    }

    #[cfg(test)]
    pub(in crate::api) fn finish_yes_for_test(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        number: &str,
        ended: Result<Value, Refused>,
    ) {
        let mine = |open: &Open| open.whose == whose(state, context);
        assert!(all().get(number).is_some_and(mine));
        let ended = Some(ended);
        drop(Settling { number, ended });
    }

    /// What the app hears after the window brought the number back.
    pub(in crate::api) fn ended(
        state: &GatewayState,
        context: &HomeLaunchTokenContext,
        number: &str,
    ) -> Result<Value, Refused> {
        let mut all = all();
        let open = all
            .get(number)
            .filter(|open| open.whose == whose(state, context));
        // A yes is settling, or another wallet may have the request: the word of
        // Home's page got lost. A real no has ended the question before.
        let in_hand = |open: &Open| {
            let question = open.question.as_ref();
            open.ended.is_none() && question.is_none_or(|question| question.wallet.is_some())
        };
        if open.is_some_and(in_hand) {
            return Err(nobody_knows());
        }
        let missing = open.is_none();
        let mine = open.is_some_and(|open| open.ended.is_some());
        let ended = mine
            .then(|| all.remove(number))
            .flatten()
            .and_then(|open| open.ended);
        ended.unwrap_or_else(|| {
            // It may be the end of a yes that gave way to newer ones.
            let person = (state.data_dir.clone(), context.principal_id().into());
            if missing && dropped().contains_key(&person) {
                return Err(nobody_knows());
            }
            Err(said_no())
        })
    }
}

#[cfg(test)]
pub(in crate::api) use open::{age_for_test, finish_yes_for_test, hold_yes_for_test};
pub(in crate::api) use open::{ended, put};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct AboutQuestion {
    number: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::gateway) struct AnswerToQuestion {
    number: String,
    yes: bool,
    #[serde(default)]
    step_up_token: String,
    #[serde(default)]
    filled: Option<crate::api::auth_gateway::RecoveryJson>,
    #[serde(default)]
    not_signed: bool,
}

fn for_the_page(answer: Result<Value, Refused>) -> Response {
    looked_up_for_the_page(answer.map_err(|why| (why, false)))
}

/// `unsigned` in a refusal is Home's word that no other wallet signed anything.
/// Home's page says so to the person only with this word: a status alone can also
/// come from a Home that did not look.
fn looked_up_for_the_page(answer: Result<Value, (Refused, bool)>) -> Response {
    let (status, body) = match answer {
        Ok(body) => (StatusCode::OK, body),
        Err((why, unsigned)) => {
            let status = match why.why {
                Why::Denied => StatusCode::FORBIDDEN,
                Why::NotFound => StatusCode::NOT_FOUND,
                Why::Invalid => StatusCode::BAD_REQUEST,
                Why::Conflict => StatusCode::CONFLICT,
                Why::Unavailable | Why::Internal => StatusCode::SERVICE_UNAVAILABLE,
                Why::Timeout => StatusCode::GATEWAY_TIMEOUT,
            };
            let mut body = json!({"error": why.said});
            if unsigned {
                body["unsigned"] = json!(true);
            }
            (status, body)
        }
    };
    (status, [(CACHE_CONTROL, "private, no-store")], Json(body)).into_response()
}

/// Home's own page asks what to show. Only the page itself may: an app's frame
/// has another origin and no sign-in of Home.
pub(in crate::api::gateway) async fn home_wallet_question(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(about): Json<AboutQuestion>,
) -> Response {
    match require_home_token_context(&state.data_dir, &headers) {
        Ok(context) => for_the_page(
            phone::read(&state, &context, &about.number)
                .unwrap_or_else(|| open::read(&state, &context, &about.number)),
        ),
        Err(error) => home_error_response(error),
    }
}

pub(in crate::api::gateway) async fn home_wallet_answer(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(answer): Json<AnswerToQuestion>,
) -> Response {
    let context = match require_home_token_context(&state.data_dir, &headers) {
        Ok(context) => context,
        Err(error) => return home_error_response(error),
    };
    if !answer.yes {
        if !phone::no(&state, &context, &answer.number) {
            open::no(&state, &context, &answer.number);
        }
        return for_the_page(Ok(json!({})));
    }
    let filled = answer.filled.map(|filled| filled.into_value().into());
    let (step_up_token, not_signed) = (answer.step_up_token, answer.not_signed);
    let proof = Proof {
        step_up_token,
        filled,
        not_signed,
    };
    if let Some(done) = phone::yes(&state, &context, &answer.number, &proof.step_up_token).await {
        return for_the_page(done.map(|()| json!({"shows": null})));
    }
    looked_up_for_the_page(
        open::yes(&state, &context, &answer.number, proof)
            .await
            .map(|shows| json!({"shows": shows})),
    )
}
