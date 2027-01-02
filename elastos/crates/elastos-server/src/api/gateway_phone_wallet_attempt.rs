//! The phone of one sign-in attempt. Home holds the talk itself, in memory only,
//! and Home's own page looks at it. The talk ends with its attempt.
use super::*;
use crate::auth::wallet_signin::{AttemptContext, Refused as No};
use base64::Engine as _;
use elastos_phone_wallet::Connection;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::io::Write;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as Frame;

const QUIET: i32 = 4;
const SCALE: i32 = 8;
/// Shorter than the time that Home's page waits for an answer.
const LOOKS_FOR: Duration = Duration::from_secs(8);
const WAITING_FRAMES: usize = 256;

/// A PNG of this text, or nothing when it cannot be drawn.
pub(super) fn png(text: &str) -> Option<Vec<u8>> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let modules = code.size();
    let side = (modules + 2 * QUIET) * SCALE;
    if side <= 0 {
        return None;
    }
    let side = side as u32;
    let mut raw = Vec::with_capacity(((side + 1) * side) as usize);
    for y in 0..side {
        raw.push(0);
        for x in 0..side {
            let mx = x as i32 / SCALE - QUIET;
            let my = y as i32 / SCALE - QUIET;
            let dark =
                mx >= 0 && my >= 0 && mx < modules && my < modules && code.get_module(mx, my);
            raw.push(if dark { 0 } else { 255 });
        }
    }
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
    zlib.write_all(&raw).ok()?;
    let idat = zlib.finish().ok()?;
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(side.to_be_bytes());
    ihdr.extend(side.to_be_bytes());
    ihdr.extend([8, 0, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(kind);
    out.extend(data);
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    out.extend(crc.sum().to_be_bytes());
}

/// What an attempt keeps of its phone.
#[derive(Default)]
pub(in crate::api::gateway::gateway_walletconnect) struct Kept {
    phone: Option<Arc<Phone>>,
    /// The words of the ceremony, and who signs them.
    words: Option<(String, u64, String)>,
}

impl Kept {
    pub(in crate::api::gateway::gateway_walletconnect) fn selected(
        &mut self,
        address: String,
        chain: u64,
        words: String,
    ) {
        self.words = Some((address, chain, words));
    }
}

struct Phone {
    talk: std::sync::Mutex<Option<Talking>>,
    news: watch::Sender<u64>,
}

struct Talking {
    talk: Talk,
    out: Option<mpsc::Sender<String>>,
    wanted: Option<(String, u64)>,
    chosen: Option<Account>,
    name: String,
    asked: Option<AskId>,
    signature: Option<String>,
    over: Option<Value>,
}

impl Talking {
    fn take(&mut self, step: Step) {
        for event in step.events {
            self.note(event);
        }
        let Some(out) = self.out.as_ref() else {
            return;
        };
        if !step
            .frames
            .into_iter()
            .all(|frame| out.try_send(frame).is_ok())
        {
            self.out = None;
            self.talk.line_closed();
        }
    }

    fn end_with(&mut self, code: Value) {
        if self.over.is_none() {
            self.over = Some(code);
            self.signature = None;
        }
    }

    fn note(&mut self, event: Event) {
        match event {
            Event::Connected(connection) => self.choose(connection),
            Event::NotConnected(Why::Declined) => self.end_with(json!(4001)),
            Event::NotConnected(Why::NothingAllowed) => self.end_with(json!("network")),
            Event::NotConnected(Why::TimeOver) => self.end_with(json!("expired")),
            Event::NotConnected(Why::Unusable) => self.end_with(json!("changed")),
            Event::Changed(connection) => {
                let stays = self.chosen.as_ref().is_some_and(|chosen| {
                    connection.accounts.iter().any(|account| {
                        account.can_sign
                            && account.chain == chosen.chain
                            && account.address.eq_ignore_ascii_case(&chosen.address)
                    })
                });
                if !stays {
                    self.end_with(json!("changed"));
                }
            }
            Event::AccountChosen(address) => {
                let same = self.chosen.as_ref().is_some_and(|chosen| {
                    address.is_some_and(|address| address.eq_ignore_ascii_case(&chosen.address))
                });
                if !same {
                    self.end_with(json!("changed"));
                }
            }
            Event::ChainChosen(chain) => {
                let same = self
                    .chosen
                    .as_ref()
                    .is_some_and(|chosen| chain == Some(chosen.chain));
                if !same {
                    self.end_with(json!("changed"));
                }
            }
            Event::Answer { id, answer, .. } if self.asked == Some(id) => match answer {
                Answer::Signature(signature) if signature.len() <= 16384 => {
                    if self.over.is_none() {
                        self.signature = Some(signature);
                    }
                }
                Answer::Declined => self.end_with(json!(4001)),
                Answer::Failed(code) => self.end_with(json!(code)),
                Answer::Unreadable => {}
                Answer::Signature(_) | Answer::Paid(_) => self.end_with(json!("invalid")),
            },
            Event::NoAnswer(id) if self.asked == Some(id) => self.end_with(json!("expired")),
            Event::Ended(_) => self.end_with(json!("disconnected")),
            Event::RelayRefused(Refused::Listening) => {
                self.out = None;
                self.talk.line_closed();
            }
            Event::RelayRefused(Refused::Sending(Some(id))) if self.asked == Some(id) => {
                self.end_with(json!("disconnected"));
            }
            _ => {}
        }
    }

    fn choose(&mut self, connection: Connection) {
        let usable = || {
            connection
                .accounts
                .iter()
                .filter(|account| account.can_sign)
        };
        let wanted = self.wanted.as_ref().and_then(|(address, chain)| {
            usable().find(|account| {
                account.chain == *chain && account.address.eq_ignore_ascii_case(address)
            })
        });
        self.chosen = wanted.or_else(|| usable().next()).cloned();
        self.name = connection
            .phone
            .chars()
            .filter(|ch| !ch.is_control())
            .take(80)
            .collect();
        if self.chosen.is_none() {
            self.end_with(json!("network"));
        }
    }

    fn view(&self, news: u64) -> Value {
        if let Some(code) = &self.over {
            return json!({"stage": "ended", "news": news, "code": code});
        }
        match (&self.chosen, self.talk.stage()) {
            (Some(chosen), Stage::Connected { .. }) => json!({
                "stage": "connected",
                "news": news,
                "address": chosen.address,
                "chain_id": chosen.chain,
                "name": self.name,
                "signature": self.signature,
            }),
            (_, Stage::CodeShown { .. } | Stage::Settling { .. }) => {
                json!({"stage": "code", "news": news})
            }
            _ => json!({"stage": "ended", "news": news, "code": "disconnected"}),
        }
    }
}

impl Phone {
    fn with<T>(&self, act: impl FnOnce(&mut Talking) -> T) -> Option<T> {
        let mut talk = self
            .talk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        talk.as_mut().map(act)
    }

    fn step(&self, step: impl FnOnce(&mut Talk) -> Step) -> Option<()> {
        let changed = self.with(|talking| {
            let step = step(&mut talking.talk);
            let changed = step
                .events
                .iter()
                .any(|event| !matches!(event, Event::Ignored(_)));
            talking.take(step);
            changed
        })?;
        if changed {
            self.news.send_modify(|news| *news += 1);
        }
        Some(())
    }

    fn view(&self) -> Value {
        self.step(|talk| talk.tick(now()));
        let news = *self.news.borrow();
        self.with(|talking| talking.view(news))
            .unwrap_or_else(|| json!({"stage": "ended", "news": news, "code": "disconnected"}))
    }

    fn wipe(&self) {
        *self
            .talk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.news.send_modify(|news| *news += 1);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    attempt_token: String,
    instance_id: String,
    operation: Operation,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    chain_id: Option<u64>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    after: Option<u64>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Operation {
    Connect,
    Look,
    Sign,
}

pub(super) async fn answer(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> Response {
    let result = act(&state, &headers, input).await;
    let mut response = match result {
        Ok(view) => Json(view).into_response(),
        Err(error) if error.is::<InternetOff>() => (
            StatusCode::FORBIDDEN,
            Json(json!({"error": error.to_string()})),
        )
            .into_response(),
        Err(error) if error.is::<Unavailable>() => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "wallet_transport_unavailable"})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "wallet_signin_refused"})),
        )
            .into_response(),
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Debug)]
struct Unavailable;
impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the phone of this sign-in cannot be reached")
    }
}
impl std::error::Error for Unavailable {}

