//! One phone wallet for each person: pair, ask, hear the answer, end.
//! `elastos-phone-wallet` has the talk itself; here are its line, the place
//! where it is kept, and the one yes for each request.
//!
//! docs/WALLET_PROVIDER.md, "WalletConnect in Runtime", has the rules.
use super::*;
use elastos_phone_wallet::{
    Account, Answer, Ask, AskId, End, Event, HomeCard, Now, Refusal, Refused, Stage, Step, Talk,
    What, Why,
};
use std::collections::BTreeSet;

#[path = "gateway_phone_wallet_attempt.rs"]
pub(super) mod attempt;
#[path = "gateway_phone_wallet_kept.rs"]
mod kept;
#[path = "gateway_phone_wallet_line.rs"]
mod line;
#[cfg(unix)]
#[path = "gateway_phone_wallet_picture.rs"]
mod picture;
#[path = "gateway_phone_wallet_requests.rs"]
mod requests;
#[cfg(unix)]
#[path = "gateway_phone_wallet_service.rs"]
pub(in crate::api::gateway) mod service;

pub(super) use kept::forget_all;
pub(crate) use kept::protected_object;
use kept::Unreadable;
use requests::{Asked, Outcome};

/// Requests that wait for the phone, or whose answer waits for Wallet.
const MAX_ASKED: usize = 32;
/// What was told last. The oldest go first.
const MAX_NEWS: usize = 16;
/// Signed-in windows of one person that this Home remembers.
const MAX_WINDOWS: usize = 8;
/// A connection that nobody looks at and that waits for nothing has no line.
const QUIET: Duration = Duration::from_secs(300);
/// How long a request waits for a line that is just being opened.
const FOR_THE_LINE: Duration = Duration::from_secs(20);

/// The place of one person. Whoever ends what goes on there does not wait for
/// Wallet or for the relay service: a turn that holds it stops at once.
#[derive(Default)]
struct Place {
    held: Mutex<Option<Held>>,
    stop: watch::Sender<()>,
}

impl Place {
    async fn lock(&self) -> tokio::sync::MutexGuard<'_, Option<Held>> {
        self.held.lock().await
    }
    async fn wipe(&self) {
        self.stop.send_replace(());
        *self.lock().await = None;
    }
}

type Slot = Arc<Place>;

/// One place for each person. It is filled only while a line task runs, or
/// inside one request: a lock of Home leaves no key in the memory.
#[derive(Default)]
pub(super) struct Phones(std::sync::Mutex<BTreeMap<String, Slot>>);

impl Phones {
    fn slot(&self, principal: &str) -> Slot {
        let mut slots = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slots.retain(|_, slot| Arc::strong_count(slot) > 1);
        slots.entry(principal.to_owned()).or_default().clone()
    }
    /// Stops what goes on for this person, or for everybody, and wipes it. After
    /// this nobody writes with what was there before.
    pub(super) async fn wipe(&self, principal: Option<&str>) {
        let places: Vec<Slot> = {
            let slots = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let theirs = slots
                .iter()
                .filter(|(one, _)| principal.is_none_or(|principal| principal == one.as_str()));
            theirs.map(|(_, place)| place.clone()).collect()
        };
        for place in places {
            place.wipe().await;
        }
    }
}

/// No key of a phone wallet is in the memory of this Home.
#[cfg(unix)]
#[cfg(test)]
pub(in crate::api::gateway) async fn forgotten_for_test(state: &GatewayState) -> bool {
    let slots: Vec<Slot> = {
        let slots = state.walletconnect.phones.0.lock().unwrap();
        slots.values().cloned().collect()
    };
    for slot in slots {
        if slot.lock().await.is_some() {
            return false;
        }
    }
    true
}

/// The process of this Home ends in the middle of what it does. Nothing of it
/// gets the place of this person again, as in a process that is gone.
#[cfg(unix)]
#[cfg(test)]
pub(in crate::api::gateway) async fn process_ends_for_test(state: &GatewayState, principal: &str) {
    let place = state.walletconnect.phones.slot(principal);
    let mut turn = std::pin::pin!(place.lock());
    // It stands in the line before a stopped turn can come back to it.
    let held = tokio::select! {
        biased;
        held = &mut turn => Some(held),
        () = std::future::ready(()) => None,
    };
    place.stop.send_replace(());
    let mut held = match held {
        Some(held) => held,
        None => turn.await,
    };
    *held = None;
    std::mem::forget(held);
    let sockets = state.walletconnect.inner.lock().await;
    let lines = sockets.sockets.values();
    let mut ended: Vec<_> = lines
        .map(|line| {
            line.cancel.send_replace(true);
            line.done.clone()
        })
        .collect();
    drop(sockets);
    for done in &mut ended {
        let _ = done.wait_for(|done| *done).await;
    }
}

