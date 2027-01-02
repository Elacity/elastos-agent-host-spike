//! The WebSpaces that are guests on this Home now. Each gets one sealed space of
//! its own when it comes, and that is destroyed when the owner ends the stay,
//! when another version is let in, and when Home stops. The key to it is only in
//! memory, so a stop by surprise leaves nothing that can be read; the next start
//! removes the files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use elastos_runtime::provider::Provider;

use super::files::{self, LetIn};
use super::moments::shown;
use super::persons::Persons;
use super::program::{AnswerKind, Workers};
use super::provider::is_a_name_of;
use super::space::{Clock, Space};
use crate::enclave::{EnclaveId, EnclaveManager};

/// The sealed spaces are shared with visitors who use apps, so not every place
/// goes to a WebSpace.
pub(super) const MOST_OPEN: usize = 8;
/// How soon a process that did not start is tried again.
const TRY_AGAIN: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Guests {
    open: BTreeMap<String, (Arc<Space>, EnclaveId)>,
    /// Those that could not come, so each is tried once. When only its process
    /// did not start, that is no fault of the file: it is tried again then.
    refused: BTreeMap<String, (LetIn, Option<Instant>)>,
}

/// The closed process did not start. Another try may help.
#[derive(Debug)]
struct NoProcess(String);

impl std::fmt::Display for NoProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoProcess {}

pub struct Host {
    home: PathBuf,
    rooms: Arc<EnclaveManager>,
    persons: Arc<dyn Persons>,
    /// Each guest's program runs in a closed process that one of these starts.
    workers: Arc<Workers>,
    /// Who answers for all other names.
    pub(super) own: Option<Arc<dyn Provider>>,
    clock: Clock,
    guests: Mutex<Guests>,
    /// One look at a time.
    looking: tokio::sync::Mutex<()>,
}

