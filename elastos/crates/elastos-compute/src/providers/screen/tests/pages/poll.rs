//! Run the guest loop against Home, with three inputs that are there before the
//! app asks. Each has a draw of its own. Home gives a press alone, and typing
//! that follows goes along.

use super::*;
use elastos_capsule_os::{seen::Seen, v3 as guest, IdentityContext, RuntimeInfo};
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Trip {
    more: bool,
    back: bool,
    address: String,
}

impl guest::App for Trip {
    fn screen(&self, _: u32, page: &mut guest::Screen) {
        page.toggle("more", "More", self.more);
        page.toggle("return", "Return", self.back);
        page.field("address", "Address")
            .lines()
            .value(&self.address);
        let text = "x".repeat(62 * 1024);
        for n in 0..7 {
            page.text(&format!("p{n}"), &text);
        }
        if self.more && self.address.is_empty() {
            page.text("extra", &text);
        }
    }

    async fn on_event<H: guest::Home>(&mut self, event: guest::Event, _: &mut H) -> Answered {
        if let Some(on) = event.toggled("more") {
            self.more = on;
        }
        if let Some(on) = event.toggled("return") {
            self.back = on;
        }
        if let Some(text) = event.typed("address") {
            self.address = text.into();
        }
        Ok(())
    }
}