/// What the person hears about. The number counts up, so that a page shows
/// nothing twice and nothing old as new.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct News {
    number: u64,
    what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    /// Of a payment that the phone sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transaction_hash: Option<String>,
}

struct Held {
    /// Not the number of a person or a connection: only which filling this is.
    run: u64,
    root: crate::auth::ResolvedPrincipalRoot,
    consent: String,
    talk: Talk,
    asked: Vec<Asked>,
    news: Vec<News>,
    /// The session of each signed-in window that asked. The last to look is last.
    windows: Vec<(String, HeaderMap)>,
    seen: Instant,
    /// The bytes on the disk are these.
    on_disk: Option<[u8; 32]>,
    /// The disk refused. Nothing of this may go out any more.
    lost: bool,
    line: Option<line::Line>,
    /// The picture of the code that a screen of Home asked for.
    #[cfg(unix)]
    picture: Option<picture::Shown>,
}

fn now() -> Now {
    Now {
        unix: now_ts(),
        steady: std::time::Instant::now(),
    }
}

/// The networks that Home can use.
fn chains() -> Vec<u64> {
    wallet_connector_evm_chains()
        .iter()
        .filter_map(|chain| chain["chainId"].as_str()?.strip_prefix("0x"))
        .filter_map(|digits| u64::from_str_radix(digits, 16).ok())
        .collect()
}

/// What the phone shows: the same words as the capsule's, and the address under
/// which this window reached Home.
fn home_card(headers: &HeaderMap) -> anyhow::Result<HomeCard> {
    Ok(HomeCard {
        name: "ElastOS Home".into(),
        description: say!("server.approve_requests_from_your_elastos_home").into(),
        url: effective_gateway_origin(headers)?.origin().to_owned(),
    })
}

