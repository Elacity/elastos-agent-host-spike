use super::*;

fn opening(app: &str, shown_ms: Option<f64>, steps: &[(&str, f64)]) -> Opening {
    let steps = steps.iter().map(|(name, ms)| Step {
        name: (*name).into(),
        ms: *ms,
    });
    Opening {
        app: app.into(),
        id: None,
        worker_pid: None,
        answered_ms: 1.0,
        shown_ms,
        painted: false,
        compiled: None,
        steps: steps.collect(),
    }
}

fn state(value: Option<f64>) -> State {
    row(("open", "Opening an app", "ms"), value, 500, 20, 1).state
}

/// The gate and an installed Home must not hold two different promises.
#[test]
fn the_limits_are_those_of_the_one_table() {
    assert_eq!(
        limits(),
        Limits {
            standard_app_package_mib: 2,
            first_app_open_ms: 500,
            app_helper_memory_mib: 24,
            home_idle_memory_mib: 250,
            room_percent: 20,
        }
    );
}

#[test]
fn a_limit_is_named_before_it_is_lost_and_never_without_a_reading() {
    assert_eq!(state(Some(400.0)), State::Holds);
    assert_eq!(state(Some(401.0)), State::Tight);
    assert_eq!(state(Some(500.0)), State::Tight);
    assert_eq!(state(Some(500.1)), State::Lost);
    for nothing in [None, Some(0.0), Some(-1.0), Some(f64::NAN)] {
        assert_eq!(state(nothing), State::Unread);
    }
}

#[test]
fn half_of_the_openings_decide_and_one_slow_one_does_not() {
    assert_eq!(middle(vec![300.0, 9000.0, 310.0]), Some(310.0));
    assert_eq!(middle(vec![300.0, 400.0]), Some(350.0));
    assert_eq!(middle(Vec::new()), None);
}

#[test]
fn steps_are_the_middle_of_the_openings_that_were_shown() {
    let openings = [
        opening("a", Some(9.0), &[("check", 10.0), ("start", 50.0)]),
        opening("b", Some(9.0), &[("check", 30.0), ("start", 70.0)]),
        opening("c", Some(9.0), &[("check", 20.0), ("start", 60.0)]),
        // It never showed a picture, so its time says nothing about opening.
        opening("d", None, &[("check", 9999.0)]),
    ];
    let steps = middle_steps(&openings);
    let named = steps.iter().map(|step| (step.name.as_str(), step.ms));
    assert_eq!(
        named.collect::<Vec<_>>(),
        [("start", 60.0), ("check", 20.0)]
    );
}

#[test]
fn the_header_keeps_steps_and_takes_no_other_text() {
    let steps = [
        Step {
            name: "package".into(),
            ms: 12.3,
        },
        Step {
            name: "runtime-start".into(),
            ms: 4.0,
        },
    ];
    let text = server_timing(&steps);
    assert_eq!(text, "package;dur=12.3, runtime-start;dur=4.0");
    assert_eq!(parse_server_timing(&text), steps);
    assert!(parse_server_timing("a b;dur=1, c;dur=x, d, e;dur=inf, f;desc=\"q\";dur=1").is_empty());
}

/// Opens the app that a page knows as `id-1` or `notes`.
pub(crate) async fn press(home: &Path) -> String {
    press_as(home, "id-1", "running;dur=2.0").await
}

/// Opens an app that its page knows as `name` or `notes`. `runtime` is what the
/// app Runtime said about its share.
pub(crate) async fn press_as(home: &Path, name: &str, runtime: &'static str) -> String {
    use tower::ServiceExt as _;
    let (home, name) = (home.to_path_buf(), name.to_owned());
    let open = move || async move {
        step("package");
        let mut told = axum::http::HeaderMap::new();
        told.insert(SERVER_TIMING, runtime.parse().unwrap());
        steps_of_runtime(&told);
        opened(&home, "notes", &name, [name.clone(), "notes".to_owned()]);
    };
    let app = axum::Router::new()
        .route("/open", axum::routing::post(open))
        .layer(axum::middleware::from_fn(timed));
    let request = axum::http::Request::post("/open")
        .body(axum::body::Body::empty())
        .unwrap();
    let answer = app.oneshot(request).await.unwrap();
    answer.headers()[SERVER_TIMING].to_str().unwrap().to_owned()
}

