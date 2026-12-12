//! Proof 1: a resident guest receives events, is asked to stop by closing
//! its events stream, and each ending records a named reason.
mod common;

use std::time::{Duration, Instant};

use bus2_host::{run_resident, BusError, Ending, Event, HostState, Limits, Node, Outcome, Ticker};
use wasmtime::component::Component;

const TICK: Duration = Duration::from_millis(10);
const WATCHDOG: Duration = Duration::from_secs(20);

fn run(
    guest: &'static str,
    limits: Limits,
    events: Vec<Event>,
    hold: Duration,
) -> (Outcome, Duration) {
    common::within(WATCHDOG, async move {
        let engine = bus2_host::engine().unwrap();
        let _ticker = Ticker::start(&engine, TICK);
        let component = Component::new(&engine, common::guest(guest)).unwrap();
        let started = Instant::now();
        let outcome = run_resident(
            &engine,
            &component,
            HostState::default(),
            limits,
            async move |sender| {
                for event in events {
                    sender.send(event);
                }
                tokio::time::sleep(hold).await;
                // `sender` is dropped here: the events stream closes.
            },
        )
        .await
        .unwrap();
        (outcome, started.elapsed())
    })
}

fn texts(outcome: &Outcome) -> Vec<String> {
    outcome
        .state
        .frames
        .iter()
        .map(|frame| match frame.nodes.as_slice() {
            [Node::Paragraph { spans }] => spans.iter().map(|span| span.text.clone()).collect(),
            other => panic!("expected one text node, got {other:?}"),
        })
        .collect()
}

#[test]
fn a_resident_guest_handles_events_and_stops_when_they_close() {
    let events = vec![
        Event::UserInput(b"hi".to_vec()),
        Event::Message(b"abc".to_vec()),
    ];
    let (outcome, _) = run(
        "bus2_resident_guest",
        Limits::default(),
        events,
        Duration::from_millis(50),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.ending.reason(), "stopped");
    assert_eq!(outcome.ending.failure(), None);
    // A clean stop leaves the session to the guest: the host releases nothing.
    assert_eq!(outcome.state.sessions_released, 0);
    assert_eq!(texts(&outcome), ["event 1: 2 bytes", "event 2: 3 bytes"]);
}

#[test]
fn a_guest_that_returns_before_the_close_is_recorded_as_returned() {
    let events = vec![Event::Message(b"return-now".to_vec())];
    let (outcome, _) = run(
        "bus2_resident_guest",
        Limits::default(),
        events,
        Duration::from_secs(2),
    );
    assert_eq!(outcome.ending.reason(), "returned");
}

#[test]
fn a_guest_that_returns_an_error_records_it() {
    let events = vec![Event::Message(b"fail-on-stop".to_vec())];
    let (outcome, _) = run(
        "bus2_resident_guest",
        Limits::default(),
        events,
        Duration::ZERO,
    );
    assert_eq!(
        outcome.ending,
        Ending::ReturnedError(BusError::Internal("asked to fail when stopped".into()))
    );
    assert_eq!(outcome.ending.reason(), "returned-error");
}

#[test]
fn a_guest_that_does_not_return_is_cancelled_after_the_grace_period() {
    let limits = Limits {
        grace: Duration::from_millis(300),
        ..Limits::default()
    };
    let events = vec![Event::Message(b"linger".to_vec())];
    let (outcome, took) = run("bus2_resident_guest", limits, events, Duration::ZERO);
    assert_eq!(outcome.ending.reason(), "cancelled-after-grace");
    assert!(took >= Duration::from_millis(300), "{took:?}");
}

