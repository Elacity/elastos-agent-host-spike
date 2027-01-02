//! A permission with an end, and a clock that goes back.

use super::*;

static CLOCKS: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// What the clock of this Home shows when its test set one.
pub(super) fn clock_of(home: &Path) -> Option<u64> {
    CLOCKS.lock().unwrap().get(home).copied()
}

const MINUTE: u64 = 60 * 1000;
const NOON: u64 = 1_790_000_000_000;

struct Home {
    dir: tempfile::TempDir,
    proof: String,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let proof = crate::api::model_provider_egress::tests::admin_proof(dir.path());
        crate::api::seed_model_provider_operator_offers_for_test(dir.path(), vec![]).unwrap();
        let home = Self { dir, proof };
        home.clock(NOON);
        home
    }

    fn key(&self) -> PathBuf {
        crate::auth_state_files::home_key(self.dir.path())
    }

    fn clock(&self, shows: u64) {
        CLOCKS.lock().unwrap().insert(self.key(), shows);
    }

    fn restarts(&self) {
        home_starts(self.dir.path());
    }

    fn asks(&self) -> anyhow::Result<String> {
        request(self.dir.path(), &Self::scope(), None)
    }

    /// What Inbox says of this one, and whether it says that it is asked once more.
    fn says(&self, id: &str) -> (&'static str, bool) {
        let all = inbox_history(self.dir.path()).unwrap();
        let one = all.iter().find(|one| one.id == id).unwrap();
        (one.status, one.once_more)
    }

    fn scope() -> EgressScope {
        EgressScope {
            offer_id: "model:openrouter".into(),
            effect: "text".into(),
            method: "POST".into(),
            url: "https://openrouter.ai/api/v1/chat/completions".into(),
            origin: "https://openrouter.ai".into(),
            recipient: "openrouter.ai".into(),
            payer: "this Home".into(),
            provider: "OpenRouter".into(),
            purpose: "text".into(),
            configuration_id: "a".repeat(64),
        }
    }

    fn approved(&self) -> String {
        let id = self.asks().unwrap();
        approve(self.dir.path(), &id, &self.proof).unwrap();
        id
    }

    /// Whether the key may go out now. Every look at the permission says the same.
    fn sends(&self) -> bool {
        let dir = self.dir.path();
        let sends = active(dir, &Self::scope(), None).is_ok();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_eq!(!approved_ids(dir).unwrap().is_empty(), sends);
        assert_eq!(
            offer_state(dir, "model:openrouter").unwrap() == "approved",
            sends
        );
        let listed = inbox_history(dir).unwrap();
        assert_eq!(listed.iter().any(HostedRouteSummary::is_approved), sends);
        sends
    }
}

#[test]
fn a_permission_that_has_ended_stays_ended_when_the_clock_goes_back() {
    let home = Home::new();
    let first = home.approved();
    home.clock(NOON + 9 * MINUTE);
    assert!(home.sends());
    home.clock(NOON + 11 * MINUTE);
    assert!(!home.sends());
    for back in [NOON + 9 * MINUTE, NOON, NOON - 24 * 60 * MINUTE, 1_000] {
        home.clock(back);
        assert!(!home.sends(), "{back}");
        assert!(end_decision(home.dir.path(), &first, &home.proof).is_err());
    }
    // The next one has its whole time, by a clock that stands where it was put.
    assert_ne!(home.approved(), first);
    assert!(home.sends());
    assert!(!this_run().given.contains(&first), "kept for good");
}

/// A Home that started anew does not know how late it was, so the start itself ends every
/// permission with an end: also in the ten minutes that it would have had by the clock.
#[test]
fn a_permission_with_an_end_ends_when_home_starts_whatever_the_clock_says() {
    for ran in [1, 11] {
        for clock in [
            NOON + 12 * MINUTE,
            NOON + 5 * MINUTE,
            NOON + 1,
            NOON - 2 * 1000,
            NOON - 2 * MINUTE,
            NOON - 24 * 60 * MINUTE,
            1_000,
        ] {
            let home = Home::new();
            let first = home.approved();
            assert!(home.sends());
            home.clock(NOON + ran * MINUTE);
            assert_eq!(home.sends(), ran == 1);
            home.restarts();
            home.clock(clock);
            assert!(!home.sends(), "{ran} {clock}");
            assert_eq!(home.says(&first), ("expired", false), "{ran} {clock}");
            assert!(end_decision(home.dir.path(), &first, &home.proof).is_err());
            // One yes of the owner, and it goes on.
            assert_ne!(home.approved(), first);
            assert!(home.sends(), "{ran} {clock}");
            // The first one stands in the history now, and stays over there too.
            home.restarts();
            assert_eq!(home.says(&first), ("expired", false), "{ran} {clock}");
            assert!(!home.sends());
        }
    }
}

