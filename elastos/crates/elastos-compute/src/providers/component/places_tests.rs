use super::*;

const MIB: usize = 1024 * 1024;

fn person(name: &str) -> Person {
    Some(name.into())
}

/// Opens an app, and lets every app that is asked rest with `holds` bytes.
fn opens(table: &mut Table, who: &str, app: &str, holds: usize) -> Result<u64, NoPlace> {
    let seat = table.enter(CapsuleId::new(app), person(who))?;
    settle(table, holds);
    match table.seats[&seat].refused {
        Some(why) => {
            table.leave(seat);
            Err(why)
        }
        None => {
            assert!(
                table.seats[&seat].runs(),
                "{app} neither runs nor is refused"
            );
            table.ready(seat);
            Ok(seat)
        }
    }
}

fn asked(table: &Table) -> Vec<u64> {
    let asked = |seat: &Seat| matches!(seat.at, At::Running { asked: true, .. });
    let mut asked: Vec<_> = table
        .seats
        .iter()
        .filter(|(_, seat)| asked(seat))
        .map(|(id, _)| *id)
        .collect();
    asked.sort();
    asked
}

/// Each process hears of its place, and each app that is asked rests.
fn settle(table: &mut Table, holds: usize) {
    loop {
        let new = |seat: &Seat| seat.runs() && !seat.ready;
        if let Some(seat) = table.seats.iter().find(|(_, seat)| new(seat)) {
            let seat = *seat.0;
            table.ready(seat);
        } else if let Some(seat) = asked(table).first() {
            table.rested(*seat, holds);
        } else {
            return within(table);
        }
        within(table);
    }
}

/// The two limits that hold at every moment, as they did before apps rested.
fn within(table: &Table) {
    let running = table.seats.values().filter(|seat| seat.runs()).count();
    let counted: usize = table.seats.values().map(Seat::counts).sum();
    assert!(running <= table.most, "{running} run");
    assert!(counted <= table.room(), "{} MiB", counted / MIB);
}

fn running(table: &Table, who: &str) -> usize {
    table.running_of(&person(who))
}

fn allowance(table: &Table, id: u64) -> usize {
    let At::Running { may, .. } = table.seats[&id].at else {
        panic!("app {id} has no place");
    };
    may
}

fn sixteen_apps() -> Table {
    let mut table = Table::new(16);
    for n in 0..16 {
        opens(&mut table, "one", &format!("app-{n}"), 0).unwrap();
    }
    assert_eq!(running(&table, "one"), 16);
    table
}

fn mixed_apps() -> (Table, Vec<u64>) {
    let mut table = Table::new(16);
    let apps: Vec<_> = (0..28)
        .map(|n| opens(&mut table, "one", &format!("app-{n}"), 6 * MIB).unwrap())
        .collect();
    assert_eq!(allowance(&table, apps[15]), 48 * MIB);
    assert_eq!(allowance(&table, apps[27]), 102 * MIB);
    (table, apps)
}

#[test]
fn a_small_growth_allowance_calls_for_another_idle_app_to_rest() {
    let (mut table, apps) = mixed_apps();
    let next = table
        .enter(CapsuleId::new("app-28"), person("one"))
        .unwrap();
    assert_eq!(asked(&table), [apps[15]]);
    table.rested(apps[15], 32 * MIB - 64 * 1024);
    assert_eq!(asked(&table), [apps[16]]);
    table.rested(apps[16], 6 * MIB);
    assert!(allowance(&table, next) >= 48 * MIB);
    within(&table);
}

#[test]
fn a_first_app_needs_more_than_one_page_beside_visible_apps() {
    let mut table = sixteen_apps();
    let extra = table.enter(CapsuleId::new("extra"), person("one")).unwrap();
    let idle = asked(&table)[0];
    table.leave(extra);
    table.rested(idle, 96 * MIB - 64 * 1024);
    for n in 1..16 {
        table.looked(&CapsuleId::new(format!("app-{n}")));
    }
    let next = table.enter(CapsuleId::new("next"), person("two")).unwrap();
    assert_eq!(asked(&table).len(), 1);
    let id = asked(&table)[0];
    assert!(table.seats[&id].now);
    table.rested(id, allowance(&table, id));
    assert!(asked(&table).is_empty());
    assert!(allowance(&table, next) >= 48 * MIB);
    within(&table);
}

