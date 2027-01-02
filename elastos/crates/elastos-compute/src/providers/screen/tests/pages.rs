//! Two independent cursors on the same run. Neither page follows input locally here.

use super::*;

mod poll;

struct Page<'a> {
    screen: &'a AppScreen,
    name: &'static str,
    after: u64,
}

impl Page<'_> {
    async fn look(&mut self) -> serde_json::Value {
        let view = self
            .screen
            .look_window(0, self.after, Duration::ZERO, Some(self.name))
            .await
            .unwrap();
        self.after = view["revision"].as_u64().unwrap();
        view["windows"][0]["elements"].clone()
    }

    fn send(&self, what: Happening) -> Answered<serde_json::Value> {
        let event = PageSays::Did {
            window: 0,
            seen: self.after,
            what,
        };
        self.screen.hear_in(self.name, vec![event]).remove(0)
    }
}

const START: &str = "https://example.org/";

fn controls() -> Vec<Element> {
    shown(START, false, "Today", 1)
}

fn shown(address: &str, back: bool, day: &str, seats: i64) -> Vec<Element> {
    let form = Body::Form(Form {
        label: "Trip".into(),
        send_label: "Go".into(),
        enabled: true,
    });
    let address = Body::Field(Field {
        label: "Address".into(),
        kind: FieldKind::WebAddress,
        value: address.into(),
        hint: String::new(),
        max_bytes: 256,
        enabled: true,
        required: true,
        problem: String::new(),
        tells: Tells::OnSend,
    });
    let toggle = Body::Toggle(Toggle {
        label: "Return".into(),
        on: back,
        enabled: true,
    });
    let choice = Body::Choice(Choice {
        label: "Day".into(),
        look: ChoiceLook::Menu,
        options: ["Today", "Tomorrow"]
            .map(|day| OptionRow {
                key: day.into(),
                label: day.into(),
                detail: String::new(),
                icon: None,
            })
            .to_vec(),
        chosen: vec![day.into()],
        many: false,
        enabled: true,
    });
    let slider = Body::Slider(Slider {
        label: "Seats".into(),
        value: seats,
        least: 1,
        most: 5,
        step: 1,
        enabled: true,
    });
    let mut all = vec![element("trip", form)];
    for (id, body) in [
        ("address", address),
        ("return", toggle),
        ("day", choice),
        ("seats", slider),
    ] {
        let mut child = element(id, body);
        child.parent = Some("trip".into());
        all.push(child);
    }
    all
}

async fn pages(desk: &Desk) -> (Page<'_>, Page<'_>) {
    desk.present(controls()).await;
    let page = |name| Page {
        screen: desk.screen.as_ref(),
        name,
        after: 0,
    };
    let (mut wide, mut phone) = (page("desk"), page("phone"));
    assert_eq!(wide.look().await, phone.look().await);
    (wide, phone)
}

fn typed(text: &str) -> Happening {
    Happening::Typed("address".into(), text.into())
}

async fn one_change(what: Happening, index: usize, result: Vec<Element>) {
    let desk = desk();
    let (mut wide, mut phone) = pages(&desk).await;
    let before = phone.after;
    let answer = wide.send(what.clone()).unwrap();
    assert!(desk.screen.is_newer(before));
    assert_eq!(desk.seen(), before + 1);
    assert_eq!(desk.present(result.clone()).await, before + 1);
    let changed = phone.look().await;
    assert_eq!(changed, json!([result[index]]));
    assert_eq!(wide.look().await, changed);
    assert_eq!(answer["revision"], phone.after);
    // Repeating an accepted value needs a receipt but no new view.
    let again = phone.send(what).unwrap();
    assert_eq!(again["revision"], phone.after);
    assert!(!desk.screen.is_newer(phone.after));
}

#[tokio::test]
async fn switch_reaches_the_other_page() {
    let switch = Happening::Toggled("return".into(), true);
    one_change(switch, 2, shown(START, true, "Today", 1)).await;
}