/// The question after a start says why it is there. It says so until the owner answers.
#[test]
fn the_question_says_that_home_was_started_again() {
    let home = Home::new();
    let dir = home.dir.path();
    let asked = home.asks().unwrap();
    assert_eq!(home.says(&asked), ("pending", false));
    approve(dir, &asked, &home.proof).unwrap();
    home.restarts();
    // Somebody else's question puts the old one away first.
    let other = EgressScope {
        effect: "responses".into(),
        ..Home::scope()
    };
    let other = request(dir, &other, None).unwrap();
    assert_eq!(home.says(&other), ("pending", false));
    let again = home.asks().unwrap();
    assert_eq!(home.says(&again), ("pending", true));
    // Nobody answers in its ten minutes, and it is asked about again.
    home.clock(NOON + 11 * MINUTE);
    let later = home.asks().unwrap();
    assert_ne!(later, again);
    assert_eq!(home.says(&again), ("expired", false));
    assert_eq!(home.says(&later), ("pending", true));
    approve(dir, &later, &home.proof).unwrap();
    assert_eq!(home.says(&later), ("approved", false));
    // This one comes to its own end, and the start is not the reason any more.
    home.clock(NOON + 22 * MINUTE);
    let next = home.asks().unwrap();
    assert_eq!(home.says(&next), ("pending", false));
}

/// A no, and what the owner ended, is not asked about "once more".
#[test]
fn an_answer_of_the_owner_takes_the_reason_away() {
    for answer in ["no", "end", "end the service"] {
        let home = Home::new();
        let dir = home.dir.path();
        home.approved();
        home.restarts();
        let again = home.asks().unwrap();
        assert_eq!(home.says(&again), ("pending", true));
        match answer {
            "no" => deny(dir, &again, &home.proof).unwrap(),
            "end" => end_decision(dir, &again, &home.proof).unwrap(),
            _ => assert_eq!(end_offer(dir, "model:openrouter").unwrap(), 1),
        }
        assert!(home.asks().is_err());
        home.clock(NOON + 11 * MINUTE);
        let next = home.asks().unwrap();
        assert_eq!(home.says(&next), ("pending", false), "{answer}");
    }
}

/// An approval that had its whole time before the start was not cut short by it.
#[test]
fn a_permission_that_was_over_before_the_start_is_asked_for_as_ever() {
    let home = Home::new();
    home.approved();
    home.restarts();
    home.clock(NOON + 11 * MINUTE);
    let next = home.asks().unwrap();
    assert_eq!(home.says(&next), ("pending", false));
}

/// Ending a service right after a start holds off no new question: nothing was live.
#[test]
fn the_end_of_what_the_start_had_ended_holds_off_nothing() {
    let home = Home::new();
    let first = home.approved();
    home.restarts();
    assert_eq!(end_offer(home.dir.path(), "model:openrouter").unwrap(), 1);
    assert_eq!(home.says(&first), ("ended", false));
    let next = home.asks().unwrap();
    assert_eq!(home.says(&next), ("pending", false));
}

/// A question and a no go on over a start. From ahead of the clock they are over, or a no
/// would hold for as long as the clock was put back.
#[test]
fn a_question_and_a_no_go_on_over_a_start() {
    let home = Home::new();
    let asked = home.asks().unwrap();
    home.restarts();
    assert_eq!(home.asks().unwrap(), asked);
    deny(home.dir.path(), &asked, &home.proof).unwrap();
    for clock in [NOON, NOON - 2 * 1000] {
        home.restarts();
        home.clock(clock);
        assert!(
            home.asks().is_err(),
            "a clock is corrected by seconds all the time"
        );
    }
    home.restarts();
    home.clock(NOON - 2 * MINUTE);
    assert_ne!(home.asks().unwrap(), asked);
}

/// The owner gave a saved service its access until they end it. No clock takes it away.
#[test]
fn an_access_without_an_end_goes_on_whatever_the_clock_says() {
    let home = Home::new();
    let dir = home.dir.path();
    let connection = ConnectionScope {
        version: 1,
        offer_id: "model:openrouter".into(),
        provider: "OpenRouter".into(),
        origin: "https://openrouter.ai".into(),
        revision: "b".repeat(64),
    };
    let id = request_connection(dir, &Home::scope(), &connection, None).unwrap();
    approve(dir, &id, &home.proof).unwrap();
    for clock in [NOON + 24 * 60 * MINUTE, NOON - 24 * 60 * MINUTE, 1_000] {
        for restarted in [false, true] {
            if restarted {
                home.restarts();
            }
            home.clock(clock);
            assert!(
                active_connection(dir, &Home::scope(), &connection, None).is_ok(),
                "{clock} {restarted}"
            );
        }
    }
}

#[test]
fn the_time_of_a_running_home_goes_on_when_its_clock_does_not() {
    let seen = Instant::now();
    let later = seen + std::time::Duration::from_secs(5);
    assert_eq!(going_on(None, later, 7), 7);
    assert_eq!(going_on(Some((seen, 9_000)), later, 20_000), 20_000);
    assert_eq!(going_on(Some((seen, 9_000)), later, 1_000), 14_000);
    assert_eq!(going_on(Some((later, 9_000)), seen, 1_000), 9_000);
}
