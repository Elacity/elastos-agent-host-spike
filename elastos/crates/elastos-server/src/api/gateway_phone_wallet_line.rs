//! The line of one phone wallet: Home's own way to the relay service, open
//! while there is something to say or to hear.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::Message as Frame;

/// More than a talk ever gives out at once.
const WAITING_FRAMES: usize = 256;
const LONGEST_PAUSE: u64 = 32;

/// The end of a line that the talk holds. While it is there, a task runs that
/// wipes the talk when Home locks, when the window signs out or at Turn Off.
pub(super) struct Line {
    out: Option<mpsc::Sender<String>>,
    opened: watch::Sender<bool>,
    wake: Arc<Notify>,
}

impl Line {
    /// `false`: this frame surely does not go out.
    pub(super) fn send(&self, frame: String) -> bool {
        (self.out.as_ref()).is_some_and(|out| out.try_send(frame).is_ok())
    }
    pub(super) fn close(&mut self) {
        self.out = None;
        self.opened.send_replace(false);
    }
}

/// Both places of this person are taken.
#[derive(Debug)]
pub(super) struct NoneFree;
impl std::fmt::Display for NoneFree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.two_walletconnect_windows_are_open_already"))
    }
}
impl std::error::Error for NoneFree {}

/// Starts the line. One that only pauses is hurried up when the person wants
/// something; a page that merely looks changes no pause. Says when it is open.
pub(super) async fn start(
    state: &GatewayState,
    owner: &RuntimeWalletAuthority,
    place: &Slot,
    held: &mut Held,
    hurry: bool,
) -> anyhow::Result<watch::Receiver<bool>> {
    if let Some(line) = &held.line {
        if hurry {
            line.wake.notify_one();
        }
        return Ok(line.opened.subscribe());
    }
    let context = owner.verified_context();
    let id = gateway_home_token::uuid_like_token();
    let (mut cancelled, completion) = {
        let mut inner = state.walletconnect.inner.lock().await;
        check_owner(state, Some(&inner), false).await?;
        take_socket_place(
            &mut inner,
            &id,
            context.principal_id().to_owned(),
            Some(context.session_id().to_owned()),
        )
        .map_err(|_| NoneFree)?
    };
    let (opened, listening) = watch::channel(false);
    let wake = Arc::new(Notify::new());
    held.line = Some(Line {
        out: None,
        opened,
        wake: wake.clone(),
    });
    let (state, place, run) = (state.clone(), place.clone(), held.run);
    tokio::spawn(async move {
        let cut = tokio::select! {
            biased;
            _ = cancelled.changed() => true,
            _ = gateway_frontdoor::home_locked(&state.data_dir) => true,
            _ = keep_open(&state, &place, run, &wake) => false,
        };
        // The line is gone. Turn Off waits for this and holds the list below.
        drop(completion);
        if cut {
            place.stop.send_replace(());
        }
        let mut slot = place.lock().await;
        if slot.as_ref().is_some_and(|held| held.run == run) {
            #[cfg(unix)]
            if let Some(held) = slot.as_ref().filter(|held| held.picture.is_some()) {
                service::changed(&state, held.root.principal_id());
            }
            *slot = None;
        }
        drop(slot);
        state.walletconnect.inner.lock().await.sockets.remove(&id);
    });
    Ok(listening)
}

