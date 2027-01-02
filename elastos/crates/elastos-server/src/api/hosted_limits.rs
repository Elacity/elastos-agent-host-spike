//! How many paid requests an online model may send in a day.
//!
//! Home counts them outside the model service's box, before it opens the
//! connection. The service cannot see, reset or go round the count. The size
//! and the time of one request are the broker's own limits.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::model_provider_config::{
    hosted_connection_ids, read_hosted_limits, write_hosted_limits,
};
use crate::auth_state_files::{home_mutex, HomeMutexes};

/// A new connection gets this limit until its owner chooses another.
pub(super) const DEFAULT_DAILY_REQUESTS: u32 = 500;
pub(super) const MAX_DAILY_REQUESTS: u32 = 100_000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const SCHEMA: &str = "elastos.model.hosted-limits/v1";
const MAX_CONNECTIONS: usize = 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsFile {
    schema: String,
    connections: BTreeMap<String, Allowance>,
}

/// The limit of one connection and what it used of it. The day starts with
/// its first request and lasts 24 hours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Allowance {
    pub(super) daily_requests: u32,
    pub(super) used: u32,
    since_ms: u64,
}

impl Allowance {
    /// The same allowance at `now`: a day that is over counts no more. After
    /// the clock was set back the day starts again, with what was used.
    fn at(self, now: u64) -> Self {
        if self.since_ms > now {
            return Self {
                since_ms: now,
                ..self
            };
        }
        let over = now - self.since_ms >= DAY_MS;
        Self {
            used: if over { 0 } else { self.used },
            since_ms: if over { now } else { self.since_ms },
            ..self
        }
    }

    pub(super) fn is_used_up(&self) -> bool {
        self.used >= self.daily_requests
    }
}

/// Why a request may not be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpendRefusal {
    UsedUp,
    Unreadable,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_millis() as u64)
}

fn load(home: &Path) -> anyhow::Result<LimitsFile> {
    let Some(bytes) = read_hosted_limits(home)? else {
        return Ok(LimitsFile {
            schema: SCHEMA.into(),
            connections: BTreeMap::new(),
        });
    };
    let file: LimitsFile = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        file.schema == SCHEMA && file.connections.len() <= MAX_CONNECTIONS,
        "invalid hosted limits"
    );
    Ok(file)
}

/// What the owner writes over a list that cannot be read any more: every saved
/// connection has the usual limit again, and none is without one.
fn usual_limits(home: &Path) -> anyhow::Result<LimitsFile> {
    let usual = Allowance {
        daily_requests: DEFAULT_DAILY_REQUESTS,
        used: 0,
        since_ms: now_ms(),
    };
    let ids = hosted_connection_ids(home)?;
    Ok(LimitsFile {
        schema: SCHEMA.into(),
        connections: ids.into_iter().map(|id| (id, usual)).collect(),
    })
}

fn change<T>(
    home: &Path,
    open: impl FnOnce(&Path) -> anyhow::Result<(LimitsFile, bool)>,
    change: impl FnOnce(&mut BTreeMap<String, Allowance>) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    static LOCKS: HomeMutexes = OnceLock::new();
    let _guard = home_mutex(&LOCKS, home)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let (mut file, new) = open(home)?;
    let before = file.connections.clone();
    let answer = change(&mut file.connections)?;
    if new || file.connections != before {
        anyhow::ensure!(
            file.connections.len() <= MAX_CONNECTIONS,
            "hosted limits full"
        );
        write_hosted_limits(home, &serde_json::to_vec(&file)?)?;
    }
    Ok(answer)
}

/// The allowance of a connection now. `None` has no daily limit: its owner
/// chose that, or saved the connection before there was one.
pub(super) fn allowance(home: &Path, offer_id: &str) -> anyhow::Result<Option<Allowance>> {
    let now = now_ms();
    Ok(load(home)?
        .connections
        .get(offer_id)
        .map(|entry| entry.at(now)))
}

/// The owner's choice. What the connection used today stays counted.
pub(super) fn set(home: &Path, offer_id: &str, daily_requests: Option<u32>) -> anyhow::Result<()> {
    let open = |home: &Path| match load(home) {
        Ok(file) => Ok((file, false)),
        Err(error) => {
            tracing::warn!("the daily limits of online models are written again: {error:#}");
            Ok((usual_limits(home)?, true))
        }
    };
    change(home, open, |connections| {
        let Some(limit) = daily_requests else {
            connections.remove(offer_id);
            return Ok(());
        };
        anyhow::ensure!(
            (1..=MAX_DAILY_REQUESTS).contains(&limit),
            "invalid daily limit"
        );
        connections
            .entry(offer_id.to_owned())
            .or_insert(Allowance {
                daily_requests: limit,
                used: 0,
                since_ms: now_ms(),
            })
            .daily_requests = limit;
        Ok(())
    })
}

/// Counts one request, before it is sent and on disk. A request that then
/// fails stays counted, because nobody here knows what the other side did.
pub(super) fn spend(home: &Path, offer_id: &str) -> Result<(), SpendRefusal> {
    spend_at(home, offer_id, now_ms())
}