impl Host {
    pub(super) fn new(
        home: &Path,
        rooms: Arc<EnclaveManager>,
        persons: Arc<dyn Persons>,
        workers: Arc<Workers>,
        own: Option<Arc<dyn Provider>>,
    ) -> Arc<Self> {
        let clock = Arc::new(|| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            now.map_or(0, |now| now.as_millis() as u64)
        });
        Self::with_clock(home, rooms, persons, workers, own, clock)
    }

    pub(super) fn with_clock(
        home: &Path,
        rooms: Arc<EnclaveManager>,
        persons: Arc<dyn Persons>,
        workers: Arc<Workers>,
        own: Option<Arc<dyn Provider>>,
        clock: Clock,
    ) -> Arc<Self> {
        Arc::new(Self {
            home: home.to_path_buf(),
            rooms,
            persons,
            workers,
            own,
            clock,
            guests: Mutex::default(),
            looking: tokio::sync::Mutex::default(),
        })
    }

    fn guests(&self) -> MutexGuard<'_, Guests> {
        self.guests.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn guest(&self, name: &str) -> Option<Arc<Space>> {
        self.guests().open.get(name).map(|(space, _)| space.clone())
    }

    pub(super) fn all(&self) -> Vec<Arc<Space>> {
        let guests = self.guests();
        guests
            .open
            .values()
            .map(|(space, _)| space.clone())
            .collect()
    }

    /// The look comes back every few seconds, and the disk hears of news only.
    fn note_once(&self, name: &str, why: &str) {
        if files::last_note(&self.home, name).as_deref() != Some(why) {
            files::note(&self.home, name, why);
        }
    }

    /// Do what the owner has said since the last look: end the stays that are
    /// over, and let the new ones in.
    pub async fn look(self: Arc<Self>) {
        let _one = self.looking.lock().await;
        let known = match files::known(&self.home) {
            Ok(known) => known,
            // Nothing is ended because a folder could not be read for a moment.
            Err(error) => return tracing::warn!("the WebSpaces here cannot be read: {error}"),
        };
        let open: Vec<String> = self.guests().open.keys().cloned().collect();
        let gone = open.into_iter().filter(|name| !known.contains(name));
        for name in gone.collect::<Vec<_>>() {
            self.end(&name).await;
        }
        for name in known {
            let wish = match files::let_in_as(&self.home, &name) {
                Ok(wish) => wish,
                Err(error) => {
                    tracing::warn!(%name, "the owner's yes cannot be read: {error}");
                    continue;
                }
            };
            let is = self.guest(&name).map(|space| space.let_in.clone());
            let withdrawn = match wish
                .as_ref()
                .map(|wish| files::is_withdrawn(&self.home, wish))
            {
                None => false,
                Some(Ok(withdrawn)) => withdrawn,
                // Who is here stays, and nobody new comes on a guess.
                Some(Err(error)) if is == wish => {
                    tracing::warn!(%name, "what its maker withdrew cannot be read: {error}");
                    continue;
                }
                Some(Err(_)) => {
                    let why = say!("server.home_cannot_tell_now_if_its_maker_withdrew_it");
                    self.note_once(&name, why);
                    continue;
                }
            };
            let wish = wish.filter(|_| !withdrawn);
            if is.is_some() && is != wish {
                self.end(&name).await;
            }
            if withdrawn {
                self.note_once(
                    &name,
                    say!("server.its_maker_withdrew_it_so_it_is_not_opened"),
                );
            }
            let Some(wish) = wish else {
                self.guests().refused.remove(&name);
                continue;
            };
            let tried = match self.guests().refused.get(&name) {
                Some((refused, again)) => {
                    *refused == wish && again.is_none_or(|again| Instant::now() < again)
                }
                None => false,
            };
            if is.as_ref() != Some(&wish) && !tried {
                self.open(wish).await;
            }
        }
    }

    async fn open(self: &Arc<Self>, wish: LetIn) {
        let name = wish.name.clone();
        let taken = is_a_name_of(self.own.as_ref(), &name).await;
        let host = self.clone();
        let tried = wish.clone();
        // It reads files and waits for the process of the program.
        let opened = tokio::task::spawn_blocking(move || {
            anyhow::ensure!(
                !taken,
                "there is another WebSpace with this name on this Home"
            );
            anyhow::ensure!(
                host.guests().open.len() < MOST_OPEN,
                "{MOST_OPEN} WebSpaces are open already"
            );
            let sealed = files::space(&host.home, &wish)?;
            let program = host
                .workers
                .clone()
                .answers(AnswerKind::Space, sealed.wasm.clone());
            let program = tokio::runtime::Handle::current().block_on(program);
            let program = program.map_err(|error| NoProcess(format!("{error:#}")))?;
            let id = format!("ws-{}", hex::encode(rand::random::<[u8; 12]>()));
            let id = EnclaveId::parse(&id)?;
            let room = host.rooms.create_enclave(id.clone())?;
            let (home, persons) = (host.home.clone(), host.persons.clone());
            let clock = host.clock.clone();
            let space = Space::new(home, wish, sealed, program, room, persons, clock);
            Ok((Arc::new(space), id))
        });
        let opened = opened.await.unwrap_or_else(|error| Err(error.into()));
        let now = shown((self.clock)());
        match opened {
            Ok(space) => {
                self.guests().open.insert(name.clone(), space);
                files::note(
                    &self.home,
                    &name,
                    &format!(say!("server.open_since_now"), now = now),
                );
            }
            Err(error) => {
                tracing::warn!(%name, "a WebSpace is not opened: {error:#}");
                let again = error.is::<NoProcess>().then(|| Instant::now() + TRY_AGAIN);
                self.guests().refused.insert(name.clone(), (tried, again));
                files::note(
                    &self.home,
                    &name,
                    &format!(say!("server.not_opened_error"), error = error),
                );
            }
        }
    }

    /// The stay is over: nobody can ask any more, the key is gone and so are the
    /// files. A request that is being answered now ends with that.
    async fn end(&self, name: &str) {
        let Some((_, id)) = self.guests().open.remove(name) else {
            return;
        };
        // There is a place again for one that found none.
        self.guests().refused.clear();
        let rooms = self.rooms.clone();
        let ended = tokio::task::spawn_blocking(move || rooms.shutdown_enclave(&id)).await;
        let now = shown((self.clock)());
        let note = match ended {
            Ok(Ok(room)) => format!(
                say!("server.ended_now_its_sealed_space_is_destroyed_with"),
                now = now,
                files_wiped = room.files_wiped
            ),
            _ => {
                tracing::warn!(%name, "the sealed space of a WebSpace is not wiped yet");
                format!(
                    say!("server.ended_now_nobody_can_read_its_sealed_space"),
                    now = now
                )
            }
        };
        files::note(&self.home, name, &note);
        self.rooms.retry_failed_wipes();
    }
}

/// Look again every second, for as long as somebody keeps `host`. The owner
/// speaks from another program, so there is no event to wait for.
pub(super) fn watch(host: &Arc<Host>) {
    let host = Arc::downgrade(host);
    tokio::spawn(async move {
        let mut beat = tokio::time::interval(Duration::from_secs(1));
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            beat.tick().await;
            let Some(host) = host.upgrade() else { return };
            host.look().await;
        }
    });
}