/// Who asks for this attempt: its own credential and, for an attempt of a
/// signed-in person, the headers of their session.
struct Attempt {
    credential: HeaderMap,
    caller: Option<HeaderMap>,
    context: AttemptContext,
}

impl Attempt {
    async fn of(state: &GatewayState, headers: &HeaderMap, input: &Input) -> anyhow::Result<Self> {
        let mut credential = HeaderMap::new();
        credential.insert(
            "x-elastos-wallet-attempt",
            HeaderValue::from_str(&input.attempt_token)?,
        );
        credential.insert(
            "x-elastos-wallet-instance",
            HeaderValue::from_str(&input.instance_id)?,
        );
        let context = admit_attempt(state, &credential).await?;
        let caller = context.session_id.is_some().then(|| headers.clone());
        let attempt = Self {
            credential,
            caller,
            context,
        };
        attempt.same_session(state, &attempt.context)?;
        Ok(attempt)
    }

    fn same_session(&self, state: &GatewayState, context: &AttemptContext) -> anyhow::Result<()> {
        match (&context.session_id, &self.caller) {
            (None, None) => Ok(()),
            (Some(session), Some(caller)) => {
                anyhow::ensure!(
                    gateway_wallet_signin::session(state, caller)? == *session,
                    No
                );
                Ok(())
            }
            _ => Err(No.into()),
        }
    }