#[tokio::test]
async fn choice_reaches_the_other_page() {
    let pick = Happening::Chosen("day".into(), vec!["Tomorrow".into()]);
    one_change(pick, 3, shown(START, false, "Tomorrow", 1)).await;
}

#[tokio::test]
async fn slider_reaches_the_other_page() {
    let slide = Happening::Slid("seats".into(), 4);
    one_change(slide, 4, shown(START, false, "Today", 4)).await;
}

#[tokio::test]
async fn text_reaches_the_other_page_without_an_app_edit() {
    // Home owns these prompts. Neither kind can enter a sealed screen.
    for kind in ["password", "passphrase"] {
        let mut field = json!(controls()[1]);
        field["body"]["field"]["kind"] = json!(kind);
        assert!(serde_json::from_value::<Element>(field).is_err());
    }
    let url = "https://example.com/";
    one_change(typed(url), 1, shown(url, false, "Today", 1)).await;
}

/// The app is slow: it answers the first words when the last ones are here.
#[tokio::test]
async fn an_answer_to_the_first_words_leaves_the_last_ones() {
    let desk = desk();
    let (mut wide, mut phone) = pages(&desk).await;
    wide.send(typed("first")).unwrap();
    assert_eq!(desk.heard().await, [typed("first")]);
    let answer = |address: &str, back: bool, problem: &str, enabled: bool| {
        let mut screen = shown(address, back, "Today", 1);
        let Body::Field(field) = &mut screen[1].body else {
            unreachable!()
        };
        (field.problem, field.enabled) = (problem.into(), enabled);
        screen
    };

    // Meanwhile the person writes on, and turns the switch on.
    wide.send(typed("second")).unwrap();
    wide.send(Happening::Toggled("return".into(), true))
        .unwrap();
    desk.present(answer("first", false, "Is that all?", false))
        .await;
    let now = json!(answer("second", true, "Is that all?", false)[1..3]);
    for page in [&mut wide, &mut phone] {
        assert_eq!(page.look().await, now);
    }

    // The app has heard it all. What it writes now is its own word.
    let last = [typed("second"), Happening::Toggled("return".into(), true)];
    assert_eq!(desk.all_heard().await, last);
    desk.present(answer("", false, "", true)).await;
    let now = json!(answer("", false, "", true)[1..3]);
    assert_eq!(phone.look().await, now);
    assert_eq!(wide.look().await, now);

    // Words for a field that asks for something else now are not put there.
    wide.send(typed("third")).unwrap();
    let mut other = answer("", false, "", true);
    let Body::Field(field) = &mut other[1].body else {
        unreachable!()
    };
    field.label = "Your name".into();
    desk.present(other.clone()).await;
    assert_eq!(phone.look().await, json!([other[1]]));
}

/// The phone opens something, and the app gives its new screen the keyboard.
#[tokio::test]
async fn the_keyboard_goes_only_to_the_page_where_the_person_did_something() {
    let desk = desk();
    let (wide, phone) = pages(&desk).await;
    phone.send(trip("phone", false, "Today", 1)).unwrap();
    let focus = Call::Focus {
        window: 0,
        id: "seats".into(),
    };
    desk.call(focus).await.unwrap();
    let look = |page: &Page<'_>| {
        let look = desk
            .screen
            .look_window(0, page.after, Duration::ZERO, Some(page.name));
        async { look.await.unwrap()["windows"][0]["focus"].clone() }
    };
    assert_eq!(look(&phone).await, "seats");
    assert!(look(&wide).await.is_null());
}

fn trip(address: &str, back: bool, day: &str, seats: i64) -> Happening {
    let values = [
        ("address", Value::Text(address.into())),
        ("return", Value::On(back)),
        ("day", Value::Chosen(vec![day.into()])),
        ("seats", Value::Number(seats)),
    ];
    Happening::FormSent(
        "trip".into(),
        values
            .into_iter()
            .map(|(id, value)| FormValue {
                id: id.into(),
                value,
            })
            .collect(),
    )
}