/// The person behind a window, looked at anew each time: signed in, Home open,
/// the internet allowed.
async fn owner(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<RuntimeWalletAuthority> {
    anyhow::ensure!(
        cfg!(unix),
        say!("server.walletconnect_does_not_work_in_home_on_this")
    );
    let authority = connector_launch_authority(&state.data_dir, headers)?;
    check_owner(state, None, false).await?;
    #[cfg(unix)]
    anyhow::ensure!(
        !crate::home_key_custody::apps_locked(&state.data_dir),
        say!("server.unlock_home_first")
    );
    Ok(authority)
}

impl Held {
    /// What was kept, or a new talk. Unreadable is an error and stays on the disk.
    fn open(state: &GatewayState, owner: &RuntimeWalletAuthority) -> anyhow::Result<Self> {
        // After Turn Off the old number stands there still.
        let consent = load(&state.data_dir)?
            .filter(|consent| consent.status == "granted")
            .ok_or(InternetOff("walletconnect_internet_off"))?
            .id;
        let root = owner.root().clone();
        let (talk, mut asked, news, on_disk) = match kept::load(&state.data_dir, &root, &consent)? {
            Some((talk, asked, news, digest)) => (talk, asked, news, digest),
            None => {
                let talk = Talk::new(chains())?;
                // Nothing happened yet, so there is nothing to write either.
                let digest = Sha256::digest(&*kept::bytes(&consent, &talk, &[], &[])?);
                (talk, Vec::new(), Vec::new(), digest.into())
            }
        };
        // Home stopped between the yes and the question: the phone never got it.
        for asked in &mut asked {
            if asked.question.is_none() && asked.outcome.is_none() {
                asked.outcome = Some(Outcome::NotAsked);
            }
        }
        Ok(Self {
            run: rand::random(),
            root,
            consent,
            talk,
            asked,
            news,
            windows: Vec::new(),
            seen: Instant::now(),
            on_disk: Some(on_disk),
            lost: false,
            line: None,
            #[cfg(unix)]
            picture: None,
        })
    }

    fn saw(&mut self, owner: &RuntimeWalletAuthority, headers: &HeaderMap) {
        let session = owner.verified_context().session_id().to_owned();
        self.windows.retain(|(known, _)| *known != session);
        if self.windows.len() >= MAX_WINDOWS {
            self.windows.remove(0);
        }
        self.windows.push((session, headers.clone()));
        self.seen = Instant::now();
    }

    /// A window of this person that may still act. The others are forgotten.
    async fn live_owner(&mut self, state: &GatewayState) -> Option<RuntimeWalletAuthority> {
        let mut found = None;
        for (session, headers) in std::mem::take(&mut self.windows) {
            if let Ok(authority) = owner(state, &headers).await {
                self.windows.push((session, headers));
                found.get_or_insert(authority);
            }
        }
        found
    }

    /// Keeps first, then sends: a receipt that goes out too early lets the relay
    /// service forget a message that Home can still lose. `false`: a frame did
    /// not go out, and the line is closed.
    fn take(&mut self, state: &GatewayState, step: Step) -> anyhow::Result<bool> {
        #[cfg(unix)]
        let before = picture::seen(self);
        for event in step.events {
            self.note(event);
        }
        #[cfg(unix)]
        picture::after(self, state, before);
        self.keep(state)?;
        let sent = step
            .frames
            .into_iter()
            .all(|frame| self.line.as_ref().is_some_and(|line| line.send(frame)));
        if !sent {
            self.close_line();
        }
        Ok(sent)
    }

    fn keep(&mut self, state: &GatewayState) -> anyhow::Result<()> {
        let waiting: BTreeSet<_> = (self.talk.waiting().iter()).map(|one| one.id.0).collect();
        // Without an answer, and nobody waits any more: the news said so.
        self.asked.retain(|asked| {
            asked.outcome.is_some() || asked.question.is_none_or(|id| waiting.contains(&id))
        });
        let kept =
            kept::bytes(&self.consent, &self.talk, &self.asked, &self.news).and_then(|bytes| {
                let digest: [u8; 32] = Sha256::digest(&*bytes).into();
                if self.on_disk != Some(digest) {
                    self.on_disk = None;
                    kept::write(&state.data_dir, &self.root, &bytes)?;
                    self.on_disk = Some(digest);
                }
                Ok(())
            });
        // From here the memory and the disk differ. The disk is right.
        self.lost |= kept.is_err();
        kept
    }

    fn close_line(&mut self) {
        self.talk.line_closed();
        if let Some(line) = &mut self.line {
            line.close();
        }
    }

    fn tell(&mut self, what: &str, request_id: Option<String>) {
        self.tell_paid(what, request_id, None);
    }

    fn tell_paid(&mut self, what: &str, request_id: Option<String>, hash: Option<String>) {
        let number = self.news.last().map_or(0, |last| last.number) + 1;
        if self.news.len() >= MAX_NEWS {
            self.news.remove(0);
        }
        self.news.push(News {
            number,
            what: what.to_owned(),
            request_id,
            transaction_hash: hash,
        });
    }

    fn request_of(&self, id: AskId) -> Option<String> {
        let asked = self
            .asked
            .iter()
            .find(|asked| asked.question == Some(id.0))?;
        asked.request_id().map(ToOwned::to_owned)
    }

    fn note(&mut self, event: Event) {
        match event {
            Event::Connected(_) => self.tell("connected", None),
            Event::NotConnected(why) => self.tell(
                match why {
                    Why::Declined => "connection_declined",
                    Why::NothingAllowed => "nothing_allowed",
                    Why::Unusable => "connection_failed",
                    Why::TimeOver => "code_expired",
                },
                None,
            ),
            Event::Answer { id, answer, .. } => {
                let outcome = match answer {
                    Answer::Signature(signature) => Outcome::Signed(signature),
                    Answer::Paid(hash) => Outcome::Paid(hash),
                    Answer::Declined => Outcome::Declined,
                    // Neither a no nor a yes. Whether money moved is not known.
                    Answer::Failed(_) | Answer::Unreadable => {
                        let asked = (self.asked.iter_mut())
                            .find(|asked| asked.question == Some(id.0) && !asked.unclear);
                        // Told once: a phone that repeats it must not push
                        // other news out.
                        if let Some(asked) = asked {
                            asked.unclear = true;
                            let request = self.request_of(id);
                            self.tell("answer_unclear", request);
                        }
                        return;
                    }
                };
                if let Some(asked) = self
                    .asked
                    .iter_mut()
                    .find(|asked| asked.question == Some(id.0))
                {
                    asked.outcome = Some(outcome);
                }
            }
            Event::NoAnswer(id) => {
                let request = self.request_of(id);
                self.tell("no_answer", request);
            }
            Event::Ended(end) => self.tell(
                match end {
                    End::ByHome => "disconnected",
                    End::ByPhone => "disconnected_by_phone",
                    End::TimeOver => "connection_expired",
                    End::TooManyMessages => "connection_failed",
                },
                None,
            ),
            // Home would hear nothing on this line.
            Event::RelayRefused(Refused::Listening) => self.close_line(),
            Event::RelayRefused(Refused::Sending(_))
            | Event::Changed(_)
            | Event::AccountChosen(_)
            | Event::ChainChosen(_)
            | Event::Ignored(_) => {}
        }
    }

    /// Whether a line has something to do.
    fn needs_line(&self) -> bool {
        !self.lost
            && (matches!(
                self.talk.stage(),
                Stage::CodeShown { .. } | Stage::Settling { .. }
            ) || self.talk.has_unsent()
                || !self.talk.waiting().is_empty()
                || self.seen.elapsed() < QUIET
                    && (self.talk.connection().is_some() || !self.asked.is_empty()))
    }

    fn view(&self) -> serde_json::Value {
        let account = |account: &Account| {
            json!({"chain_namespace": format!("eip155:{}", account.chain),
                "address": account.address, "can_sign": account.can_sign, "can_pay": account.can_pay})
        };
        let (stage, until) = match self.talk.stage() {
            Stage::None => ("none", None),
            Stage::CodeShown { until } => ("code", Some(until)),
            Stage::Settling { until } => ("settling", Some(until)),
            Stage::Connected { until } => ("connected", Some(until)),
        };
        let connection = self.talk.connection();
        json!({
            "schema": "elastos.wallet.phone/v1",
            "stage": stage,
            "until": until,
            "phone": connection.as_ref().map(|phone| &phone.phone),
            "accounts": connection.iter().flat_map(|phone| &phone.accounts).map(account).collect::<Vec<_>>(),
            "line": if self.talk.line_is_open() { "open" } else { "closed" },
            "asked": self.asked.iter().map(|asked| asked.view(&self.talk)).collect::<Vec<_>>(),
            "news": self.news,
        })
    }
}

/// What a window wants.
enum Act {
    Look,
    /// A new square code. An older one is void.
    Connect,
    End,
    /// The person proves that an address of the phone is theirs.
    Link {
        address: String,
        chain: u64,
    },
    /// The one yes for a request of Wallet, as it was shown.
    Ask {
        request_id: String,
        payload_hash: String,
    },
    /// A new square code, as a picture for one screen of Home.
    #[cfg(unix)]
    Show(picture::Window),
    /// The one yes for a request that Home showed, on the connection it was shown for.
    #[cfg(unix)]
    Reviewed(Box<requests::Reviewed>),
}

/// The person took the last address of the phone out of Wallet: a connection
/// that stands ends with it. A code on the screen is a newer wish and stays.
pub(in crate::api::gateway) async fn end_with_addresses(
    state: &GatewayState,
    owner: &RuntimeWalletAuthority,
) -> anyhow::Result<()> {
    let (state, owner) = (state.clone(), owner.clone());
    // A page that closes meanwhile does not keep the phone connected.
    let ended = tokio::spawn(async move {
        let phones = &state.walletconnect.phones;
        let place = phones.slot(owner.verified_context().principal_id());
        let mut slot = place.lock().await;
        if slot.as_ref().is_none_or(|held| held.lost) {
            *slot = Some(match Held::open(&state, &owner) {
                Err(error) if error.is::<Unreadable>() => {
                    return kept::forget(&state.data_dir, owner.root())
                }
                // Turn Off ended it already.
                Err(error) if error.is::<InternetOff>() => return Ok(()),
                opened => opened?,
            });
        }
        let held = slot.as_mut().expect("filled above");
        let mut ended = Ok(());
        if held.talk.connection().is_some() {
            let step = held.talk.end(now());
            ended = held.take(&state, step).map(|_| ());
        }
        if held.lost || held.line.is_none() {
            *slot = None;
        }
        ended
    });
    ended.await?
}

/// How one turn of a wish ended.
enum Turn {
    Done(serde_json::Value),
    /// It needs an open line, and that is just being opened.
    Wait(watch::Receiver<bool>),
}

/// A window that closes in the middle takes nothing back: what began is brought
/// to its end, or a yes would be used up without a question.
async fn act(state: &GatewayState, headers: &HeaderMap, wish: Act) -> Response {
    // Where Home draws WalletConnect, only Home's own service speaks for it.
    if sealed_walletconnect(&state.data_dir) {
        return private_response::<()>(Err(anyhow::anyhow!("WalletConnect has no page here")));
    }
    let (state, headers) = (state.clone(), headers.clone());
    let done = tokio::spawn(async move { do_act(&state, &headers, wish).await }).await;
    answer_of(done.map_err(anyhow::Error::from).and_then(|done| done))
}

async fn do_act(
    state: &GatewayState,
    headers: &HeaderMap,
    wish: Act,
) -> anyhow::Result<serde_json::Value> {
    let owner = owner(state, headers).await?;
    let place = state
        .walletconnect
        .phones
        .slot(owner.verified_context().principal_id());
    let deadline = Instant::now() + FOR_THE_LINE;
    loop {
        let mut stop = place.stop.subscribe();
        let mut slot = place.lock().await;
        // Wallet may take long. No key waits for it when Home locks, and nothing
        // is kept or sent after Turn Off. A question goes out in the last step of
        // a turn, so one that is stopped has not asked.
        let turn = tokio::select! {
            biased;
            _ = stop.changed() => None,
            _ = gateway_frontdoor::home_locked(&state.data_dir) => None,
            turn = take_turn(state, headers, &wish, &place, &mut slot) => Some(turn),
        };
        let Some(turn) = turn else {
            *slot = None;
            // The next turn says why, or goes on from what is kept.
            continue;
        };
        // Without a line task nobody would wipe it when Home locks.
        if (slot.as_ref()).is_some_and(|held| held.lost || held.line.is_none()) {
            *slot = None;
        }
        drop(slot);
        let mut opened = match turn? {
            Turn::Done(view) => return Ok(view),
            Turn::Wait(opened) => opened,
        };
        let open = tokio::time::timeout_at(deadline, opened.wait_for(|open| *open)).await;
        let open = open.map(|open| open.is_ok());
        if open == Ok(false) {
            // This line ended. The next turn starts another one.
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if open.is_err() || Instant::now() >= deadline {
            return Err(Refusal::LineClosed.into());
        }
    }
}

async fn take_turn(
    state: &GatewayState,
    headers: &HeaderMap,
    wish: &Act,
    place: &Slot,
    slot: &mut Option<Held>,
) -> anyhow::Result<Turn> {
    // Waiting for the place took time: Home may be locked by now.
    let owner = owner(state, headers).await?;
    let consent = load(&state.data_dir)?.map(|consent| consent.id);
    if (slot.as_ref()).is_some_and(|held| held.lost || Some(&held.consent) != consent.as_ref()) {
        *slot = None;
    }
    if slot.is_none() {
        let opened = match Held::open(state, &owner) {
            Err(error) if error.is::<Unreadable>() && matches!(wish, Act::End) => {
                kept::forget(&state.data_dir, owner.root())?;
                Held::open(state, &owner)
            }
            opened => opened,
        };
        *slot = Some(opened?);
    }
    let held = slot.as_mut().expect("filled above");
    held.saw(&owner, headers);
    let step = held.talk.tick(now());
    held.take(state, step)?;
    // A question goes out on an open line only.
    #[cfg(unix)]
    let reviewed = matches!(wish, Act::Reviewed(_));
    #[cfg(not(unix))]
    let reviewed = false;
    let asks = reviewed || matches!(wish, Act::Link { .. } | Act::Ask { .. });
    if asks && !held.talk.line_is_open() && held.talk.connection().is_some() {
        return Ok(Turn::Wait(
            line::start(state, &owner, place, held, true).await?,
        ));
    }
    let mut code = None;
    match wish {
        Act::Look => requests::settle(state, held).await?,
        Act::Connect => {
            // Without a line the code is of no use, and the older one stays.
            line::start(state, &owner, place, held, true).await?;
            let (made, step) = held.talk.connect(&home_card(headers)?, now())?;
            held.take(state, step)?;
            code = Some(made);
        }
        Act::End => {
            let step = held.talk.end(now());
            held.take(state, step)?;
        }
        Act::Link { address, chain } => {
            requests::link(state, headers, &owner, held, address, *chain).await?;
        }
        Act::Ask {
            request_id,
            payload_hash,
        } => requests::ask(state, &owner, held, request_id, payload_hash, None).await?,
        #[cfg(unix)]
        Act::Show(window) => picture::show(state, headers, &owner, place, held, window).await?,
        #[cfg(unix)]
        Act::Reviewed(shown) => {
            let (id, hash) = (&shown.request_id, &shown.payload_hash);
            requests::ask(state, &owner, held, id, hash, Some(shown)).await?;
        }
    }
    if held.needs_line() {
        let hurry = !matches!(wish, Act::Look);
        // What was wished is done and kept. The view says that the line is
        // closed, and the next look tries again.
        if let Err(error) = line::start(state, &owner, place, held, hurry).await {
            tracing::warn!("the WalletConnect phone has no line: {error:#}");
        }
    }
    let mut view = held.view();
    if let Some(code) = code {
        view["code"] = json!(code.as_str());
    }
    #[cfg(unix)]
    picture::tell(&mut view, held, matches!(wish, Act::Show(_)));
    Ok(Turn::Done(view))
}

/// The name of a refusal for the page.
fn code_of(error: &anyhow::Error) -> Option<&'static str> {
    match error {
        error if error.is::<Unreadable>() => Some("phone_unreadable"),
        error if error.is::<requests::NotAsked>() => Some("phone_not_asked"),
        error if error.is::<line::NoneFree>() => Some("phone_no_line_free"),
        error => error
            .downcast_ref::<Refusal>()
            .map(|refusal| match refusal {
                Refusal::LineClosed => "phone_line_closed",
                Refusal::NoConnection => "phone_not_connected",
                Refusal::AlreadyConnected => "phone_connected_already",
                Refusal::AddressNotAllowed => "phone_address_not_allowed",
                Refusal::KindNotAllowed => "phone_kind_not_allowed",
                Refusal::TooManyOpen => "phone_too_many_open",
                Refusal::SavedUnreadable => "phone_unreadable",
                Refusal::TooLarge | Refusal::BadInput(_) | Refusal::NoRandom => "phone_refused",
            }),
    }
}

/// Words for the person, and a name for the page.
fn answer_of(result: anyhow::Result<serde_json::Value>) -> Response {
    let code = result.as_ref().err().and_then(code_of);
    let result = result.map(|mut view| {
        if let Some(view) = view.as_object_mut() {
            view.remove("code_id");
        }
        view
    });
    let Some((code, error)) = code.zip(result.as_ref().err()) else {
        return private_response(result);
    };
    let body = Json(json!({"code": code, "message": error.to_string()}));
    let no_store = [(CACHE_CONTROL, "no-store")];
    (StatusCode::CONFLICT, no_store, body).into_response()
}

pub(in crate::api::gateway) fn routes() -> Router<GatewayState> {
    const PHONE: &str = "/api/apps/wallet-walletconnect/phone";
    Router::new()
        .route(
            "/api/apps/wallet-walletconnect/relay-admission",
            post(admission),
        )
        .route(PHONE, get(look).post(connect).delete(end))
        .route(&format!("{PHONE}/link"), post(link))
        .route(&format!("{PHONE}/requests/:request_id"), post(ask))
        .route(
            "/api/auth/wallet/signin/phone",
            post(attempt::answer).layer(DefaultBodyLimit::max(96 * 1024)),
        )
}

async fn look(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    act(&state, &headers, Act::Look).await
}

async fn connect(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    act(&state, &headers, Act::Connect).await
}

async fn end(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    act(&state, &headers, Act::End).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkInput {
    address: String,
    chain_id: u64,
}

async fn link(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<LinkInput>,
) -> Response {
    let wish = Act::Link {
        address: input.address,
        chain: input.chain_id,
    };
    act(&state, &headers, wish).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskInput {
    /// The hash of what the person saw.
    payload_hash: String,
}

async fn ask(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(input): Json<AskInput>,
) -> Response {
    let wish = Act::Ask {
        request_id,
        payload_hash: input.payload_hash,
    };
    act(&state, &headers, wish).await
}