    /// Whether this attempt and the session it belongs to still stand.
    async fn stands(&self, state: &GatewayState) -> anyhow::Result<()> {
        let context = admit_attempt(state, &self.credential).await?;
        anyhow::ensure!(context.ceremony_id == self.context.ceremony_id, No);
        self.same_session(state, &context)
    }
}

async fn act(state: &GatewayState, headers: &HeaderMap, input: Input) -> anyhow::Result<Value> {
    let origin = gateway_wallet_signin::management_origin(state, headers)?;
    let attempt = Attempt::of(state, headers, &input).await?;
    match input.operation {
        Operation::Connect => {
            let wanted = input.address.zip(input.chain_id);
            connect(state, attempt, origin, wanted).await
        }
        Operation::Look => {
            let phone = phone_of(state, &attempt.context).await?;
            if let Some(after) = input.after {
                let mut news = phone.news.subscribe();
                let newer = news.wait_for(|news| *news != after);
                let _ = tokio::time::timeout(LOOKS_FOR, newer).await;
                attempt.stands(state).await?;
            }
            Ok(phone.view())
        }
        Operation::Sign => {
            let message = input.message.ok_or(No)?;
            sign(state, &attempt, &message).await
        }
    }
}

async fn phone_of(state: &GatewayState, context: &AttemptContext) -> anyhow::Result<Arc<Phone>> {
    let mut inner = state.walletconnect.inner.lock().await;
    let (kept, _) = attempts::kept(&mut inner, context)?;
    Ok(kept.phone.clone().ok_or(No)?)
}

async fn connect(
    state: &GatewayState,
    attempt: Attempt,
    origin: String,
    wanted: Option<(String, u64)>,
) -> anyhow::Result<Value> {
    let context = &attempt.context;
    verify_sdk(state).await.map_err(|_| Unavailable)?;
    let config = load_walletconnect_connector_config(&state.data_dir).map_err(|_| Unavailable)?;
    validate_walletconnect_connector_config(&config).map_err(|_| Unavailable)?;
    let card = HomeCard {
        name: "ElastOS Home".into(),
        description: say!("server.approve_requests_from_your_elastos_home").into(),
        url: origin,
    };
    let mut talk = Talk::new(chains())?;
    // The line is closed: the proposal waits for it.
    let (code, step) = talk.connect(&card, now())?;
    anyhow::ensure!(step.frames.is_empty(), Unavailable);
    let picture = png(code.as_str()).ok_or(Unavailable)?;
    let phone = Arc::new(Phone {
        talk: std::sync::Mutex::new(Some(Talking {
            talk,
            out: None,
            wanted,
            chosen: None,
            name: String::new(),
            asked: None,
            signature: None,
            over: None,
        })),
        news: watch::channel(0).0,
    });
    let id = gateway_home_token::uuid_like_token();
    let principal = attempts::actor(&context.ceremony_id);
    let (mut cancelled, completion, deadline) = {
        let mut inner = state.walletconnect.inner.lock().await;
        check_owner(state, Some(&inner), false).await?;
        let (kept, deadline) = attempts::kept(&mut inner, context)?;
        anyhow::ensure!(kept.phone.is_none(), No);
        inner.sockets.retain(|_, s| !*s.done.borrow());
        attempts::admit_socket(&inner, &context.ceremony_id, context.local)?;
        let (cancelled, completion) = take_socket_place(
            &mut inner,
            &id,
            principal.clone(),
            context.session_id.clone(),
        )?;
        attempts::kept(&mut inner, context)?.0.phone = Some(phone.clone());
        (cancelled, completion, deadline)
    };
    let (state, project) = (state.clone(), config.project_id);
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = cancelled.changed() => {}
            _ = tokio::time::sleep_until(deadline) => {}
            _ = keep_open(&state, &attempt, &phone, &principal, &project) => {}
        }
        phone.wipe();
        drop(completion);
        state.walletconnect.inner.lock().await.sockets.remove(&id);
    });
    let picture = base64::engine::general_purpose::STANDARD.encode(picture);
    Ok(json!({
        "stage": "code",
        "news": 0,
        "qr": format!("data:image/png;base64,{picture}"),
        "uri": code.as_str(),
    }))
}