#[tokio::test]
async fn forms_arrive_whole_or_leave_every_value_alone() {
    let desk = desk();
    let (mut wide, mut phone) = pages(&desk).await;
    let before = phone.after;
    let first = trip("one", true, "Tomorrow", 4);
    let last = trip("two", false, "Today", 2);
    let receipt = wide.send(first.clone()).unwrap();
    let sent = shown("one", true, "Tomorrow", 4);
    assert_eq!(wide.look().await, json!(sent[1..]));
    assert_eq!(wide.after, before + 1);
    assert_eq!(receipt["revision"], wide.after);
    assert!(phone.send(trip("bad", false, "Today", 9)).is_err());
    assert_eq!(desk.seen(), wide.after);
    assert_eq!(desk.look(0).await["windows"][0]["elements"], json!(sent));
    let receipt = phone.send(last.clone()).unwrap();
    let sent = shown("two", false, "Today", 2);
    assert_eq!(phone.look().await, json!(sent[1..]));
    assert_eq!(wide.look().await, json!(sent[1..]));
    assert_eq!(phone.after, before + 2);
    assert_eq!(receipt["revision"], phone.after);
    assert_eq!(desk.all_heard().await, [first, last]);
}

#[tokio::test]
async fn a_slow_page_can_send_last_from_the_same_field() {
    let desk = desk();
    let (mut wide, mut phone) = pages(&desk).await;
    wide.send(typed("one")).unwrap();
    let delayed = wide.look().await;
    phone.send(typed("two")).unwrap();
    assert_eq!(delayed[0]["body"]["field"]["value"], "one");
    let latest = phone.look().await;
    assert_eq!(latest[0]["body"]["field"]["value"], "two");
    assert_eq!(wide.look().await, latest);
    assert_eq!(wide.after, phone.after);
}

#[tokio::test]
async fn a_sleeping_page_catches_up_once_after_several_changes() {
    let desk = desk();
    let (wide, mut phone) = pages(&desk).await;
    let mut news = desk.screen.revision.subscribe();
    wide.send(typed("first")).unwrap();
    assert!(news.has_changed().unwrap());
    assert_eq!(*news.borrow_and_update(), phone.after + 1);
    wide.send(Happening::Toggled("return".into(), true))
        .unwrap();
    wide.send(typed("last")).unwrap();
    let fresh = desk.look(0).await;
    let all = &fresh["windows"][0]["elements"];
    assert_eq!(phone.look().await, json!([all[1], all[2]]));
    assert_eq!(all[1]["body"]["field"]["value"], "last");
    assert_eq!(all[2]["body"]["toggle"]["on"], true);
    assert_eq!(phone.look().await, json!([]));
}

#[tokio::test]
async fn lock_ends_both_pages_and_other_runs_stay_separate() {
    let original = desk();
    let (wide, phone) = pages(&original).await;
    let waiting = original.screen.look(phone.after, LONGEST_LOOK);
    let lock = async {
        wide.send(typed("only here")).unwrap();
        assert!(original.screen.is_newer(phone.after));
        original.screen.close();
    };
    // The edit wakes the reader, but Home locks before it reads the view.
    let (answer, ()) = tokio::join!(biased; waiting, lock);
    assert!(answer.is_none());
    assert!(original.screen.inner().windows.is_empty());
    for page in [wide, phone] {
        assert!(page.send(typed("late")).is_err());
        assert!(page.screen.look(page.after, Duration::ZERO).await.is_none());
        assert!(page.screen.look(0, Duration::ZERO).await.is_none());
    }
    for (person, run) in [("person:me", "run-2"), ("person:else", "run-1")] {
        let mut other = desk();
        let who = Who {
            person: Some(person.into()),
            run: run.into(),
            sign_in: None,
        };
        other.screen = AppScreen::new(who, other.home.clone());
        other.present(controls()).await;
        let fresh = other.look(0).await;
        assert_eq!(fresh["windows"][0]["elements"], json!(controls()));
    }
}