struct Poll {
    desk: Desk,
    seen: RefCell<Seen>,
    presents: Cell<usize>,
    /// How many inputs Home has given the app.
    given: Cell<usize>,
    late: RefCell<Vec<Event>>,
    inputs: [(&'static str, Happening); 3],
}

impl Poll {
    fn new(inputs: [(&'static str, Happening); 3]) -> Self {
        Self {
            desk: desk(),
            seen: RefCell::default(),
            presents: Cell::new(0),
            given: Cell::new(0),
            late: RefCell::default(),
            inputs,
        }
    }
}

impl guest::Home for &Poll {
    async fn call(&self, call: Call, bytes: Vec<u8>) -> Answered<(Reply, Vec<u8>)> {
        let result = self
            .desk
            .screen
            .call(&self.desk.rights, call.clone(), bytes)
            .await?;
        let Reply::Number(revision) = result.0 else {
            unreachable!()
        };
        match call {
            Call::Present { window, elements } => {
                self.seen
                    .borrow_mut()
                    .presented(window, &elements, revision);
                self.presents.set(self.presents.get() + 1);
                if self.presents.get() == 1 {
                    for &(name, ref input) in &self.inputs {
                        let page = Page {
                            screen: &self.desk.screen,
                            name,
                            after: revision,
                        };
                        page.send(input.clone()).unwrap();
                    }
                }
            }
            Call::Change { window, edits } => {
                self.seen.borrow_mut().changed(window, edits, revision)
            }
            _ => unreachable!(),
        }
        Ok(result)
    }

    async fn allow(&self, _: &str, _: &str, _: &str) -> Answered<guest::Grant> {
        unreachable!()
    }
    async fn invoke(&self, _: &str, _: &str, _: &str, _: Vec<u8>) -> Answered<Vec<u8>> {
        unreachable!()
    }
    async fn run_part(&self, _: &str, _: Vec<u8>) -> Answered<Vec<u8>> {
        unreachable!()
    }
    async fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn now(&self) -> u64 {
        unreachable!()
    }
    fn random(&self, _: u32) -> Vec<u8> {
        unreachable!()
    }
    fn identity(&self) -> IdentityContext {
        unreachable!()
    }
    fn info(&self) -> RuntimeInfo {
        unreachable!()
    }
}

impl guest::Events for &Poll {
    fn replaced(&self, window: u32) -> bool {
        self.seen.borrow().replaced(window)
    }

    fn follow(&self, event: &Event, elements: &mut Vec<Element>) {
        self.seen.borrow().follow(event, elements);
    }

    fn late(&mut self) -> Vec<Event> {
        self.late.take()
    }

    async fn next(&mut self, _: bool) -> Option<Vec<guest::Event>> {
        if self.seen.borrow().is_empty() {
            let events = self.desk.seen_events().await;
            if events.is_empty() {
                assert_eq!(self.given.get(), 3, "Home keeps none back");
                return None;
            }
            self.given.set(self.given.get() + events.len());
            self.seen.borrow_mut().heard(events);
        }
        // One input for each draw, also when it came too late for the app.
        let events = self.seen.borrow_mut().take();
        let late = self.seen.borrow_mut().late();
        assert_eq!(events.len() + late.len(), 1);
        self.late.borrow_mut().extend(late);
        Some(events.into_iter().map(guest::Event::Did).collect())
    }
}

#[tokio::test]
async fn a_replacement_between_inputs_from_one_poll_keeps_the_second_switch() {
    let poll = Poll::new([
        // The text comes in the poll of the first switch, and the second one waits.
        ("desk", Happening::Toggled("more".into(), true)),
        ("desk", typed(&"y".repeat(20 * 1024))),
        ("desk", Happening::Toggled("return".into(), true)),
    ]);
    let mut trip = Trip::default();
    guest::run(&mut trip, &mut &poll, &mut &poll).await.unwrap();
    assert_eq!(poll.presents.get(), 2, "initial screen and one fallback");
    assert!(trip.more && trip.back);
    assert_eq!(trip.address, "y".repeat(20 * 1024));
    for name in ["desk", "phone"] {
        let mut page = Page {
            screen: &poll.desk.screen,
            name,
            after: 0,
        };
        let shown = page.look().await;
        assert_eq!(shown[1]["body"]["toggle"]["on"], true, "{name}");
        assert_eq!(shown[2]["body"]["field"]["value"], trip.address);
    }
}

#[derive(Default)]
struct Booking {
    full: bool,
    more: bool,
    summary: bool,
    address: String,
}

impl guest::App for Booking {
    fn screen(&self, _: u32, page: &mut guest::Screen) {
        page.toggle("more", "More", self.more);
        page.button("go", "Go");
        page.form("trip", "Trip", "Go", |page| {
            let field = page
                .field("address", "Address")
                .lines()
                .value(&self.address);
            if self.more && !self.full {
                field.problem("Check this address");
            }
            page.toggle("return", "Return", false);
            if self.summary {
                page.text("summary", &format!("To: {}", self.address));
            }
        });
        if self.full {
            let text = "x".repeat(62 * 1024);
            for n in 0..7 {
                page.text(&format!("p{n}"), &text);
            }
            if !self.more {
                page.text("extra", &text);
            }
        }
    }

    async fn on_event<H: guest::Home>(&mut self, event: guest::Event, _: &mut H) -> Answered {
        if let Some(on) = event.toggled("more") {
            self.more = on;
        }
        if let Some(text) = event.typed("address") {
            self.address = text.into();
        }
        if let Some(values) = event.sent("trip") {
            // Accept the address but correct the switch.
            assert_eq!(values[1].value, Value::On(true));
            if let Value::Text(text) = &values[0].value {
                self.address.clone_from(text);
            }
        }
        Ok(())
    }
}

async fn booking(full: bool, last: Happening, address: &str) {
    let poll = Poll::new([
        ("desk", Happening::Toggled("more".into(), true)),
        ("desk", Happening::Pressed("go".into())),
        ("phone", last),
    ]);
    let mut app = Booking {
        full,
        ..Booking::default()
    };
    guest::run(&mut app, &mut &poll, &mut &poll).await.unwrap();
    assert!(app.more);
    assert_eq!(app.address, address);
    assert_eq!(poll.presents.get(), 1, "only incremental draws after start");
    for name in ["desk", "phone"] {
        let mut page = Page {
            screen: &poll.desk.screen,
            name,
            after: 0,
        };
        let shown = page.look().await;
        assert_eq!(shown[3]["body"]["field"]["value"], address, "{name}");
        assert_eq!(shown[4]["body"]["toggle"]["on"], false, "{name}");
    }
}

#[tokio::test]
async fn a_change_to_the_field_keeps_later_typing_from_the_same_poll() {
    booking(false, typed("custom"), "custom").await;
}

fn send_booking(address: &str) -> Happening {
    let sent = [
        ("address", Value::Text(address.into())),
        ("return", Value::On(true)),
    ];
    let values = sent
        .into_iter()
        .map(|(id, value)| FormValue {
            id: id.into(),
            value,
        })
        .collect();
    Happening::FormSent("trip".into(), values)
}

#[tokio::test]
async fn a_change_to_one_field_keeps_the_other_form_correction() {
    booking(false, send_booking("custom"), "custom").await;
}

#[tokio::test]
async fn making_room_mid_poll_sends_the_text_that_did_not_fit() {
    let text = "y".repeat(20 * 1024);
    booking(true, typed(&text), &text).await;
}

#[tokio::test]
async fn accepting_each_edit_leaves_the_last_one_on_screen_throughout() {
    let poll = Poll::new([
        ("desk", typed("one")),
        ("desk", typed("two")),
        ("phone", typed("last")),
    ]);
    let mut app = Booking::default();
    guest::run(&mut app, &mut &poll, &mut &poll).await.unwrap();
    assert_eq!(app.address, "last");
    assert_eq!(poll.desk.seen(), 4, "one screen and three inputs");
    let view = poll.desk.look(0).await;
    let address = &view["windows"][0]["elements"][3];
    assert_eq!(address["body"]["field"]["value"], "last");
}

#[tokio::test]
async fn a_late_form_leaves_the_accepted_address_on_both_pages() {
    let poll = Poll::new([
        ("desk", typed("first")),
        ("phone", send_booking("second")),
        ("desk", Happening::Pressed("go".into())),
    ]);
    // The first edit changes the summary that the sender read.
    let mut app = Booking {
        summary: true,
        ..Booking::default()
    };
    guest::run(&mut app, &mut &poll, &mut &poll).await.unwrap();
    assert_eq!(app.address, "first");
    assert_eq!(poll.presents.get(), 1);
    for name in ["desk", "phone"] {
        let mut page = Page {
            screen: &poll.desk.screen,
            name,
            after: 0,
        };
        let shown = page.look().await;
        assert_eq!(shown[3]["body"]["field"]["value"], "first", "{name}");
        assert_eq!(shown[4]["body"]["toggle"]["on"], false, "{name}");
    }
}

/// Home and the app's own copy both keep what the person did before.
#[tokio::test]
async fn a_control_that_a_draw_switches_off_before_the_poll_keeps_the_input() {
    for (index, input) in std::iter::once((1, typed("123 Main")))
        .chain((0..5).map(|index| (index, trip("second", true, "Tomorrow", 2))))
    {
        replay(true, controls(), input, |screen| {
            match &mut screen[index].body {
                Body::Form(it) => it.enabled = false,
                Body::Field(it) => it.enabled = false,
                Body::Toggle(it) => it.enabled = false,
                Body::Choice(it) => it.enabled = false,
                Body::Slider(it) => it.enabled = false,
                _ => unreachable!(),
            }
        })
        .await;
    }
}

#[tokio::test]
async fn moving_one_input_out_of_the_form_skips_the_whole_replay() {
    let mut form = controls();
    form.truncate(3);
    skipped_replay(form, send_booking("second"), |screen| {
        screen[2].parent = None;
    })
    .await;
}

#[tokio::test]
async fn removing_the_selected_tab_page_skips_replay() {
    let mut screen = guest::Screen::default();
    screen.tabs("tabs", "Pages", "a", |tabs| {
        tabs.page("a", "A", |_| {});
        tabs.page("b", "B", |_| {});
    });
    let input = Happening::PageShown("tabs".into(), "b".into());
    skipped_replay(screen.elements().to_vec(), input, |screen| {
        screen.pop();
    })
    .await;
}

#[tokio::test]
async fn limiting_row_selection_skips_replay() {
    for choose in [Choose::None, Choose::One] {
        let mut rows = list(1, 2);
        rows.choose = Choose::Many;
        let input = Happening::RowsChosen("list".into(), vec!["a".into(), "b".into()]);
        skipped_replay(vec![element("list", Body::Rows(rows))], input, |screen| {
            let Body::Rows(rows) = &mut screen[0].body else {
                unreachable!()
            };
            rows.choose = choose;
        })
        .await;
    }
}

#[tokio::test]
async fn losing_the_sortable_column_skips_replay() {
    let mut screen = guest::Screen::default();
    screen
        .table("list", "Files", 1, 2)
        .column("name", "Name", ColumnWidth::Medium)
        .sorts()
        .column("size", "Size", ColumnWidth::Medium)
        .sorts();
    for remove in [false, true] {
        let input = Happening::Sorted("list".into(), "name".into(), true);
        skipped_replay(screen.elements().to_vec(), input, |screen| {
            let Body::Rows(rows) = &mut screen[0].body else {
                unreachable!()
            };
            if remove {
                rows.columns.remove(0);
            } else {
                rows.columns[0].sorts = false;
            }
        })
        .await;
    }
}

async fn skipped_replay(
    screen: Vec<Element>,
    input: Happening,
    draw: impl FnOnce(&mut Vec<Element>),
) {
    replay(false, screen, input, draw).await;
}

async fn replay(
    stays: bool,
    mut screen: Vec<Element>,
    input: Happening,
    draw: impl FnOnce(&mut Vec<Element>),
) {
    let desk = desk();
    let mut seen = Seen::default();
    seen.presented(0, &screen, desk.present(screen.clone()).await);
    desk.does(input.clone()).unwrap();
    draw(&mut screen);
    seen.presented(0, &screen, desk.present(screen.clone()).await);
    let home = desk.look(0).await;
    let mut expected = screen.clone();
    if stays {
        follow(&mut expected, &input);
        assert_ne!(expected, screen);
    }
    assert_eq!(home["windows"][0]["elements"], json!(expected));
    seen.heard(desk.seen_events().await);
    let events = seen.take();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].what, input);
    seen.follow(&events[0], &mut screen);
    assert_eq!(json!(screen), home["windows"][0]["elements"]);
}