async fn sign(state: &GatewayState, attempt: &Attempt, message: &str) -> anyhow::Result<Value> {
    let context = &attempt.context;
    let (phone, (address, chain, words)) = {
        let mut inner = state.walletconnect.inner.lock().await;
        let (kept, _) = attempts::kept(&mut inner, context)?;
        let phone = kept.phone.clone().ok_or(No)?;
        let words = kept.words.clone().ok_or(No)?;
        (phone, words)
    };
    anyhow::ensure!(words == message, No);
    // A line that broke off comes back by itself.
    let mut news = phone.news.subscribe();
    let open = || phone.with(|talking| talking.out.is_some() || talking.over.is_some());
    let back = async { while open() == Some(false) && news.changed().await.is_ok() {} };
    let _ = tokio::time::timeout(LOOKS_FOR, back).await;
    // The attempt or its session may have ended meanwhile.
    attempt.stands(state).await?;
    phone.step(|talk| talk.tick(now())).ok_or(No)?;
    phone
        .with(|talking| {
            anyhow::ensure!(talking.asked.is_none(), No);
            if talking.over.is_some() {
                return Ok(());
            }
            let chosen = talking.chosen.as_ref().ok_or(No)?;
            anyhow::ensure!(
                chosen.chain == chain && chosen.address.eq_ignore_ascii_case(&address),
                No
            );
            let ask = Ask {
                chain,
                address: chosen.address.clone(),
                what: What::Words(words.into_bytes()),
                seconds: 300,
            };
            let (id, step) = talking.talk.ask(&ask, now()).map_err(|_| Unavailable)?;
            talking.asked = Some(id);
            talking.take(step);
            if talking.out.is_none() {
                talking.end_with(json!("disconnected"));
            }
            Ok::<_, anyhow::Error>(())
        })
        .ok_or(No)??;
    Ok(phone.view())
}

async fn keep_open(
    state: &GatewayState,
    attempt: &Attempt,
    phone: &Phone,
    principal: &str,
    project: &str,
) {
    let mut pause = 1;
    loop {
        let Some(address) = phone.with(|talking| talking.talk.address(project, now()).ok()) else {
            return;
        };
        let Some(url) = address.and_then(|address| relay_url(&address, project).ok()) else {
            return;
        };
        if attempt.stands(state).await.is_err() {
            return;
        }
        let _ = carry(state, attempt, phone, principal, url).await;
        phone.with(|talking| {
            talking.out = None;
            talking.talk.line_closed();
        });
        if attempt.stands(state).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(pause)).await;
        pause = (pause * 2).min(16);
    }
}

async fn carry(
    state: &GatewayState,
    attempt: &Attempt,
    phone: &Phone,
    principal: &str,
    url: url::Url,
) -> anyhow::Result<()> {
    let (mut upstream, _reservation) = open_upstream(state, principal, url).await?;
    attempt.stands(state).await?;
    let (out, mut queue) = mpsc::channel(WAITING_FRAMES);
    phone
        .with(|talking| {
            talking.out = Some(out);
            let step = talking.talk.line_opened(now());
            talking.take(step);
        })
        .ok_or(No)?;
    phone.news.send_modify(|news| *news += 1);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    let mut pong = Instant::now();
    let in_time = Duration::from_secs(5);
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                check_liveness(pong.elapsed(), Duration::ZERO)?;
                attempt.stands(state).await?;
                tokio::time::timeout(in_time, upstream.send(Frame::Ping(Vec::new()))).await??;
                phone.step(|talk| talk.tick(now())).ok_or(No)?;
            }
            frame = queue.recv() => {
                let Some(frame) = frame else { return Ok(()) };
                attempt.stands(state).await?;
                tokio::time::timeout(in_time, upstream.send(Frame::Text(frame))).await??;
            }
            frame = upstream.next() => match frame.transpose()? {
                Some(Frame::Text(text)) => {
                    attempt.stands(state).await?;
                    phone.step(|talk| talk.receive(&text, now())).ok_or(No)?;
                }
                Some(Frame::Pong(_)) => pong = Instant::now(),
                Some(Frame::Ping(_)) => tokio::time::timeout(in_time, upstream.flush()).await??,
                Some(Frame::Close(_)) | None => return Ok(()),
                _ => anyhow::bail!("the relay service sent something else than text"),
            },
        }
    }
}