#[tokio::test]
async fn a_slow_draw_keeps_the_next_edit_and_the_apps_problem() {
    for incremental in [false, true] {
        let desk = desk();
        let (wide, mut phone) = pages(&desk).await;
        wide.send(typed("first")).unwrap();
        assert_eq!(desk.heard().await, [typed("first")]);
        let receipt = wide.send(typed("second")).unwrap();
        let mut old = shown("first", false, "Today", 1);
        let Body::Field(field) = &mut old[1].body else {
            unreachable!()
        };
        field.problem = "Check this address".into();
        if incremental {
            desk.call(Call::Change {
                window: 0,
                edits: vec![Edit::Put(old.remove(1))],
            })
            .await
            .unwrap();
        } else {
            desk.present(old).await;
        }
        let changed = phone.look().await;
        assert!(phone.after > receipt["revision"].as_u64().unwrap());
        assert_eq!(changed[0]["body"]["field"]["value"], "second");
        assert_eq!(changed[0]["body"]["field"]["problem"], "Check this address");
        assert_eq!(desk.heard().await, [typed("second")]);
        // A correction once the app has the edit still counts.
        desk.present(controls()).await;
        assert_eq!(phone.look().await[0]["body"]["field"]["value"], START);
    }
}

#[tokio::test]
async fn a_waiting_form_stays_whole_and_does_not_refill_after_send() {
    let desk = desk();
    let (wide, mut phone) = pages(&desk).await;
    let sent = trip("desk", true, "Tomorrow", 4);
    wide.send(sent.clone()).unwrap();
    desk.present(controls()).await;
    let result = shown("desk", true, "Tomorrow", 4);
    assert_eq!(phone.look().await, json!(result[1..]));
    assert_eq!(desk.heard().await, [sent]);
    desk.present(controls()).await;
    assert_eq!(phone.look().await, json!(controls()[1..]));
}

#[tokio::test]
async fn a_change_cannot_restore_a_revoked_picture_while_input_waits() {
    let desk = desk();
    desk.allowed.files.lock().unwrap().insert("g1".into());
    let mut screen = controls();
    screen.push(image("g1"));
    desk.present(screen).await;
    desk.does(typed("hi")).unwrap();
    let picture = Picture::File("g1".into());
    assert!(desk.screen.shows_picture(&picture));
    desk.allowed.files.lock().unwrap().remove("g1");
    desk.screen.grant_ended("g1", true);
    let change = |edit| Call::Change {
        window: 0,
        edits: vec![edit],
    };
    let add = || change(Edit::Put(go()));
    assert_eq!(why(desk.call(add()).await), Why::Invalid);
    assert!(!desk.screen.shows_picture(&picture));
    desk.call(change(Edit::Remove("cat".into()))).await.unwrap();
    desk.call(add()).await.unwrap();
    assert_eq!(desk.heard().await, [typed("hi")]);
}

fn large_screen() -> Vec<Element> {
    let mut screen = shown("", false, "Today", 1);
    let Body::Field(field) = &mut screen[1].body else {
        unreachable!()
    };
    field.kind = FieldKind::Lines;
    field.max_bytes = MAX_LINES as u32;
    let text = "x".repeat(62 * 1024);
    screen.extend((0..8).map(|n| element(&format!("p{n}"), words(&text))));
    screen
}

#[tokio::test]
async fn a_slow_draw_that_fits_can_still_arrive_when_the_edit_would_overflow_it() {
    let desk = desk();
    let screen = large_screen();
    desk.present(screen.clone()).await;
    let edit = typed(&"y".repeat(20 * 1024));
    desk.does(edit.clone()).unwrap();
    check_screen(&desk.screen.inner().windows[&0].elements).unwrap();
    desk.present(screen).await;
    let view = desk.look(0).await;
    assert_eq!(
        view["windows"][0]["elements"][1]["body"]["field"]["value"],
        ""
    );
    assert_eq!(desk.heard().await, [edit]);
}