#[test]
fn less_than_a_starting_place_after_every_rest_means_full() {
    let mut table = Table::new(1);
    opens(&mut table, "one", "a", 0).unwrap();
    assert_eq!(
        opens(&mut table, "two", "b", 48 * MIB + 1),
        Err(NoPlace::Full)
    );
}

#[test]
fn one_forced_rest_frees_the_most_room_even_at_the_growth_limit() {
    let (mut table, apps) = mixed_apps();
    for &id in &apps[..15] {
        table.leave(id);
    }
    for n in 28..31 {
        opens(&mut table, "one", &format!("app-{n}"), 0).unwrap();
    }
    table.looked(&CapsuleId::new("app-27"));
    for n in (15..31).filter(|&n| n != 27) {
        table.looked(&CapsuleId::new(format!("app-{n}")));
    }
    let next = table.enter(CapsuleId::new("next"), person("two")).unwrap();
    assert_eq!(asked(&table), [apps[15]]);
    table.rested(apps[15], allowance(&table, apps[15]));
    assert!(asked(&table).is_empty());
    assert_eq!(allowance(&table, next), 48 * MIB);
    within(&table);
}

#[test]
fn a_first_app_needs_two_rests_when_one_frees_too_little() {
    let mut table = Table::new(16);
    let apps: Vec<_> = (0..29)
        .map(|n| opens(&mut table, "one", &format!("app-{n}"), 24 * MIB).unwrap())
        .collect();
    for &id in &apps[19..] {
        table.works(id, true);
    }
    // Only 8 MiB is free. Each of the last two apps frees another 40 MiB.
    let next = table.enter(CapsuleId::new("next"), person("two")).unwrap();
    for &id in &apps[27..] {
        assert_eq!(asked(&table), [id]);
        assert!(table.seats[&id].now);
        assert_eq!(allowance(&table, id), 72 * MIB);
        table.insist(next);
        assert_eq!(asked(&table), [id]);
        table.rested(id, allowance(&table, id));
        within(&table);
    }
    assert!(asked(&table).is_empty());
    assert_eq!(allowance(&table, next), 72 * MIB);
}

fn rest_at_limit(table: &mut Table) {
    while let Some(&id) = asked(table).first() {
        table.rested(id, allowance(table, id));
        within(table);
    }
}

/// Every guest grows to its limit before its first rest. The next person
/// still gets a full place, without ending any guest.
#[test]
fn sixteen_large_apps_leave_room_for_another_person() {
    let mut table = sixteen_apps();
    let next = table.enter(CapsuleId::new("next"), person("two")).unwrap();
    rest_at_limit(&mut table);
    assert_eq!(table.seats[&next].refused, None);
    assert_eq!(allowance(&table, next), V2_GUEST_MEMORY);
    assert_eq!(table.seats.len(), 17);
}

#[test]
fn a_person_at_their_growth_limit_has_used_their_share_not_filled_home() {
    let mut table = sixteen_apps();
    let extra = table.enter(CapsuleId::new("extra"), person("one")).unwrap();
    rest_at_limit(&mut table);
    assert_eq!(table.seats[&extra].refused, Some(NoPlace::Share));
    table.leave(extra);
    let next = table.enter(CapsuleId::new("first"), person("two")).unwrap();
    rest_at_limit(&mut table);
    assert_eq!(allowance(&table, next), V2_GUEST_MEMORY);
}

#[test]
fn a_first_app_can_use_spare_room_beside_the_only_visible_app() {
    let mut table = Table::new(2);
    let a = opens(&mut table, "one", "a", 0).unwrap();
    let b = opens(&mut table, "one", "b", 0).unwrap();
    table.looked(&CapsuleId::new("b"));
    let own = table.enter(CapsuleId::new("c"), person("one")).unwrap();
    assert_eq!(asked(&table), [a]);
    table.rested(a, allowance(&table, a));
    table.leave(own);
    let next = table.enter(CapsuleId::new("next"), person("two")).unwrap();
    assert!(asked(&table).is_empty());
    assert!(table.seats[&b].runs());
    assert!(allowance(&table, next) > 0);
    within(&table);
}