#[test]
fn a_busy_guest_that_yields_each_slice_can_still_be_cancelled() {
    // Counted, not timed. No ticker runs here: the test moves the epoch
    // itself, one tick for every 4 times the guest gives the thread back
    // (`HandClock`), so the result is the same on a fast machine, a slow one
    // and a loaded one. The budget is 8 slices a tick, and the guest uses 4.
    const SLICES_PER_TICK: u64 = 4;
    const BUDGET_IN_SLICES: u64 = 8;
    const CLOSE_AT_TICK: u64 = 20;
    let limits = Limits {
        fuel_per_tick: BUDGET_IN_SLICES * Limits::default().fuel_slice,
        // A tick is counted work here, and a faster machine does more of it
        // within the grace period: no deadline.
        max_ticks: u64::MAX,
        // So that every time this guest gives the thread back, it is because
        // a fuel slice ran out.
        yield_each_tick: false,
        ..Limits::default()
    };
    let grace = limits.grace;
    let (outcome, took) = common::within(WATCHDOG, async move {
        let engine = bus2_host::engine().unwrap();
        let clock = common::HandClock::new(&engine, SLICES_PER_TICK);
        let component = Component::new(&engine, common::guest("bus2_busy_guest")).unwrap();
        let started = Instant::now();
        let outcome = clock
            .run(run_resident(
                &engine,
                &component,
                HostState::default(),
                limits,
                async |_events| {
                    clock.at_tick(CLOSE_AT_TICK).await;
                    // `_events` is dropped here: the events stream closes.
                },
            ))
            .await
            .unwrap();
        (outcome, started.elapsed())
    });
    println!(
        "busy guest: {} after {} yields and {} ticks, {took:?}",
        outcome.ending.reason(),
        outcome.yields,
        outcome.ticks
    );

    // The events closed at tick 20. By then the guest had given the thread
    // back 80 times, so it had used up 80 slices, ten times its budget:
    // - the budget was refilled at each tick. Without the refill the guest
    //   ends fuel-exhausted after 8 slices;
    // - it gave the thread back at every slice. A guest that does not yield
    //   by fuel never gives it back, so no tick comes, and it ends
    //   fuel-exhausted on its first budget.
    // Either way it never reaches the close, let alone the cancel.
    assert_eq!(outcome.ending.reason(), "cancelled-after-grace");
    assert!(
        outcome.yields >= CLOSE_AT_TICK * SLICES_PER_TICK,
        "{} yields",
        outcome.yields
    );
    assert!(outcome.ticks >= CLOSE_AT_TICK, "{} ticks", outcome.ticks);
    assert!(took >= grace, "{took:?}");
}