#[tokio::test]
async fn a_slow_draw_keeps_a_waiting_switch_when_the_next_edit_overflows() {
    let desk = desk();
    let screen = large_screen();
    desk.present(screen.clone()).await;
    let toggle = Happening::Toggled("return".into(), true);
    let edit = typed(&"y".repeat(20 * 1024));
    desk.does(toggle.clone()).unwrap();
    desk.does(edit.clone()).unwrap();
    desk.present(screen.clone()).await;
    let view = desk.look(0).await;
    let shown = &view["windows"][0]["elements"];
    assert_eq!(shown[2]["body"]["toggle"]["on"], true);
    assert_eq!(shown[1]["body"]["field"]["value"], "");
    assert_eq!(
        desk.screen.inner().windows[&0].before_input.as_ref(),
        Some(&screen)
    );
    assert_eq!(desk.heard().await, [toggle, edit]);
}

#[tokio::test]
async fn a_slow_change_checks_the_apps_screen_before_adding_waiting_input() {
    for grow in [false, true] {
        let desk = desk();
        let mut screen = large_screen();
        let extra = if grow {
            screen.pop().unwrap()
        } else {
            element("note", words("Still here"))
        };
        desk.present(screen.clone()).await;
        let edit = typed(&"y".repeat(20 * 1024));
        desk.does(edit.clone()).unwrap();
        let mut visible = screen.clone();
        if grow {
            follow(&mut visible, &edit);
        }
        assert_eq!(desk.look(0).await["windows"][0]["elements"], json!(visible));
        let add = |element| Call::Change {
            window: 0,
            edits: vec![Edit::Put(element)],
        };
        desk.call(add(extra.clone())).await.unwrap();
        screen.push(extra);
        assert_eq!(desk.look(0).await["windows"][0]["elements"], json!(screen));
        let too_big = add(element("extra", words(&"x".repeat(20 * 1024))));
        assert_eq!(why(desk.call(too_big).await), Why::Invalid);
        assert_eq!(desk.heard().await, [edit]);
    }
}

#[tokio::test]
async fn a_slow_change_keeps_the_delivered_batch_when_the_next_edit_wont_fit() {
    let desk = desk();
    let mut screen = large_screen();
    let last = screen.pop().unwrap();
    desk.present(screen.clone()).await;
    let first = vec![typed("heard"); MAX_EVENTS];
    for edit in &first {
        desk.does(edit.clone()).unwrap();
    }
    let waiting = typed(&"y".repeat(20 * 1024));
    desk.does(waiting.clone()).unwrap();
    desk.present(screen).await;
    assert_eq!(desk.heard().await, first);
    desk.call(Call::Change {
        window: 0,
        edits: vec![Edit::Put(last)],
    })
    .await
    .unwrap();
    let view = desk.look(0).await;
    assert_eq!(
        view["windows"][0]["elements"][1]["body"]["field"]["value"],
        "heard"
    );
    assert_eq!(desk.heard().await, [waiting]);
}

/// More is waiting than one answer holds. The app has the words with the first
/// one, and changes something else on its screen.
#[tokio::test]
async fn words_for_a_field_that_was_switched_off_stay_when_they_come_in_two_answers() {
    let desk = desk();
    let mut screen = controls();
    screen.push(go());
    desk.present(screen.clone()).await;
    for _ in 1..MAX_EVENTS {
        desk.does(typed("cust")).unwrap();
    }
    desk.does(typed("custom")).unwrap();
    let waiting = Happening::Toggled("return".into(), true);
    desk.does(waiting.clone()).unwrap();
    let Body::Field(field) = &mut screen[1].body else {
        unreachable!()
    };
    field.enabled = false;
    desk.present(screen.clone()).await;
    assert_eq!(desk.heard().await.len(), MAX_EVENTS);

    let mut label = screen.last().unwrap().clone();
    let Body::Button(button) = &mut label.body else {
        unreachable!()
    };
    button.label = "Went".into();
    desk.call(Call::Change {
        window: 0,
        edits: vec![Edit::Put(label)],
    })
    .await
    .unwrap();
    let view = desk.look(0).await;
    let shown = &view["windows"][0]["elements"];
    assert_eq!(shown[1]["body"]["field"]["value"], "custom");
    assert_eq!(shown[2]["body"]["toggle"]["on"], true);
    assert_eq!(desk.heard().await, [waiting]);
}