/// `time` goes by for every opening of this Home.
pub(crate) fn later(home: &Path, time: Duration) {
    with_home(home, |of| {
        for one in &mut of.openings {
            one.begun -= time;
            one.asked -= time;
        }
    });
}

/// Whether an app was started, before which Home looks at itself.
pub(crate) fn had_an_app(home: &Path) -> bool {
    with_home(home, |of| of.had_an_app)
}

pub(crate) fn newest_shown_ms(home: &Path) -> Option<f64> {
    with_home(home, |of| of.openings.back()?.opening.shown_ms)
}

/// `elastos speed` for a Home with these programs, in MiB: one row, what a
/// person reads in its line, and the exit code.
fn said(home: &Path, limit: &str, programs: Option<&[(&str, u64)]>) -> (Row, String, i32) {
    let report = report_on(home, programs.map(weighing));
    let row = report.rows.iter().find(|row| row.limit == limit).unwrap();
    let (text, code) = told(&report);
    let line = text.lines().find(|line| line.contains(&row.title)).unwrap();
    (row.clone(), line.to_owned(), code)
}

fn weighing(programs: &[(&str, u64)]) -> Weight {
    let programs = programs.iter().map(|(name, mib)| Program {
        name: (*name).into(),
        bytes: mib * 1024 * 1024,
        pid: None,
    });
    Weight {
        programs: programs.collect(),
    }
}

const REST: &[(&str, u64)] = &[("elastos", 90), ("wallet-provider", 10)];
const OPEN: &[(&str, u64)] = &[("elastos", 290), ("elastos-component-worker", 4)];
const MODEL: &[(&str, u64)] = &[("elastos", 90), ("llama-server", 4000)];

#[tokio::test]
async fn an_app_that_shows_itself_after_a_minute_has_lost_its_limit() {
    let home = tempfile::tempdir().unwrap();
    press(home.path()).await;
    for _ in 0..3 {
        later(home.path(), Duration::from_secs(30));
        asked(home.path(), "id-1");
    }
    assert_eq!(said(home.path(), "open", None).0.state, State::Unread);
    shown(home.path(), "id-1");
    let (row, line, code) = said(home.path(), "open", None);
    assert_eq!((row.state, row.readings, code), (State::Lost, 1, 1));
    assert!(row.value.unwrap() >= 90_000.0, "{row:?}");
    assert!(line.contains("LOST"), "{line}");
}

#[tokio::test]
async fn coming_back_to_a_running_app_does_not_hide_its_slow_start() {
    let home = tempfile::tempdir().unwrap();
    press(home.path()).await;
    later(home.path(), Duration::from_secs(2));
    shown(home.path(), "id-1");
    for _ in 0..2 {
        press_as(home.path(), "id-1", "grant;dur=1.0, joined;dur=2.0").await;
        shown(home.path(), "id-1");
    }
    let (row, _, _) = said(home.path(), "open", None);
    assert_eq!((row.state, row.readings), (State::Lost, 1), "{row:?}");
}

/// The first app often runs until Home stops, so nobody could read later what
/// Home needs without one.
#[tokio::test]
async fn home_looks_at_itself_before_its_first_app() {
    let home = tempfile::tempdir().unwrap();
    let look = |programs| before_an_app_weighing(home.path(), move || Some(weighing(programs)));
    look(REST).expect("the first app").await.unwrap();
    assert!(look(OPEN).is_none(), "the second app costs nothing");
    let (row, _, _) = said(home.path(), "idle", Some(OPEN));
    assert_eq!((row.value, row.state), (Some(100.0), State::Holds));
    assert_eq!(idle_of_days(home.path()), [Some(100.0)]);
    // One look is all it costs, also when the app was quicker.
    let late = tempfile::tempdir().unwrap();
    let look = || before_an_app_weighing(late.path(), || Some(weighing(OPEN)));
    look().expect("the first app").await.unwrap();
    assert!(look().is_none());
    // A Home that was asked while it was at rest knows already.
    let asked = tempfile::tempdir().unwrap();
    report_on(asked.path(), Some(weighing(REST)));
    assert!(before_an_app_weighing(asked.path(), || None).is_none());
}