#[test]
fn one_rest_makes_room_even_if_sixteen_large_apps_are_visible_or_working() {
    for visible in [true, false] {
        let mut table = Table::new(16);
        for n in 0..16 {
            let app = format!("app-{n}");
            let id = opens(&mut table, "one", &app, 0).unwrap();
            if visible {
                table.looked(&CapsuleId::new(app));
            } else {
                table.works(id, true);
            }
        }
        let next = table.enter(CapsuleId::new("next"), person("two")).unwrap();
        assert_eq!(asked(&table).len(), 1);
        let id = asked(&table)[0];
        assert!(table.seats[&id].now);
        let holds = allowance(&table, id);
        table.rested(id, holds);
        assert!(asked(&table).is_empty());
        assert_eq!(running(&table, "one"), 15);
        assert!(allowance(&table, next) > 0);
        within(&table);
    }
}

/// The memory of the process still counts when a guest that started in a
/// smaller place rests. Each new person can request one such rest.
#[test]
fn each_first_app_can_take_one_screen_and_rest_with_its_whole_allowance() {
    let mut table = Table::new(4);
    on_screens(&mut table, "one", &["a", "b", "c", "d"]);
    let mut started = Vec::new();
    for who in ["two", "three", "four"] {
        let next = table.enter(CapsuleId::new(who), person(who)).unwrap();
        assert_eq!(asked(&table).len(), 1);
        let id = asked(&table)[0];
        table.rested(id, 0);
        assert!(asked(&table).is_empty());
        assert!(allowance(&table, next) > 0);
        started.push(next);
        table.ready(next);
        table.looked(&CapsuleId::new(who));
        within(&table);
    }
    table.now += SEEN;
    for id in started {
        let holds = allowance(&table, id);
        table.rested(id, holds);
        within(&table);
    }
}

/// Forty apps of one person, one after the other: none is refused, and never
/// do more run, or hold more, than sixteen apps may.
#[test]
fn forty_apps_of_one_person_all_open() {
    let mut table = Table::new(16);
    let open: Vec<_> = (0..40)
        .map(|n| opens(&mut table, "one", &format!("app-{n}"), 3 * MIB).unwrap())
        .collect();
    // Each comes back when something comes for it, however late.
    for seat in open {
        if !table.seats[&seat].runs() {
            table.want(seat);
            settle(&mut table, 3 * MIB);
        }
        assert!(table.seats[&seat].runs());
    }
}

/// The app that was looked at the longest ago rests first, in the order in
/// which things happened.
#[test]
fn the_app_nobody_looked_at_for_longest_rests_first() {
    let mut table = Table::new(3);
    let seats: Vec<_> = ["a", "b", "c"]
        .map(|app| opens(&mut table, "one", app, 0).unwrap())
        .into();
    table.looked(&CapsuleId::new("a"));
    table.looked(&CapsuleId::new("c"));
    table.now += SEEN;
    table.enter(CapsuleId::new("d"), person("one")).unwrap();
    assert_eq!(asked(&table), [seats[1]]);
    table.rested(seats[1], 0);
    assert_eq!(
        asked(&table),
        [seats[0]],
        "one was not enough: it still counts its process"
    );
}

/// An app that is still being opened has nothing that could rest.
#[test]
fn an_app_that_is_being_opened_is_not_asked() {
    let mut table = Table::new(2);
    let first = table.enter(CapsuleId::new("a"), person("one")).unwrap();
    table.enter(CapsuleId::new("b"), person("two")).unwrap();
    let third = table.enter(CapsuleId::new("c"), person("three")).unwrap();
    assert!(asked(&table).is_empty());
    assert!(table.seats[&third].refused.is_none(), "it waits for them");
    table.ready(first);
    assert_eq!(asked(&table), [first]);
}

/// One person's apps fill Home. The next person's app opens, and so do more,
/// until both have as many running. After that each rests an app of their own.
#[test]
fn one_person_cannot_keep_the_places_of_the_next() {
    let mut table = Table::new(16);
    for n in 0..30 {
        opens(&mut table, "one", &format!("one-{n}"), MIB).unwrap();
    }
    let alone = running(&table, "one");
    assert!(alone > 8, "{alone}");
    for n in 0..12 {
        opens(&mut table, "two", &format!("two-{n}"), MIB).unwrap();
        let (one, two) = (running(&table, "one"), running(&table, "two"));
        assert!(two == n + 1 || one.abs_diff(two) <= 1, "{one} and {two}");
    }
    for n in 0..6 {
        let who = format!("visitor-{n}");
        opens(&mut table, &who, &who, MIB).unwrap();
        assert_eq!(running(&table, &who), 1);
    }
}