#[tokio::test]
async fn an_overflowing_edit_keeps_earlier_controls_in_the_delivered_batch() {
    let desk = desk();
    let mut screen = large_screen();
    screen.push(go());
    desk.present(screen.clone()).await;
    let toggle = Happening::Toggled("return".into(), true);
    let mut batch = vec![toggle.clone()];
    batch.resize(MAX_EVENTS - 1, typed("y"));
    batch.push(typed(&"y".repeat(20 * 1024)));
    for event in &batch {
        desk.does(event.clone()).unwrap();
    }
    let waiting = Happening::Chosen("day".into(), vec!["Tomorrow".into()]);
    desk.does(waiting.clone()).unwrap();
    assert_eq!(desk.heard().await, batch);

    // The app accepts the switch and changes only the text.
    follow(&mut screen, &toggle);
    follow(&mut screen, &typed("short"));
    desk.call(Call::Change {
        window: 0,
        edits: vec![Edit::Put(screen[1].clone())],
    })
    .await
    .unwrap();
    follow(&mut screen, &waiting);
    assert_eq!(desk.look(0).await["windows"][0]["elements"], json!(screen));
    assert_eq!(desk.heard().await, [waiting]);
}

async fn queued_words_stay_out(change: fn(&mut Field)) {
    let desk = desk();
    let (wide, mut phone) = pages(&desk).await;
    wide.send(typed("long address")).unwrap();
    let mut next = shown("", false, "Today", 1);
    let Body::Field(field) = &mut next[1].body else {
        unreachable!()
    };
    change(field);
    desk.present(next).await;
    assert_eq!(phone.look().await[0]["body"]["field"]["value"], "");
    desk.present(controls()).await;
    assert_eq!(phone.look().await[0]["body"]["field"]["value"], START);
}

#[tokio::test]
async fn queued_words_stay_out_of_a_replacement_field() {
    queued_words_stay_out(|field| field.label = "Code".into()).await;
}

#[tokio::test]
async fn queued_words_stay_out_of_a_shorter_field() {
    queued_words_stay_out(|field| field.max_bytes = 4).await;
}

/// The app hears them, and its own copy of the screen follows them. If Home left
/// them out here, an app that keeps them would never send the field again.
#[tokio::test]
async fn queued_words_stay_in_a_field_that_was_switched_off_until_the_app_answers() {
    let desk = desk();
    let (wide, mut phone) = pages(&desk).await;
    wide.send(typed("long address")).unwrap();
    let mut next = shown("", false, "Today", 1);
    let Body::Field(field) = &mut next[1].body else {
        unreachable!()
    };
    field.enabled = false;
    desk.present(next.clone()).await;
    assert_eq!(
        phone.look().await[0]["body"]["field"]["value"],
        "long address"
    );
    assert_eq!(desk.heard().await, [typed("long address")]);
    desk.present(next).await;
    assert_eq!(phone.look().await[0]["body"]["field"]["value"], "");
}

#[tokio::test]
async fn a_press_cannot_be_repeated() {
    let desk = desk();
    let seen = desk.present(vec![go()]).await;
    let press = Happening::Pressed("go".into());
    let repeat = PageSays::Repeat {
        window: 0,
        seen,
        what: press.clone(),
    };
    assert_eq!(
        why(desk.screen.hear_in("desk", vec![repeat]).remove(0)),
        Why::Invalid
    );
    assert!(desk.heard().await.is_empty());
    desk.does(press.clone()).unwrap();
    assert_eq!(desk.heard().await, [press]);
}