#[tokio::test]
async fn a_day_keeps_only_the_openings_of_that_day() {
    let home = home_with_an_opening().await;
    look(home.path(), None);
    assert!(read_days(home.path())[0].open_ms.is_some());
    with_home(home.path(), |of| of.openings[0].day -= 1);
    std::fs::remove_file(days_path(home.path())).unwrap();
    look(home.path(), Some(weighing(REST)));
    let days = read_days(home.path());
    assert_eq!((days[0].open_ms, days[0].idle_mib), (None, Some(100.0)));
}

#[test]
fn a_home_that_was_removed_does_not_come_back_for_its_numbers() {
    let home = tempfile::tempdir().unwrap().keep();
    std::fs::remove_dir(&home).unwrap();
    look(&home, Some(weighing(REST)));
    assert!(!home.exists());
}

#[tokio::test]
async fn a_picture_that_nobody_waited_for_is_no_slow_opening() {
    let home = tempfile::tempdir().unwrap();
    press(home.path()).await;
    later(home.path(), Duration::from_millis(300));
    asked(home.path(), "id-1");
    // The person looked at something else, and comes back to the app that runs.
    later(home.path(), LEFT);
    press_as(home.path(), "id-1", "grant;dur=1.0, joined;dur=2.0").await;
    asked(home.path(), "id-1");
    assert_eq!(said(home.path(), "open", None).0.state, State::Unread);
    shown(home.path(), "id-1");
    // It was opened, and only the time in which somebody waited counts.
    let (row, line, _) = said(home.path(), "open", None);
    assert_eq!(row.readings, 1, "{line}");
    let waited = row.value.unwrap();
    assert!((300.0..ms(LEFT)).contains(&waited), "{line}");
    press(home.path()).await;
    shown(home.path(), "id-1");
    assert!(newest_shown_ms(home.path()).is_some());
}

#[test]
fn a_home_that_runs_an_app_is_never_shown_as_one_at_rest() {
    let home = tempfile::tempdir().unwrap();
    for busy in [OPEN, MODEL] {
        let (row, line, _) = said(home.path(), "idle", Some(busy));
        assert_eq!((row.value, row.state), (None, State::Unread));
        assert!(line.contains("not read yet: an app is running"), "{line}");
    }
    // What Home read at rest stays true while an app runs.
    for programs in [REST, OPEN, MODEL] {
        let (row, line, _) = said(home.path(), "idle", Some(programs));
        assert_eq!((row.value, row.state), (Some(100.0), State::Holds));
        assert!(line.contains("100 MiB"), "{line}");
    }
    let (row, line, _) = said(home.path(), "idle", None);
    assert_eq!((row.value, row.state), (None, State::Unread));
    assert!(line.contains("could not be read"), "{line}");
}

fn idle_of_days(home: &Path) -> Vec<Option<f64>> {
    let days = read_days(home);
    days.iter().map(|day| day.idle_mib).collect()
}

/// A Home whose app opened in one second, so that its day has something to keep.
async fn home_with_an_opening() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    press(home.path()).await;
    later(home.path(), Duration::from_secs(1));
    shown(home.path(), "id-1");
    home
}

#[tokio::test]
async fn a_day_keeps_no_memory_at_rest_that_was_read_before_it() {
    let home = home_with_an_opening().await;
    report_on(home.path(), Some(weighing(REST)));
    look(home.path(), Some(weighing(OPEN)));
    assert_eq!(idle_of_days(home.path()), [None]);
}

#[tokio::test]
async fn an_app_that_runs_later_leaves_the_day_its_memory_at_rest() {
    let home = home_with_an_opening().await;
    look(home.path(), Some(weighing(REST)));
    assert_eq!(idle_of_days(home.path()), [Some(100.0)]);
    look(home.path(), Some(weighing(OPEN)));
    assert_eq!(idle_of_days(home.path()), [Some(100.0)]);
}