/// A person who opens without end is refused at their own share, while others
/// still open: a first app, and more.
#[test]
fn who_opens_without_end_is_refused_and_the_next_is_not() {
    let mut table = Table::new(16);
    let mut opened = 0;
    let why = loop {
        match opens(&mut table, "greedy", &format!("greedy-{opened}"), 8 * MIB) {
            Ok(_) => opened += 1,
            Err(why) => break why,
        }
        assert!(opened < 1000);
    };
    assert_eq!(why, NoPlace::Share);
    assert!(opened >= 40, "{opened}");
    for who in ["two", "three", "four"] {
        for n in 0..4 {
            opens(&mut table, who, &format!("{who}-{n}"), 8 * MIB).unwrap();
        }
    }
}

/// Apps at rest that hold very much leave no room. Then the next is refused at
/// once, and those that are open still come back, each with what it holds.
#[test]
fn an_app_at_rest_comes_back_also_when_there_is_no_room() {
    let mut table = Table::new(4);
    let mut open = Vec::new();
    let why = loop {
        let who = format!("person-{}", open.len());
        match opens(&mut table, &who, &who, V2_GUEST_MEMORY) {
            Ok(seat) => open.push(seat),
            Err(why) => break why,
        }
        assert!(open.len() < 9);
    };
    assert_eq!(why, NoPlace::Full);
    assert!(open.len() >= 3, "{}", open.len());
    for _ in 0..3 {
        for seat in &open {
            table.want(*seat);
            settle(&mut table, V2_GUEST_MEMORY);
            let At::Running { may, .. } = table.seats[seat].at else {
                panic!("it did not come back");
            };
            assert!(may >= table.seats[seat].holds, "less than it holds");
        }
    }
}

/// What comes while an app is on its way to rest is not forgotten.
#[test]
fn an_app_that_is_wanted_while_it_goes_to_rest_comes_back() {
    let mut table = Table::new(2);
    let first = opens(&mut table, "one", "a", 0).unwrap();
    opens(&mut table, "one", "b", 0).unwrap();
    table.enter(CapsuleId::new("c"), person("one")).unwrap();
    assert_eq!(asked(&table), [first]);
    table.want(first);
    settle(&mut table, 0);
    assert!(table.seats[&first].waits().is_some() || table.seats[&first].runs());
    for seat in table.seats.keys().copied().collect::<Vec<_>>() {
        table.ready(seat);
    }
    settle(&mut table, 0);
    assert!(table.seats[&first].runs());
}

/// An app got a place again, and its process has not heard of it yet. It is not
/// asked to rest in that moment: the question would find an app that rests, and
/// nobody would ever answer it.
#[test]
fn an_app_is_asked_only_after_it_knows_of_its_place() {
    let mut table = Table::new(2);
    let first = opens(&mut table, "one", "a", 0).unwrap();
    let second = opens(&mut table, "two", "b", 0).unwrap();
    let third = opens(&mut table, "three", "c", 0).unwrap();
    assert!(!table.seats[&first].runs() && !table.seats[&second].runs());
    table.want(first);
    table.rested(third, 0);
    assert!(table.seats[&first].runs());
    table.want(second);
    assert!(asked(&table).is_empty(), "it does not know yet");
    table.ready(first);
    assert_eq!(asked(&table), [first]);
}

/// An app that does not answer holds up nobody: the next one is asked.
#[test]
fn another_app_is_asked_when_the_first_does_not_answer() {
    let mut table = Table::new(2);
    let first = opens(&mut table, "one", "a", 0).unwrap();
    let second = opens(&mut table, "one", "b", 0).unwrap();
    let third = table.enter(CapsuleId::new("c"), person("one")).unwrap();
    assert_eq!(asked(&table), [first]);
    table.insist(third);
    assert_eq!(asked(&table), [first, second]);
    table.leave(second);
    assert!(table.seats[&third].runs(), "an end makes room as well");
}

/// Home gives an app that waits what it waits for, and a caller that is gone
/// leaves nothing behind.
#[tokio::test(start_paused = true)]
async fn a_place_goes_back_when_nobody_holds_it() {
    let places = Arc::new(Places::new(1));
    let open = |app: &str| places.open(CapsuleId::new(app), person(app));
    let first = open("a").await.unwrap();
    first.ready();
    let gone = tokio::time::timeout(Duration::from_millis(5), open("b")).await;
    assert!(gone.is_err());
    assert_eq!(places.table().seats.len(), 1);
    // It was asked to rest for that caller, and it goes on afterwards.
    first.asked_to_rest().await;
    first.rested(5 * MIB);
    first.want();
    assert_eq!(first.given().await, V2_GUEST_MEMORY);
    drop(first);
    assert!(places.table().seats.is_empty());
}

