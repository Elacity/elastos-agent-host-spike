//! The square of a pairing code, as a PNG. The pairing text stays with Home.
use super::attempt::png;
use super::*;

pub(in crate::api::gateway) const PREFIX: &str = "walletconnect/";

/// One run of Home's WalletConnect screen.
#[derive(Clone)]
pub(super) struct Window {
    pub(super) launch: String,
    pub(super) context: HomeLaunchTokenContext,
}

impl Window {
    pub(super) fn is_open(&self, state: &GatewayState) -> bool {
        let person = self.context.principal_id();
        crate::api::home_door::opened_by(&state.data_dir, &self.launch, person)
    }

    fn same(&self, other: &Self) -> bool {
        self.launch == other.launch
            && self.context.principal_id() == other.context.principal_id()
            && self.context.session_id() == other.context.session_id()
    }
}

/// The run of the screen has ended.
#[derive(Debug)]
pub(super) struct Closed;
impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.this_question_has_ended_start_again_in_wallet"))
    }
}
impl std::error::Error for Closed {}

/// The picture of one code, for the window that asked for it.
pub(super) struct Shown {
    id: String,
    mark: String,
    window: Window,
    png: Vec<u8>,
}

impl Shown {
    fn name(&self) -> String {
        format!("{PREFIX}{}", self.id)
    }
}

pub(super) async fn show(
    state: &GatewayState,
    headers: &HeaderMap,
    owner: &RuntimeWalletAuthority,
    place: &Slot,
    held: &mut Held,
    window: &Window,
) -> anyhow::Result<()> {
    anyhow::ensure!(window.is_open(state), Closed);
    line::start(state, owner, place, held, true).await?;
    let (made, step) = held.talk.connect(&home_card(headers)?, now())?;
    held.take(state, step)?;
    let png = png(made.as_str()).ok_or(Refusal::TooLarge)?;
    let mark = held.talk.mark().ok_or(Refusal::NoConnection)?;
    held.picture = Some(Shown {
        id: gateway_home_token::uuid_like_token(),
        mark,
        window: window.clone(),
        png,
    });
    Ok(())
}

fn code_id(held: &Held) -> Option<String> {
    matches!(held.talk.stage(), Stage::CodeShown { .. })
        .then(|| held.talk.mark())
        .flatten()
}

/// After each step: a picture of a code that is gone goes too.
pub(super) fn seen(held: &Held) -> (Option<u64>, Option<String>, usize) {
    let answered = held.asked.iter().filter(|asked| asked.outcome.is_some());
    let news = held.news.last().map(|news| news.number);
    (news, held.talk.mark(), answered.count())
}

pub(super) fn after(
    held: &mut Held,
    state: &GatewayState,
    before: (Option<u64>, Option<String>, usize),
) {
    let current = code_id(held);
    let gone = held
        .picture
        .take_if(|shown| current.as_ref() != Some(&shown.mark))
        .is_some();
    if gone || seen(held) != before {
        service::changed(state, held.root.principal_id());
    }
}

pub(super) fn tell(view: &mut serde_json::Value, held: &Held, shown: bool) {
    view["code_id"] = json!(code_id(held));
    if shown {
        view["picture"] = json!(held.picture.as_ref().map(Shown::name));
    }
}

/// The bytes of the picture for the window that asked for it, while its code stands.
pub(super) async fn bytes(state: &GatewayState, window: &Window, name: &str) -> Option<Vec<u8>> {
    let id = name.strip_prefix(PREFIX)?;
    let place = state
        .walletconnect
        .phones
        .slot(window.context.principal_id());
    let mut slot = place.lock().await;
    let held = slot.as_mut().filter(|held| !held.lost)?;
    let step = held.talk.tick(now());
    held.take(state, step).ok()?;
    let shown = held.picture.as_ref()?;
    let theirs = shown.id == id && shown.window.same(window) && window.is_open(state);
    theirs.then(|| shown.png.clone())
}