#[tokio::test]
async fn an_opening_ends_with_its_first_picture() {
    let home = tempfile::tempdir().unwrap();
    let told = parse_server_timing(&press(home.path()).await);
    let names = told.iter().map(|step| step.name.as_str());
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["package", "runtime-running", "answer"]
    );

    let kept = || {
        with_home(home.path(), |of| {
            let openings = of.openings.iter().map(|one| one.opening.clone());
            openings.collect::<Vec<_>>()
        })
    };
    assert_eq!(kept()[0].shown_ms, None);
    shown(home.path(), "another app");
    assert_eq!(kept()[0].shown_ms, None);
    shown(home.path(), "id-1");
    let first = kept()[0].shown_ms.expect("the first picture ends it");
    assert!(first >= kept()[0].answered_ms);
    later(home.path(), Duration::from_secs(1));
    shown(home.path(), "notes");
    assert_eq!(kept()[0].shown_ms, Some(first));

    for _ in 0..KEPT_OPENINGS + 3 {
        press(home.path()).await;
    }
    assert_eq!(kept().len(), KEPT_OPENINGS);
}

#[test]
fn nothing_is_timed_outside_of_a_request() {
    let home = tempfile::tempdir().unwrap();
    step("package");
    opened(home.path(), "notes", "notes", ["notes".to_owned()]);
    assert!(with_home(home.path(), |of| of.openings.is_empty()));
}

#[test]
fn a_lost_limit_is_told_once_until_it_holds_again() {
    let home = tempfile::tempdir().unwrap();
    let rows = |value| vec![row(("idle", "Home", "MiB"), value, 250, 20, 1)];
    let told = |value| newly_lost(home.path(), &rows(value)).len();
    assert_eq!(told(Some(200.0)), 0);
    assert_eq!(told(Some(251.0)), 1);
    assert_eq!(told(Some(300.0)), 0);
    // Without a reading nobody knows that it holds again.
    assert_eq!(told(None), 0);
    assert_eq!(told(Some(260.0)), 0);
    assert_eq!(told(Some(249.0)), 0);
    assert_eq!(told(Some(251.0)), 1);
}

#[test]
fn days_are_kept_per_version_and_their_number_has_an_end() {
    let home = tempfile::tempdir().unwrap();
    let day = |day, version: &str, open| Day {
        day,
        version: version.into(),
        open_ms: Some(open),
        idle_mib: None,
    };
    remember(home.path(), day(1, "1.0.0", 300.0)).unwrap();
    remember(home.path(), day(1, "1.0.0", 310.0)).unwrap();
    remember(home.path(), day(1, "1.0.1", 320.0)).unwrap();
    assert_eq!(
        read_days(home.path()),
        [day(1, "1.0.0", 310.0), day(1, "1.0.1", 320.0)]
    );
    for number in 2..200 {
        remember(home.path(), day(number, "1.0.1", 1.0)).unwrap();
    }
    assert_eq!(read_days(home.path()).len(), KEPT_DAYS);
    std::fs::write(days_path(home.path()), "not a list").unwrap();
    assert!(read_days(home.path()).is_empty());
    remember(home.path(), day(9, "1.0.2", 1.0)).unwrap();
    assert_eq!(read_days(home.path()).len(), 1);
}

#[test]
fn a_person_reads_each_limit_and_a_script_its_exit_code() {
    let one = |limit, value, most| row((limit, "Title", "MiB"), value, most, 20, 1);
    let mut report = Report {
        version: "3.1.0".into(),
        desktop_pid: None,
        idle_now: false,
        rows: vec![one("open", Some(210.0), 500), one("helper", Some(3.3), 24)],
        steps: vec![Step {
            name: "package".into(),
            ms: 80.0,
        }],
        openings: Vec::new(),
        page_file_ms: Some((3.0, 40.0)),
        programs: vec![Program {
            name: "elastos".into(),
            bytes: 35 * 1024 * 1024,
            pid: None,
        }],
        start: Start {
            ready_ms: Some(700.0),
            steps: vec![Step {
                name: "wallet".into(),
                ms: 400.0,
            }],
        },
        before: Some(Day {
            day: today() - 2,
            version: "3.0.0".into(),
            open_ms: Some(380.0),
            idle_mib: None,
        }),
    };
    let (text, code) = told(&report);
    assert_eq!(code, 0);
    for part in [
        "210 MiB   at most 500 MiB",
        "3.3 MiB",
        "package",
        "35 MiB",
        "ready 700 ms after",
        "wallet",
        "With version 3.0.0, 2 days ago: an app opened in 380 ms",
    ] {
        assert!(text.contains(part), "{part:?} is missing in\n{text}");
    }
    report.rows[0] = one("open", Some(450.0), 500);
    assert!(told(&report).0.contains("little room"));
    assert_eq!(told(&report).1, 0);
    report.rows[1] = one("helper", None, 24);
    let (text, code) = told(&report);
    assert!(text.contains("no app is open"), "{text}");
    assert_eq!(code, 2);
    report.rows[0] = one("open", Some(501.0), 500);
    let (text, code) = told(&report);
    assert!(text.contains("LOST"), "{text}");
    assert_eq!(code, 1);
}