/// An app rested for a long time and wanted nothing. When something comes for
/// it, one app rests for it, and not every app that runs.
#[tokio::test(start_paused = true)]
async fn a_long_rest_does_not_make_an_app_impatient() {
    let places = Arc::new(Places::new(4));
    let mut open = Vec::new();
    for app in ["a", "b", "c", "d"] {
        let place = places.open(CapsuleId::new(app), person("one")).await;
        open.push(place.unwrap());
        open[open.len() - 1].ready();
    }
    let (fifth, ()) = tokio::join!(places.open(CapsuleId::new("e"), person("one")), async {
        for first in &open[..2] {
            first.asked_to_rest().await;
            first.rested(0);
        }
    });
    let fifth = fifth.unwrap();
    fifth.ready();
    let given = open[0].given();
    tokio::pin!(given);
    let long = tokio::time::timeout(Duration::from_secs(600), &mut given).await;
    assert!(long.is_err(), "it wanted no place");
    open[0].want();
    assert_eq!(asked(&places.table()), [open[2].seat]);
    // One that does not answer is still not the only one that is asked.
    let wait = tokio::time::timeout(INSIST + Duration::from_millis(5), &mut given).await;
    assert!(wait.is_err());
    assert_eq!(asked(&places.table()), [open[2].seat, open[3].seat]);
    open[2].rested(0);
    assert_eq!(given.await, V2_GUEST_MEMORY);
}

/// The app that runs has no time to make room. The wait ends, and the refusal
/// says that, and not that this Home is full: a later try can work.
#[tokio::test(start_paused = true)]
async fn a_start_does_not_wait_for_ever() {
    let places = Arc::new(Places::new(1));
    let first = places
        .open(CapsuleId::new("a"), person("one"))
        .await
        .unwrap();
    let began = tokio::time::Instant::now();
    let second = places.open(CapsuleId::new("b"), person("two")).await;
    assert_eq!(second.err(), Some(NoPlace::Busy));
    let waited = began.elapsed();
    assert!(
        waited >= START_WAIT && waited < START_WAIT + INSIST,
        "{waited:?}"
    );
    drop(first);
}

/// Opens these apps of one person, and each is on a screen.
fn on_screens(table: &mut Table, who: &str, apps: &[&str]) {
    for app in apps {
        opens(table, who, app, 0).unwrap();
        table.looked(&CapsuleId::new(*app));
    }
}

/// An app that a person sees, and one that is at work, go on. Another one is
/// asked. When none is left to ask, whoever wants a place waits.
#[test]
fn an_app_on_a_screen_or_at_work_is_left_alone() {
    let mut table = Table::new(3);
    let works = opens(&mut table, "one", "a", 0).unwrap();
    let seen = opens(&mut table, "one", "b", 0).unwrap();
    let other = opens(&mut table, "one", "c", 0).unwrap();
    table.enter(CapsuleId::new("d"), person("one")).unwrap();
    assert_eq!(asked(&table), [works]);
    table.looked(&CapsuleId::new("b"));
    table.works(works, true);
    assert_eq!(asked(&table), [other]);
    table.rested(other, 0);
    assert!(asked(&table).is_empty(), "one is seen and one works");
    table.works(works, false);
    assert_eq!(asked(&table), [works], "its work is done");
    table.rested(works, 0);
    assert!(table.seats[&seen].runs());
    assert_eq!(running(&table, "one"), 2);
}

/// A page with a larger screen asks once and waits long for something new. The
/// screen itself knows whether somebody looks, for as long as they do.
#[test]
fn an_app_with_a_larger_screen_is_left_alone_while_somebody_looks() {
    let mut table = Table::new(2);
    let seen = opens(&mut table, "one", "a", 0).unwrap();
    let other = opens(&mut table, "one", "b", 0).unwrap();
    let (looks, shown) = watch::channel(Work::Shown);
    table.seats.get_mut(&seen).unwrap().shown = Some(shown);
    table.now += 10 * SEEN;
    table.enter(CapsuleId::new("c"), person("one")).unwrap();
    assert_eq!(asked(&table), [other]);
    table.rested(other, 0);
    table.enter(CapsuleId::new("d"), person("one")).unwrap();
    assert_ne!(asked(&table), [seen]);
    looks.send_replace(Work::Hidden);
    table.balance();
    let next = asked(&table);
    assert!(next.contains(&seen), "nobody looks any more: {next:?}");
}