/// Opens it again after each break, with longer pauses while it does not work.
async fn keep_open(state: &GatewayState, place: &Slot, run: u64, wake: &Notify) {
    let mut pause = 1;
    loop {
        let began = Instant::now();
        let Some((principal, url)) = where_to(state, place, run).await else {
            return;
        };
        if let Err(error) = carry(state, place, run, &principal, url).await {
            // An error can hold the address with its pass. Only its kind is told.
            let closed = error.is::<tokio_tungstenite::tungstenite::Error>();
            tracing::debug!(closed, "the line of the WalletConnect phone broke");
        }
        {
            let mut slot = place.lock().await;
            let Some(held) = this(&mut slot, run) else {
                return;
            };
            held.close_line();
        }
        if began.elapsed() > Duration::from_secs(60) {
            pause = 1;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(pause)) => {}
            _ = wake.notified() => {}
        }
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

async fn settle(state: &GatewayState, held: &mut Held) -> anyhow::Result<()> {
    #[cfg(unix)]
    let before = picture::seen(held);
    requests::settle(state, held).await?;
    #[cfg(unix)]
    picture::after(held, state, before);
    Ok(())
}

fn this(slot: &mut Option<Held>, run: u64) -> Option<&mut Held> {
    slot.as_mut().filter(|held| held.run == run && !held.lost)
}

/// `None`: nobody may use the line any more, or it has nothing to do.
async fn where_to(state: &GatewayState, place: &Slot, run: u64) -> Option<(String, url::Url)> {
    let mut slot = place.lock().await;
    let held = this(&mut slot, run)?;
    let owner = held.live_owner(state).await?;
    if !held.needs_line() {
        return None;
    }
    let project = load_walletconnect_connector_config(&state.data_dir)
        .ok()?
        .project_id;
    let address = held.talk.address(&project, now()).ok()?;
    let principal = owner.verified_context().principal_id().to_owned();
    Some((principal, relay_url(&address, &project).ok()?))
}

/// One line, from its opening to its end.
async fn carry(
    state: &GatewayState,
    place: &Slot,
    run: u64,
    principal: &str,
    url: url::Url,
) -> anyhow::Result<()> {
    let (mut upstream, _reservation) = open_upstream(state, principal, url).await?;
    let (out, mut queue) = mpsc::channel(WAITING_FRAMES);
    {
        let mut slot = place.lock().await;
        let held = this(&mut slot, run).ok_or(Over)?;
        held.live_owner(state).await.ok_or(Over)?;
        let step = held.talk.line_opened(now());
        let line = held.line.as_mut().ok_or(Over)?;
        line.out = Some(out);
        line.opened.send_replace(true);
        held.take(state, step)?;
    }
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    let mut pong = Instant::now();
    let in_time = Duration::from_secs(5);
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                // A person may think for minutes: a quiet line is no broken one.
                check_liveness(pong.elapsed(), Duration::ZERO)?;
                tokio::time::timeout(in_time, upstream.send(Frame::Ping(Vec::new()))).await??;
                let mut slot = place.lock().await;
                let held = this(&mut slot, run).ok_or(Over)?;
                held.live_owner(state).await.ok_or(Over)?;
                let step = held.talk.tick(now());
                held.take(state, step)?;
                settle(state, held).await?;
                if !held.needs_line() {
                    return Ok(());
                }
            }
            frame = queue.recv() => {
                let Some(frame) = frame else { return Ok(()) };
                tokio::time::timeout(in_time, upstream.send(Frame::Text(frame))).await??;
            }
            frame = upstream.next() => match frame.transpose()? {
                Some(Frame::Text(text)) => {
                    let mut slot = place.lock().await;
                    let held = this(&mut slot, run).ok_or(Over)?;
                    held.live_owner(state).await.ok_or(Over)?;
                    let step = held.talk.receive(&text, now());
                    held.take(state, step)?;
                    settle(state, held).await?;
                }
                Some(Frame::Pong(_)) => pong = Instant::now(),
                Some(Frame::Ping(_)) => tokio::time::timeout(in_time, upstream.flush()).await??,
                Some(Frame::Close(_)) | None => return Ok(()),
                _ => anyhow::bail!("the relay service sent something else than text"),
            },
        }
    }
}

/// Nobody uses this line any more.
#[derive(Debug)]
struct Over;
impl std::fmt::Display for Over {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the WalletConnect phone needs no line any more")
    }
}
impl std::error::Error for Over {}