#[tokio::test]
async fn the_desktop_worker_is_reported_to_home_only_until_it_exits() {
    use axum::{middleware::from_fn, routing::post, Router};
    use tower::ServiceExt as _;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    assert!(report_on(home, Some(weighing(REST))).idle_now);
    let request = || {
        axum::http::Request::post("/")
            .body(axum::body::Body::empty())
            .unwrap()
    };
    let runtime = Router::new()
        .route(
            "/",
            post(|| async {
                note_compiled("desk-opening", true);
                note_worker("desk-opening", Some(42));
                assert_eq!(take_compiled("desk-opening"), Some(true));
                step("compiled");
            }),
        )
        .layer(from_fn(timed));
    let response = runtime.oneshot(request()).await.unwrap();
    let headers = response.headers().clone();
    assert_eq!(headers["x-elastos-worker-pid"], "42");

    let data = home.to_path_buf();
    let gateway = Router::new()
        .route(
            "/",
            post(move || async move {
                steps_of_runtime(&headers);
                opened(&data, "home-desk", "desk-opening", []);
            }),
        )
        .layer(from_fn(timed));
    let answer = gateway.oneshot(request()).await.unwrap();
    assert!(!answer.headers().contains_key("x-elastos-worker-pid"));
    with_home(home, |of| {
        let opening = &of.openings.back().unwrap().opening;
        assert_eq!(opening.worker_pid, Some(42));
        assert_eq!(opening.compiled, Some(true));
        assert_eq!(of.desktop_pid, Some(42));
        assert!(of.at_rest.is_none());
    });

    let mut desk = weighing(REST);
    desk.programs.push(Program {
        name: "elastos-component-worker".into(),
        bytes: 4 * 1024 * 1024,
        pid: Some(42),
    });
    before_an_app_weighing(home, move || Some(desk))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(idle_of_days(home), [Some(104.0)]);
    assert_eq!(report_on(home, None).desktop_pid, Some(42));
    let mut other = weighing(OPEN);
    other.programs[1].pid = Some(43);
    let busy = report_on(home, Some(other));
    assert!(!busy.idle_now);
    assert_eq!(busy.desktop_pid, None);
    assert!(with_home(home, |of| of.at_rest.is_none()));
    assert!(report_on(home, Some(weighing(REST))).idle_now);
}

/// Home looks at itself while it makes its apps ready. What that takes is not the
/// weight of an app, and nobody is told that an app has lost its limit.
#[tokio::test]
async fn a_program_that_compiles_is_no_helper_that_an_app_runs_in() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let look = |helpers: &[(u32, u64)]| {
        let mut weight = weighing(REST);
        weight
            .programs
            .extend(helpers.iter().map(|(pid, mib)| Program {
                name: "elastos-component-worker".into(),
                bytes: mib * 1024 * 1024,
                pid: Some(*pid),
            }));
        let rows = report_on(home, Some(weight)).rows;
        let lost = newly_lost(home, &rows).len();
        let row = rows.into_iter().find(|row| row.limit == "helper").unwrap();
        (row.value, row.readings, row.state, lost)
    };
    let nothing = (None, 0, State::Unread, 0);
    assert_eq!(look(&[(7, 110)]), nothing, "it compiles");
    press(home).await;
    with_home(home, |of| of.openings[0].opening.worker_pid = Some(9));
    let held = (Some(4.0), 1, State::Holds, 0);
    assert_eq!(look(&[(7, 110), (9, 4)]), held, "one compiles, one runs");
    // Home did not open what runs in this one. It is no compiler: it stays.
    let older = |of: &mut Readings| *of.helpers.get_mut(&7).unwrap() -= COMPILES * 2;
    with_home(home, older);
    let lost = (Some(110.0), 2, State::Lost, 1);
    assert_eq!(look(&[(7, 110), (9, 4)]), lost);
    // Another program can have the number of one that has ended.
    assert_eq!(look(&[(9, 4)]), held);
    assert_eq!(look(&[(7, 110), (9, 4)]), held);
}