/// Nobody could be asked for a long time. That does not make more apps rest
/// than are needed, once they can.
#[test]
fn a_wait_for_apps_on_a_screen_does_not_make_all_of_them_rest() {
    let mut table = Table::new(4);
    on_screens(&mut table, "one", &["a", "b", "c", "d"]);
    let fifth = table.enter(CapsuleId::new("e"), person("one")).unwrap();
    for _ in 0..4 {
        table.insist(fifth);
    }
    assert!(asked(&table).is_empty());
    table.now += SEEN;
    table.insist(fifth);
    assert_eq!(asked(&table).len(), 1);
}

/// All places of one person are on screens. Somebody else's first app still
/// opens. Their second one takes no screen away, and neither does a first app
/// where everybody has only one.
#[test]
fn only_a_first_app_takes_a_place_from_somebody_with_several() {
    let mut table = Table::new(4);
    on_screens(&mut table, "one", &["a", "b", "c", "d"]);
    let own = table.enter(CapsuleId::new("own"), person("one")).unwrap();
    assert!(asked(&table).is_empty(), "their own next app waits");
    table.leave(own);
    on_screens(&mut table, "two", &["first"]);
    assert_eq!(running(&table, "two"), 1);
    table
        .enter(CapsuleId::new("second"), person("two"))
        .unwrap();
    assert!(asked(&table).is_empty());

    let mut table = Table::new(2);
    on_screens(&mut table, "one", &["a"]);
    on_screens(&mut table, "two", &["b"]);
    table.enter(CapsuleId::new("c"), person("three")).unwrap();
    assert!(asked(&table).is_empty());
}

/// All places of one person are on screens. Somebody else's first app rests
/// one of them. That process still counts, but a second screen is not taken.
#[test]
fn a_first_app_rests_one_visible_app_not_two() {
    let mut table = Table::new(4);
    on_screens(&mut table, "one", &["a", "b", "c", "d"]);
    let first = table.enter(CapsuleId::new("first"), person("two")).unwrap();
    assert_eq!(asked(&table).len(), 1, "one visible app is asked");
    let rested = asked(&table)[0];
    table.rested(rested, 0);
    assert!(
        asked(&table).is_empty(),
        "one rest is enough: a second screen stays"
    );
    assert!(table.seats[&first].runs(), "the first app still opens");
    let resting = table
        .seats
        .values()
        .filter(|seat| matches!(seat.at, At::Resting { .. }))
        .count();
    assert_eq!(resting, 1);
}

/// A person comes back to an app at rest. Looking at it is enough.
#[test]
fn an_app_at_rest_goes_on_when_somebody_looks_at_it() {
    let mut table = Table::new(2);
    let first = opens(&mut table, "one", "a", 0).unwrap();
    opens(&mut table, "one", "b", 0).unwrap();
    opens(&mut table, "one", "c", 0).unwrap();
    assert!(!table.seats[&first].runs());
    table.looked(&CapsuleId::new("a"));
    settle(&mut table, 0);
    assert!(table.seats[&first].runs());
}

/// Every app that runs is on a screen. When a person leaves one, the next app
/// gets in at that moment, and not only when Home asks again.
#[tokio::test(start_paused = true)]
async fn an_app_that_leaves_the_screen_makes_room() {
    let places = Arc::new(Places::new(3));
    let mut open = Vec::new();
    for app in ["a", "b", "c"] {
        let place = places.open(CapsuleId::new(app), person("one")).await;
        open.push(place.unwrap());
        open[open.len() - 1].ready();
        places.looked(&CapsuleId::new(app));
    }
    let began = Instant::now();
    let (fourth, ()) = tokio::join!(places.open(CapsuleId::new("d"), person("one")), async {
        for place in &open[..2] {
            assert!(!place.asked_to_rest().await, "it may finish its work");
            place.rested(0);
        }
    });
    assert!(fourth.is_ok());
    let waited = began.elapsed();
    assert!(waited >= SEEN && waited < INSIST, "{waited:?}");
}