#[tokio::test]
async fn repeating_a_lost_reply_cannot_replace_a_later_edit() {
    let desk = desk();
    let (wide, phone) = pages(&desk).await;
    let repeat = || {
        let said = json!({"repeat": {"window": 0, "seen": wide.after, "what": typed("desk")}});
        let event = serde_json::from_value(said).unwrap();
        wide.screen.hear_in(wide.name, vec![event]).remove(0)
    };
    let answer = wide.send(typed("desk")).unwrap();
    assert_eq!(repeat().unwrap(), answer);
    assert_eq!(desk.heard().await, [typed("desk")]);
    phone.send(typed("later")).unwrap();
    let revision = desk.seen();
    assert_eq!(why(repeat()), Why::Conflict);
    assert_eq!(desk.seen(), revision);
    assert_eq!(desk.heard().await, [typed("later")]);
    let view = desk.look(0).await;
    assert_eq!(
        view["windows"][0]["elements"][1]["body"]["field"]["value"],
        "later"
    );
    // A new action on the same old page still counts.
    wide.send(typed("desk")).unwrap();
    assert_eq!(desk.heard().await, [typed("desk")]);
}

#[tokio::test]
async fn a_missing_edit_can_be_repeated_after_an_unrelated_change() {
    let desk = desk();
    let (wide, mut phone) = pages(&desk).await;
    phone
        .send(Happening::Toggled("return".into(), true))
        .unwrap();
    let said = json!({"repeat": {"window": 0, "seen": wide.after, "what": typed("desk")}});
    let event = serde_json::from_value(said).unwrap();
    let answer = wide
        .screen
        .hear_in(wide.name, vec![event])
        .remove(0)
        .unwrap();
    assert_eq!(phone.look().await[0]["body"]["field"]["value"], "desk");
    assert_eq!(answer["revision"], phone.after);
}

#[tokio::test]
async fn an_editor_write_wakes_the_other_page_once_even_after_a_retry() {
    let desk = desk();
    let before = desk.present(vec![editor()]).await;
    let step = PageSays::Wrote {
        window: 0,
        id: "text".into(),
        seen: 0,
        from: 0,
        to: 0,
        text: "A paragraph.".into(),
        edit: Some("one".into()),
    };
    let write = || desk.screen.hear_in("desk", vec![step.clone()]).remove(0);
    let mut news = desk.screen.revision.subscribe();
    let answer = write().unwrap();
    assert!(news.has_changed().unwrap());
    let after = *news.borrow_and_update();
    assert_eq!(after, before + 1);
    let view = desk
        .screen
        .look_window(0, before, Duration::ZERO, Some("phone"))
        .await
        .unwrap();
    let text = &view["windows"][0]["texts"][0];
    assert_eq!(text["text"], "A paragraph.");
    assert_eq!(text["revision"], answer["revision"]);
    assert_eq!(write().unwrap(), answer);
    assert!(!news.has_changed().unwrap());
    assert_eq!(desk.look(after).await["windows"][0]["texts"], json!([]));
}

/// A page repeats what Home did not answer, also when the editor is gone. The
/// next editor can have the same name, and those words are not for it.
#[tokio::test]
async fn late_words_of_an_editor_that_is_gone_stay_out_of_the_next_one() {
    let desk = desk();
    let wrote = |seen, at, text: &str| {
        desk.screen
            .hear_in(
                "desk",
                vec![PageSays::Wrote {
                    window: 0,
                    id: "text".into(),
                    seen,
                    from: at,
                    to: at,
                    text: text.into(),
                    edit: Some(format!("{seen}:{text}")),
                }],
            )
            .remove(0)
    };
    let mut before = 0;
    for old in ["The first", "The second", "The third"] {
        let after = desk.seen();
        desk.present(vec![editor()]).await;
        let view = desk.look(after).await["windows"][0]["texts"].clone();
        // The first editor of all begins at nothing, as every page expects.
        let begins = view[0]["revision"].as_u64().unwrap_or(0);
        assert!(begins == 0 && before == 0 || begins > before, "{view}");
        // A page that did not look in between knows the new one by this.
        assert_eq!(view[0]["begins"].as_u64().unwrap_or(0), begins);
        // What the page saw of the former one, at any time, is not of this one.
        for seen in 0..begins {
            assert_eq!(why(wrote(seen, 0, "late")), Why::Conflict, "{seen}");
        }
        // The app fills it, by its own count, which begins anew each time.
        let fill = Call::WriteText {
            window: 0,
            id: "text".into(),
            seen: 0,
            from: 0,
            to: 0,
        };
        assert_eq!(desk.number(fill, old.as_bytes()).await, 1);
        for seen in 0..begins {
            assert_eq!(why(wrote(seen, 0, "late")), Why::Conflict, "{seen}");
        }
        let end = old.len() as u32;
        let answer = wrote(begins + 1, end, "!").unwrap();
        assert_eq!(answer, json!({ "revision": begins + 2 }));
        // The same change once more is known, and one behind it finds its place.
        assert_eq!(wrote(begins + 1, end, "!").unwrap(), answer);
        let answer = wrote(begins + 1, 0, ">").unwrap();
        assert_eq!(
            answer,
            json!({ "revision": begins + 3, "text": format!(">{old}!") })
        );
        let view = desk.look(0).await["windows"][0]["texts"].clone();
        assert_eq!(view[0]["revision"], answer["revision"]);
        assert_eq!(view[0]["text"], answer["text"]);
        assert_eq!(view[0]["begins"], begins, "it stays the same one");
        desk.heard().await;
        before = begins + 3;
        desk.present(vec![go()]).await;
        assert_eq!(why(wrote(before, 0, "late")), Why::Conflict);
    }
}