#[tokio::test]
async fn opening_records_whether_worker_compiled_or_reused_prepared_code() {
    let home = tempfile::tempdir().unwrap();
    note_compiled("documents", true);
    note_compiled("second-window", false);
    note_worker("second-window", Some(65));
    note_worker("documents", Some(42));
    let pid_of = |id: &str| {
        let entries = WORKERS.lock().unwrap();
        entries.iter().find(|one| one.id == id).unwrap().pid
    };
    assert_eq!(pid_of("documents"), Some(42));
    assert_eq!(pid_of("second-window"), Some(65));
    assert_eq!(take_compiled("second-window"), Some(false));
    assert_eq!(take_compiled("documents"), Some(true));
    assert_eq!(take_compiled("documents"), None);
    note_compiled("documents", false);
    assert_eq!(take_compiled("documents"), Some(false));

    press_as(home.path(), "id-1", "compiled;dur=12.0, running;dur=2.0").await;
    press_as(home.path(), "id-2", "prepared;dur=0.1, running;dur=2.0").await;
    let compiled: Vec<Option<bool>> = with_home(home.path(), |of| {
        of.openings.iter().map(|one| one.opening.compiled).collect()
    });
    assert_eq!(compiled, vec![Some(true), Some(false)]);
}

#[tokio::test]
async fn painted_updates_shown_ms_once_after_frame_was_sent() {
    let home = tempfile::tempdir().unwrap();
    press(home.path()).await;
    later(home.path(), Duration::from_millis(50));
    shown(home.path(), "id-1");
    let sent = newest_shown_ms(home.path()).expect("shown sets initial time");
    later(home.path(), Duration::from_millis(40));
    painted(home.path(), "id-1");
    let after_paint = newest_shown_ms(home.path()).expect("painted updates shown_ms");
    assert!(
        after_paint >= sent + 35.0,
        "expected painted ({after_paint}) to advance past sent ({sent})"
    );
    later(home.path(), Duration::from_millis(200));
    painted(home.path(), "id-1");
    assert_eq!(
        newest_shown_ms(home.path()),
        Some(after_paint),
        "only the first paint updates shown_ms"
    );
}

#[tokio::test]
async fn a_prepared_opening_leaves_the_cold_limit_unread() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    press_as(home, "warm", "prepared;dur=2.0").await;
    later(home, Duration::from_millis(10));
    painted(home, "warm");
    let mut report = report_on(home, None);
    report
        .rows
        .retain(|row| matches!(row.limit.as_str(), "open" | "cold"));
    assert_eq!(report.rows[0].state, State::Holds);
    let (text, code) = told(&report);
    assert_eq!(code, 2);
    assert!(text.lines().any(|line| line.contains("Slowest cold start")
        && line.ends_with("not read yet: no cold app start since Home started")));
    assert_eq!(report.rows[1].state, State::Unread);
}

#[tokio::test]
async fn only_painted_cold_openings_decide_the_slowest_cold_start() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    press_as(home, "warm", "prepared;dur=2.0").await;
    later(home, Duration::from_secs(3));
    painted(home, "warm");
    press_as(home, "cold", "compiled;dur=2.0").await;
    later(home, Duration::from_secs(1));
    shown(home, "cold");
    let unread = said(home, "cold", None).0;
    assert_eq!(
        (unread.state, unread.value, unread.readings),
        (State::Unread, None, 0)
    );
    let report = || serde_json::to_value(report_on(home, None)).unwrap();
    assert_eq!(report()["openings"][1]["painted"], false);
    painted(home, "cold");
    assert_eq!(report()["openings"][1]["painted"], true);
    let slow = said(home, "cold", None).0;
    assert_eq!((slow.state, slow.readings), (State::Lost, 1));
    press_as(home, "fast", "compiled;dur=2.0").await;
    later(home, Duration::from_millis(10));
    painted(home, "fast");
    let both = said(home, "cold", None).0;
    assert_eq!((both.value, both.readings), (slow.value, 2));
}