fn spend_at(home: &Path, offer_id: &str, now: u64) -> Result<(), SpendRefusal> {
    let open = |home: &Path| Ok((load(home)?, false));
    change(home, open, |connections| {
        let Some(entry) = connections.get_mut(offer_id) else {
            return Ok(Ok(()));
        };
        *entry = entry.at(now);
        if entry.is_used_up() {
            return Ok(Err(SpendRefusal::UsedUp));
        }
        if entry.used == 0 {
            entry.since_ms = now;
        }
        entry.used += 1;
        Ok(Ok(()))
    })
    .unwrap_or_else(|error| {
        tracing::warn!("the daily limit of an online model could not be read or kept: {error:#}");
        Err(SpendRefusal::Unreadable)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFER: &str = "model:hosted-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "model:hosted-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const START: u64 = 1_790_000_000_000;

    fn home() -> tempfile::TempDir {
        use std::os::unix::fs::DirBuilderExt as _;
        let home = tempfile::tempdir().unwrap();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(home.path().join("providers/model-provider"))
            .unwrap();
        home
    }

    fn file(home: &Path) -> std::path::PathBuf {
        home.join("providers/model-provider/hosted-limits.json")
    }

    #[test]
    fn a_day_has_its_number_of_requests_and_the_next_day_starts_again() {
        let home = home();
        let home = home.path();
        set(home, OFFER, Some(2)).unwrap();
        set(home, OTHER, Some(1)).unwrap();
        for _ in 0..2 {
            spend_at(home, OFFER, START).unwrap();
        }
        // The day began with the first request. It is over after 24 hours.
        for later in [START, START + DAY_MS - 1] {
            assert_eq!(spend_at(home, OFFER, later), Err(SpendRefusal::UsedUp));
        }
        // Another connection has its own count.
        spend_at(home, OTHER, START).unwrap();
        spend_at(home, OFFER, START + DAY_MS).unwrap();
        spend_at(home, OFFER, START + DAY_MS + 1).unwrap();
        let next = START + DAY_MS + 2;
        assert_eq!(spend_at(home, OFFER, next), Err(SpendRefusal::UsedUp));
    }

    #[test]
    fn the_owner_can_raise_lower_and_remove_the_limit_at_once() {
        let home = home();
        let home = home.path();
        set(home, OFFER, Some(1)).unwrap();
        spend(home, OFFER).unwrap();
        assert_eq!(spend(home, OFFER), Err(SpendRefusal::UsedUp));
        set(home, OFFER, Some(3)).unwrap();
        // Raising it does not forget what was used today.
        spend(home, OFFER).unwrap();
        assert_eq!(allowance(home, OFFER).unwrap().unwrap().used, 2);
        set(home, OFFER, Some(2)).unwrap();
        assert_eq!(spend(home, OFFER), Err(SpendRefusal::UsedUp));
        set(home, OFFER, None).unwrap();
        assert_eq!(allowance(home, OFFER).unwrap(), None);
        for _ in 0..5 {
            spend(home, OFFER).unwrap();
        }
        for invalid in [0, MAX_DAILY_REQUESTS + 1] {
            assert!(set(home, OFFER, Some(invalid)).is_err());
            assert_eq!(allowance(home, OFFER).unwrap(), None);
        }
    }

    #[test]
    fn a_clock_that_goes_back_gives_no_new_day_and_ends_after_one() {
        let home = home();
        let home = home.path();
        set(home, OFFER, Some(1)).unwrap();
        spend_at(home, OFFER, START).unwrap();
        let earlier = START - 30 * DAY_MS;
        for later in [earlier, earlier + DAY_MS - 1] {
            assert_eq!(spend_at(home, OFFER, later), Err(SpendRefusal::UsedUp));
        }
        spend_at(home, OFFER, earlier + DAY_MS).unwrap();
    }

    #[test]
    fn a_count_that_cannot_be_read_or_kept_sends_nothing() {
        let home = home();
        let home = home.path();
        set(home, OFFER, Some(5)).unwrap();
        let good = std::fs::read(file(home)).unwrap();
        for damaged in [&b"{"[..], b"{\"schema\":\"other\",\"connections\":{}}"] {
            std::fs::write(file(home), damaged).unwrap();
            assert_eq!(spend(home, OFFER), Err(SpendRefusal::Unreadable));
            assert!(allowance(home, OFFER).is_err());
        }
        // The owner's next choice makes it whole again, with the usual limit
        // for each connection that lost its own.
        super::super::model_provider_config::seed_model_provider_operator_offers_for_test(
            home,
            vec![serde_json::json!({"id": OTHER, "adapter": {"kind": "open_ai_compatible_text"}})],
        )
        .unwrap();
        set(home, OFFER, Some(1)).unwrap();
        let limit = |offer| allowance(home, offer).unwrap().unwrap().daily_requests;
        assert_eq!((limit(OFFER), limit(OTHER)), (1, DEFAULT_DAILY_REQUESTS));
        std::fs::write(file(home), good).unwrap();
        spend(home, OFFER).unwrap();
        // Two at once never share one place.
        let sent = std::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|scope| {
            for _ in 0..12 {
                scope.spawn(|| {
                    if spend(home, OFFER).is_ok() {
                        sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(sent.into_inner(), 4);
    }
}