#[tokio::test]
async fn tabs_selection_sort_and_back_reach_both_pages() {
    let desk = desk();
    let (mut wide, mut phone) = pages(&desk).await;
    let tabs = Body::Tabs(Tabs {
        label: "Pages".into(),
        chosen: "a".into(),
    });
    let page = |id: &str| {
        let mut child = element(
            id,
            Body::Page(v3::Page {
                label: id.into(),
                icon: None,
                badge: None,
            }),
        );
        child.parent = Some("tabs".into());
        child
    };
    let mut table = list(1, 2);
    table.look = RowsLook::Table;
    table.columns.push(Column {
        key: "name".into(),
        label: "Name".into(),
        width: ColumnWidth::Medium,
        sorts: true,
        at_end: false,
        on_phone: false,
    });
    let split = Body::Split(Split {
        side_label: "Files".into(),
        main_label: "Details".into(),
        main_shown: true,
    });
    let mut files = element("list", Body::Rows(table));
    let mut details = element("details", words("File details"));
    files.parent = Some("split".into());
    details.parent = Some("split".into());
    let old = vec![
        element("tabs", tabs),
        page("a"),
        page("b"),
        element("split", split),
        files,
        details,
    ];
    desk.present(old.clone()).await;
    assert_eq!(wide.look().await, phone.look().await);
    let tabs = wide
        .send(Happening::PageShown("tabs".into(), "b".into()))
        .unwrap();
    assert_eq!(phone.look().await[0]["body"]["tabs"]["chosen"], "b");
    assert_eq!(tabs["revision"], phone.after);
    let choose = Happening::RowsChosen("list".into(), vec!["k1".into()]);
    let selection = wide.send(choose).unwrap();
    let rows = phone.look().await;
    assert_eq!(rows[0]["body"]["rows"]["chosen"], json!(["k1"]));
    assert_eq!(selection["revision"], phone.after);
    wide.send(Happening::Sorted("list".into(), "name".into(), true))
        .unwrap();
    let sort = json!({ "column": "name", "down": true });
    assert_eq!(phone.look().await[0]["body"]["rows"]["sort"], sort);
    wide.send(Happening::Left("split".into())).unwrap();
    assert_eq!(phone.look().await[0]["body"]["split"]["main_shown"], false);
    let all = wide.look().await;
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(wide.after, phone.after);
    // Both kinds of draw started before the app heard any of the four inputs.
    assert_eq!(desk.present(old.clone()).await, phone.after);
    desk.call(Call::Change {
        window: 0,
        edits: old.into_iter().map(Edit::Put).collect(),
    })
    .await
    .unwrap();
    assert_eq!(desk.seen(), phone.after);
    assert_eq!(desk.heard().await.len(), 4);
}