#[test]
fn a_guest_that_never_awaits_is_ended_at_the_epoch_deadline() {
    let limits = Limits {
        grace: Duration::from_secs(10),
        max_ticks: 20,
        yield_each_tick: false,
        ..Limits::default()
    };
    let (outcome, took) = run("bus2_busy_guest", limits, vec![], Duration::ZERO);
    assert_eq!(outcome.ending, Ending::EpochDeadline);
    assert_eq!(outcome.ending.reason(), "epoch-deadline");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn a_guest_that_uses_up_a_slice_of_fuel_is_ended() {
    // The run's own budget only: start-up has its own, so this does not
    // depend on how many bytes the guest compiles to.
    let limits = Limits {
        fuel_per_tick: 10_000,
        fuel_slice: 1_000,
        ..Limits::default()
    };
    let (outcome, _) = run("bus2_busy_guest", limits, vec![], Duration::ZERO);
    assert!(outcome.started, "start-up used its own budget");
    assert_eq!(outcome.ending, Ending::FuelExhausted);
    assert_eq!(outcome.ending.reason(), "fuel-exhausted");
    // A limit is a trap too: a named Internal failure, its session released once.
    assert_eq!(
        outcome.ending.failure(),
        Some(BusError::Internal(
            "the guest trapped: fuel-exhausted".into()
        ))
    );
    assert_eq!(outcome.state.sessions_released, 1);
}

#[test]
fn start_up_has_its_own_fuel_budget() {
    // Even a run budget of zero gets as far as calling run: start-up is paid
    // from its own budget.
    let limits = Limits {
        fuel_per_tick: 0,
        fuel_slice: 1,
        ..Limits::default()
    };
    let (outcome, _) = run("bus2_resident_guest", limits, vec![], Duration::ZERO);
    assert!(outcome.started);
    assert_eq!(outcome.ending.reason(), "fuel-exhausted");
}

#[test]
fn a_trap_during_instantiation_is_a_named_ending() {
    // No fuel for start-up at all: instantiation traps, and that is a named
    // ending, not an error or a panic.
    for guest in ["bus2_resident_guest", "bus2_busy_guest", "bus2_photo_guest"] {
        let limits = Limits {
            instantiate_fuel: 0,
            ..Limits::default()
        };
        let (outcome, _) = run(guest, limits, vec![], Duration::ZERO);
        assert!(!outcome.started, "{guest}");
        assert_eq!(outcome.ending, Ending::FuelExhausted, "{guest}");
        assert!(outcome.state.frames.is_empty());
    }
}

/// Review change 4: `stop-requested` adds nothing the close cannot do.
#[test]
fn stop_requested_adds_nothing_the_close_cannot_do() {
    // A guest that is sent stop-requested, then more input, keeps running and
    // handles the input; only the close stops it.
    let events = vec![Event::StopRequested, Event::UserInput(b"after".to_vec())];
    let (with_request, _) = run(
        "bus2_resident_guest",
        Limits::default(),
        events,
        Duration::from_millis(200),
    );
    assert_eq!(with_request.ending.reason(), "stopped");
    assert_eq!(texts(&with_request), ["event 1: 5 bytes"]);

    // The close alone stops it the same way.
    let (without, _) = run(
        "bus2_resident_guest",
        Limits::default(),
        vec![],
        Duration::from_millis(50),
    );
    assert_eq!(without.ending.reason(), "stopped");

    // And a guest that never stops on its own is ended by the host whether or
    // not it was sent stop-requested: the request cannot be relied on.
    let limits = Limits {
        grace: Duration::from_millis(200),
        ..Limits::default()
    };
    let events = vec![Event::Message(b"linger".to_vec()), Event::StopRequested];
    let (lingering, _) = run("bus2_resident_guest", limits, events, Duration::ZERO);
    assert_eq!(lingering.ending.reason(), "cancelled-after-grace");
}

#[test]
fn a_stop_during_start_up_ends_the_run_within_the_grace_period() {
    // Start-up that does not end on its own: its fuel budget is out of reach
    // and the epoch deadline is 10 s away, so only the stop can end it sooner.
    let grace = Duration::from_millis(200);
    let hold = Duration::from_millis(50);
    let limits = Limits {
        grace,
        instantiate_fuel: 1 << 50,
        max_ticks: 1000,
        ..Limits::default()
    };
    let (outcome, took) = run(
        "bus2_start_loop_guest",
        limits,
        vec![Event::Message(b"never read".to_vec())],
        hold,
    );
    println!("stop during start-up: ended after {took:?}");
    assert!(!outcome.started);
    assert_eq!(outcome.ending.reason(), "cancelled-during-start-up");
    assert!(took >= hold + grace, "{took:?}");
    assert!(took < hold + grace + Duration::from_millis(500), "{took:?}");
}

#[test]
fn start_up_that_never_ends_uses_up_its_own_budget() {
    // Slicing during start-up does not refill it: start-up that never ends is
    // ended by its own fuel budget, long before the epoch deadline.
    //
    // Counted, not timed. No ticker runs here: the test moves the epoch
    // itself, one tick for every 4 slices the guest uses up (`HandClock`).
    // Start-up has a budget of 20 slices, so it lives through 4 ticks before
    // its fuel runs out, on any machine. A refill at a tick would give it the
    // run's budget of 1000 slices at the first of them, and again at every
    // tick after that: it would then end at its deadline of 50 ticks instead.
    const SLICES_PER_TICK: u64 = 4;
    const START_UP_BUDGET_IN_SLICES: u64 = 20;
    let limits = Limits {
        instantiate_fuel: START_UP_BUDGET_IN_SLICES * Limits::default().fuel_slice,
        max_ticks: 50,
        // So that every time this guest gives the thread back, it is because
        // a fuel slice ran out.
        yield_each_tick: false,
        ..Limits::default()
    };
    let outcome = common::within(WATCHDOG, async move {
        let engine = bus2_host::engine().unwrap();
        let clock = common::HandClock::new(&engine, SLICES_PER_TICK);
        let component = Component::new(&engine, common::guest("bus2_start_loop_guest")).unwrap();
        clock
            .run(run_resident(
                &engine,
                &component,
                HostState::default(),
                limits,
                // Its events never close: only its fuel or its deadline can
                // end it.
                async |_events| std::future::pending::<()>().await,
            ))
            .await
            .unwrap()
    });
    println!(
        "start-up that never ends: {} after {} yields and {} ticks",
        outcome.ending.reason(),
        outcome.yields,
        outcome.ticks
    );
    assert!(!outcome.started);
    assert_eq!(outcome.ending, Ending::FuelExhausted);
    // It lived through ticks, so a refill at a tick had its chance.
    assert!(outcome.ticks >= 2, "{} ticks", outcome.ticks);
    // And it gave the thread back fewer times than its budget has slices: it
    // got no fuel beyond that budget.
    assert!(
        outcome.yields < START_UP_BUDGET_IN_SLICES,
        "{} yields",
        outcome.yields
    );
}

#[test]
fn resident_transport_preserves_a_runtime_refusal() {
    let outcome = common::within(WATCHDOG, async {
        let engine = bus2_host::engine().unwrap();
        let _ticker = Ticker::start(&engine, TICK);
        let component = Component::new(&engine, common::guest("bus2_resident_guest")).unwrap();
        let mut state = HostState::default();
        state.refuse_next_present = Some("Runtime refused this frame".into());
        run_resident(
            &engine,
            &component,
            state,
            Limits::default(),
            async |events| {
                events.send(Event::Message(b"draw".to_vec()));
                tokio::time::sleep(Duration::from_millis(50)).await;
            },
        )
        .await
        .unwrap()
    });
    assert_eq!(
        outcome.ending,
        Ending::ReturnedError(BusError::Invalid("Runtime refused this frame".into()))
    );
    assert!(outcome.state.frames.is_empty());
}

#[test]
fn closing_the_stream_runs_the_resident_cleanup_once_within_the_grace_period() {
    let events = vec![
        Event::Message(b"report-cleanup".to_vec()),
        Event::UserInput(b"hi".to_vec()),
    ];
    let (outcome, _) = run(
        "bus2_resident_guest",
        Limits::default(),
        events,
        Duration::ZERO,
    );
    // Stopped, not cancelled-after-grace: it returned within the grace period.
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(
        texts(&outcome),
        ["event 1: 2 bytes", "cleanup ran 1 time(s)"]
    );
}

#[test]
fn an_abort_style_guest_panic_is_a_named_internal_failure_and_releases_its_session() {
    // The guest takes a grant, then panics. Its release build has
    // panic = "abort", so the panic is a trap: no unwinding, and neither its
    // handler nor the kit's cleanup runs again. The events close at once, so
    // the trap comes after the close, where a clean return would be "stopped".
    let outcome = common::within(WATCHDOG, async {
        let engine = bus2_host::engine().unwrap();
        let _ticker = Ticker::start(&engine, TICK);
        let component = Component::new(&engine, common::guest("bus2_resident_guest")).unwrap();
        let mut state = HostState::default();
        state.policy = vec![("stub:resident-session".into(), vec!["read".into()])];
        run_resident(
            &engine,
            &component,
            state,
            Limits::default(),
            async |events| events.send(Event::Message(b"panic".to_vec())),
        )
        .await
        .unwrap()
    });
    let Ending::Trapped(cause) = &outcome.ending else {
        panic!("a panic must end as trapped, got {:?}", outcome.ending);
    };
    assert!(cause.contains("unreachable"), "{cause}");
    assert_eq!(outcome.ending.reason(), "trapped");
    match outcome.ending.failure() {
        Some(BusError::Internal(why)) => {
            assert!(why.starts_with("the guest trapped: "), "{why}");
            assert!(why.contains(cause.as_str()), "{why}");
        }
        other => panic!("expected a named Internal failure, got {other:?}"),
    }
    // Its session is released once: the grant it held is revoked, no longer held.
    assert_eq!(outcome.state.sessions_released, 1);
    assert!(outcome.state.grants.is_empty());
    assert_eq!(outcome.state.revoked, ["grant:1"]);
    assert!(outcome.state.frames.is_empty());
}
