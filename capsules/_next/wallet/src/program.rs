//! The program that Home runs: its two lines to Home, and the words of
//! `elastos:ui@0.3` for the screens.

wit_bindgen::generate!({
    path: ["../../../elastos/wit/packages/core-0.1", "../../../elastos/wit/packages/ui-0.3"],
    inline: "package elastos:wallet-app; world app { include elastos:core/core@0.1.0; include elastos:ui/app-screen@0.3.0; }",
    world: "elastos:wallet-app/app",
    generate_all,
});

use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::task::Poll;

use elastos::core::clock;
use elastos::core::handles::{self, Grant};
use elastos::core::types::BusError;
use elastos::ui::elements as e;
use elastos::ui::screen as s;
use elastos::ui::types as t;
use elastos::ui::{desk, home, pictures, screen, tasks};
use elastos_capsule_os::seen::Seen;
use elastos_frame_rules::v3::{self, Refused, Why};
use exports::elastos::core::lifecycle::Event as Told;
use serde_json::Value;
use wit_bindgen::StreamReader;

use crate::app::{Home, Wallet};

/// Bytes of one part of a picture or of what a task brought.
const PART: usize = 1024 * 1024;
/// The most that one answer of the service may weigh.
const MOST: usize = 4 * 1024 * 1024;

struct Program;
export!(Program);

type Answered<T> = Result<T, Refused>;

fn refused(why: BusError) -> Refused {
    let (why, said) = match why {
        BusError::Denied(said) => (Why::Denied, said),
        BusError::NotFound(said) => (Why::NotFound, said),
        BusError::Invalid(said) => (Why::Invalid, said),
        BusError::Unavailable(said) => (Why::Unavailable, said),
        BusError::Timeout(said) => (Why::Timeout, said),
        BusError::Conflict(said) => (Why::Conflict, said),
        BusError::Internal(said) => (Why::Internal, said),
    };
    match said.as_str() {
        "the person said no" => Refused::new(why, "You said no. Nothing was changed."),
        _ => Refused { why, said },
    }
}

fn json(bytes: &[u8]) -> Answered<Value> {
    serde_json::from_slice(bytes).map_err(|_| {
        Refused::new(
            Why::Internal,
            "Home gave an answer that Wallet cannot read.",
        )
    })
}

/// Home, as this run of the app may call it.
#[derive(Default)]
struct Line {
    /// The rights of this window, for as long as they are good.
    rights: Vec<Grant>,
    picture: Option<String>,
}

impl Line {
    async fn call(&mut self, operation: &str, params: Value) -> Answered<home::Call> {
        if self.rights.is_empty() {
            let mut rights = Vec::new();
            // Home answers for one action at a time.
            for action in ["read", "write"] {
                let reason = "to show your wallet".to_string();
                let wallet = "elastos://home/wallet".to_string();
                let asked = handles::request(wallet, vec![action.into()], reason);
                rights.push(asked.await.map_err(refused)?);
            }
            self.rights = rights;
        }
        let params = params.to_string().into_bytes();
        Ok(home::Call {
            service: home::Service::Wallet,
            operation: operation.into(),
            params,
        })
    }
}

fn pressed(press: Option<u64>) -> Answered<u64> {
    press.ok_or_else(|| Refused::denied(v3::NEEDS_PRESS))
}

impl Home for Line {
    async fn ask(&mut self, operation: &str, params: Value) -> Answered<Value> {
        let call = self.call(operation, params).await?;
        json(&home::ask(call).await.map_err(refused)?)
    }

    async fn start(&mut self, operation: &str, params: Value) -> Answered<u64> {
        let call = self.call(operation, params).await?;
        tasks::start(tasks::Work::Service(call))
            .await
            .map_err(refused)
    }

    async fn brought(&mut self, task: u64) -> Answered<Value> {
        let mut all = Vec::new();
        loop {
            let part = tasks::read(task, all.len() as u64, PART as u32)
                .await
                .map_err(refused)?;
            if part.is_empty() {
                return json(&all);
            }
            all.extend_from_slice(&part);
            if all.len() > MOST {
                return Err(Refused::new(
                    Why::Internal,
                    "Home's answer is too long for Wallet.",
                ));
            }
        }
    }

    async fn put_rows(&mut self, part: v3::RowsPart) -> Answered<()> {
        let part = s::RowsPart {
            id: part.id,
            version: part.version,
            first: part.first,
            rows: part.rows.into_iter().map(row).collect(),
        };
        screen::put_rows(0, part).await.map_err(refused)
    }

    async fn put_picture(&mut self, name: &str, png: Vec<u8>) -> Answered<()> {
        if let Some(before) = self.picture.replace(name.into()) {
            // It is on no screen any more. A picture that is gone needs no word.
            let _ = pictures::forget(before).await;
        }
        let total = png.len() as u32;
        for (at, part) in png.chunks(PART).enumerate() {
            let from = (at * PART) as u32;
            let put = pictures::put(name.into(), "image/png".into(), total, from, part.to_vec());
            put.await.map_err(refused)?;
        }
        Ok(())
    }

    async fn copy(&mut self, press: Option<u64>, text: &str) -> Answered<()> {
        desk::copy(pressed(press)?, text.into())
            .await
            .map_err(refused)
    }

    async fn open_app(&mut self, press: Option<u64>, app: &str, start: Value) -> Answered<()> {
        let start = start.to_string().into_bytes();
        desk::open_app(pressed(press)?, app.into(), start)
            .await
            .map_err(refused)
    }

    async fn badge(&mut self, count: u32) -> Answered<()> {
        desk::badge(count).await.map_err(refused)
    }

    fn now_ms(&self) -> u64 {
        clock::now_ms()
    }
}

/// The first message and every later one, and the word to stop.
async fn told(mut events: StreamReader<Told>) -> (StreamReader<Told>, Option<Told>) {
    let event = events.next().await;
    (events, event)
}

enum News {
    Told(StreamReader<Told>, Option<Told>),
    Heard(Result<Vec<s::Event>, BusError>),
}

async fn either<A, B>(told: &mut Pin<Box<A>>, mut heard: Pin<&mut B>) -> News
where
    A: Future<Output = (StreamReader<Told>, Option<Told>)>,
    B: Future<Output = Result<Vec<s::Event>, BusError>>,
{
    poll_fn(|context| {
        if let Poll::Ready((events, event)) = told.as_mut().poll(context) {
            return Poll::Ready(News::Told(events, event));
        }
        heard.as_mut().poll(context).map(News::Heard)
    })
    .await
}

impl exports::elastos::core::lifecycle::Guest for Program {
    async fn run(events: StreamReader<Told>) -> Result<(), BusError> {
        let (mut wallet, mut line) = (Wallet::default(), Line::default());
        let mut shown = Shown::default();
        show(&mut wallet, &mut shown).await?;
        // A start value can follow. Without one Wallet opens at its first page.
        wallet.refresh(&mut line).await;
        show(&mut wallet, &mut shown).await?;
        wallet.put_changed(&mut line).await;
        let mut coming = Box::pin(told(events));
        loop {
            let mut heard = pin!(screen::next_events(wallet.wait_ms(clock::now_ms())));
            let events = loop {
                match either(&mut coming, heard.as_mut()).await {
                    News::Told(_, None | Some(Told::StopRequested)) => return Ok(()),
                    News::Told(events, Some(event)) => {
                        coming = Box::pin(told(events));
                        match event {
                            Told::Message(start) => {
                                let start = json(&start).unwrap_or(Value::Null);
                                wallet.on_message(start, &mut line).await;
                            }
                            Told::GrantRevoked(_) => {
                                line.rights.clear();
                                wallet.refresh(&mut line).await;
                            }
                            _ => continue,
                        }
                        show(&mut wallet, &mut shown).await?;
                        wallet.put_changed(&mut line).await;
                    }
                    News::Heard(events) => break events?,
                }
            };
            let events = events.into_iter().filter_map(event_of);
            shown.seen.heard(events.collect());
            // What the person did on a screen waits until Wallet has shown what
            // came of the steps before it.
            loop {
                let events = shown.seen.take();
                for event in shown.seen.late() {
                    wallet.late(&event);
                }
                for event in events {
                    wallet.on_event(event, &mut line).await;
                }
                wallet.on_time(&mut line).await;
                show(&mut wallet, &mut shown).await?;
                wallet.put_changed(&mut line).await;
                if shown.seen.is_empty() {
                    break;
                }
            }
        }
    }
}

/// The screen that stands there, and since when each part of it.
#[derive(Default)]
struct Shown {
    elements: Vec<v3::Element>,
    seen: Seen,
}

/// Sends what differs from the screen that stands there.
async fn show(wallet: &mut Wallet, shown: &mut Shown) -> Result<(), BusError> {
    present(wallet, shown).await?;
    if let Some(field) = wallet.focus.take() {
        // A field that is gone again needs no keyboard.
        let _ = screen::focus(0, field.into()).await;
    }
    Ok(())
}

async fn present(wallet: &Wallet, shown: &mut Shown) -> Result<(), BusError> {
    let next = v3::arranged(wallet.screen());
    if next == shown.elements {
        return Ok(());
    }
    let edits = (!shown.elements.is_empty())
        .then(|| v3::difference(&shown.elements, &next))
        .flatten();
    let edits: Option<Option<Vec<s::Edit>>> =
        edits.map(|edits| edits.into_iter().map(edit).collect());
    let changed = match edits.flatten() {
        Some(edits) => screen::change(0, edits).await.ok(),
        None => None,
    };
    let revision = if let Some(revision) = changed {
        revision
    } else {
        let elements: Option<Vec<e::Element>> = next.iter().cloned().map(element).collect();
        let unknown = || BusError::Internal("Wallet has a screen that Home does not know".into());
        screen::present(0, elements.ok_or_else(unknown)?).await?
    };
    shown.seen.presented(0, &next, revision);
    shown.elements = next;
    Ok(())
}

// -- the same words in the types of the interface ---------------------------

/// Two lists of names that mean the same.
macro_rules! same {
    ($value:expr, $from:ty => $to:ty { $($name:ident),* $(,)? }) => {
        match $value { $(<$from>::$name => <$to>::$name),* }
    };
}

fn tone(tone: v3::Tone) -> t::Tone {
    same!(tone, v3::Tone => t::Tone { Neutral, Accent, Good, Warning, Bad })
}

fn span(span: v3::Span) -> t::Span {
    use v3::Style as S;
    let style = [
        (S::STRONG, t::Style::STRONG),
        (S::EMPHASIS, t::Style::EMPHASIS),
        (S::CODE, t::Style::CODE),
        (S::STRIKE, t::Style::STRIKE),
        (S::QUIET, t::Style::QUIET),
    ];
    let when = span.when.map(|when| t::Moment {
        at_ms: when.at_ms,
        look: same!(when.look, v3::MomentLook => t::MomentLook { Day, Clock, DayAndClock, Ago }),
    });
    t::Span {
        text: span.text,
        style: style
            .into_iter()
            .filter(|(ours, _)| span.style.has(*ours))
            .fold(t::Style::empty(), |all, (_, theirs)| all | theirs),
        link: span.link,
        when,
    }
}

fn spans(all: Vec<v3::Span>) -> Vec<t::Span> {
    all.into_iter().map(span).collect()
}

/// Wallet shows no file of anybody.
fn picture(picture: v3::Picture) -> Option<t::Picture<'static>> {
    match picture {
        v3::Picture::File(_) => None,
        v3::Picture::Own(name) => Some(t::Picture::Own(name)),
        v3::Picture::Home(name) => Some(t::Picture::Home(name)),
    }
}

fn badge(badge: v3::Badge) -> t::Badge {
    t::Badge {
        label: badge.label,
        tone: tone(badge.tone),
    }
}

fn drops(drops: v3::Drops) -> e::Drops {
    let one = |ours, theirs| {
        if drops.has(ours) {
            theirs
        } else {
            e::Drops::empty()
        }
    };
    one(v3::Drops::ROWS, e::Drops::ROWS) | one(v3::Drops::FILES, e::Drops::FILES)
}

fn row(row: v3::Row) -> s::Row<'static> {
    let button = |button: v3::RowButton| s::RowButton {
        id: button.id,
        label: button.label,
        icon: button.icon,
    };
    s::Row {
        key: row.key,
        cells: row.cells.into_iter().map(spans).collect(),
        picture: row.picture.and_then(picture),
        picture_alt: row.picture_alt,
        icon: row.icon,
        badges: row.badges.into_iter().map(badge).collect(),
        buttons: row.buttons.into_iter().map(button).collect(),
        own: row.own,
        level: row.level,
        unfolded: row.unfolded,
        enabled: row.enabled,
    }
}

fn edit(edit: v3::Edit) -> Option<s::Edit<'static>> {
    Some(match edit {
        v3::Edit::Put(new) => s::Edit::Put(element(new)?),
        v3::Edit::PutBefore(new, before) => s::Edit::PutBefore((element(new)?, before)),
        v3::Edit::Remove(id) => s::Edit::Remove(id),
    })
}

fn element(element: v3::Element) -> Option<e::Element<'static>> {
    Some(e::Element {
        id: element.id,
        parent: element.parent,
        shown_on: same!(element.shown_on,
            v3::ShownOn => e::ShownOn { EveryWidth, WideOnly, PhoneOnly }),
        body: body(element.body)?,
    })
}

/// The elements that Wallet draws. It has no others.
fn body(body: v3::Body) -> Option<e::Body<'static>> {
    use v3::Body as B;
    Some(match body {
        B::Group(it) => e::Body::Group(e::Group {
            label: it.label,
            arrangement: same!(it.arrangement, v3::Arrangement => e::Arrangement {
                Column, Row, Grid, Toolbar, Card, Section, Bullets, Numbers }),
            accepts: drops(it.accepts),
            scrolls: it.scrolls,
        }),
        B::Form(it) => e::Body::Form(e::Form {
            label: it.label,
            send_label: it.send_label,
            enabled: it.enabled,
        }),
        B::Text(it) => e::Body::Text(e::Text {
            role: match it.role {
                v3::TextRole::Heading(level) => e::TextRole::Heading(level),
                v3::TextRole::Paragraph => e::TextRole::Paragraph,
                v3::TextRole::Code => e::TextRole::Code,
                v3::TextRole::Quote => e::TextRole::Quote,
                v3::TextRole::Caption => e::TextRole::Caption,
            },
            spans: spans(it.spans),
        }),
        B::Image(it) => e::Body::Image(e::Image {
            source: picture(it.source)?,
            alt: it.alt,
            size: same!(it.size, v3::Size => e::Size { Small, Medium, Large, Full }),
        }),
        B::Badge(it) => e::Body::Badge(badge(it)),
        B::Rule => e::Body::Rule,
        B::Button(it) => e::Body::Button(e::Button {
            label: it.label,
            icon: it.icon,
            look: same!(it.look, v3::Look => e::Look { Plain, Primary, Quiet, Danger }),
            enabled: it.enabled,
            menu: it.menu,
            copies: it.copies,
            badge: it.badge.map(badge),
        }),
        B::Toggle(it) => e::Body::Toggle(e::Toggle {
            label: it.label,
            on: it.on,
            enabled: it.enabled,
        }),
        B::Choice(it) => e::Body::Choice(e::Choice {
            label: it.label,
            look: same!(it.look, v3::ChoiceLook => e::ChoiceLook { Menu, Radio, Segments }),
            options: it
                .options
                .into_iter()
                .map(|option| e::OptionRow {
                    key: option.key,
                    label: option.label,
                    detail: option.detail,
                    icon: option.icon,
                })
                .collect(),
            chosen: it.chosen,
            many: it.many,
            enabled: it.enabled,
        }),
        B::Field(it) => e::Body::Field(e::Field {
            label: it.label,
            kind: same!(it.kind, v3::FieldKind => e::FieldKind {
                Line, Lines, Search, Number, Date, Email, WebAddress }),
            value: it.value,
            hint: it.hint,
            max_bytes: it.max_bytes,
            enabled: it.enabled,
            required: it.required,
            problem: it.problem,
            tells: same!(it.tells, v3::Tells => e::Tells { OnSend, WhileTyping }),
        }),
        B::Tabs(it) => e::Body::Tabs(e::Tabs {
            label: it.label,
            chosen: it.chosen,
        }),
        B::Page(it) => e::Body::Page(e::Page {
            label: it.label,
            icon: it.icon,
            badge: it.badge.map(badge),
        }),
        B::Menu(it) => e::Body::Menu(e::Menu {
            label: it.label,
            items: it
                .items
                .into_iter()
                .map(|item| e::MenuItem {
                    id: item.id,
                    label: item.label,
                    icon: item.icon,
                    enabled: item.enabled,
                    checked: item.checked,
                    danger: item.danger,
                    copies: item.copies,
                    menu: item.menu,
                })
                .collect(),
        }),
        B::Dialog(it) => e::Body::Dialog(e::Dialog {
            title: it.title,
            confirm: it.confirm,
            cancel: it.cancel,
            danger: it.danger,
            enabled: it.enabled,
        }),
        B::Rows(it) => e::Body::Rows(e::Rows {
            label: it.label,
            look: same!(it.look, v3::RowsLook => e::RowsLook { List, Table, Tiles, Messages }),
            columns: Vec::new(),
            version: it.version,
            total: it.total,
            choose: same!(it.choose, v3::Choose => e::Choose { None, One, Many }),
            chosen: it.chosen,
            sort: None,
            opens: it.opens,
            drags: it.drags,
            accepts: drops(it.accepts),
            menu: it.menu,
            empty: it.empty,
            show: it.show,
        }),
        B::Status(it) => e::Body::Status(e::Status {
            text: it.text,
            tone: tone(it.tone),
        }),
        _ => return None,
    })
}

fn filled(value: s::FormValue) -> v3::FormValue {
    let of = match value.value {
        s::Value::Text(text) => v3::Value::Text(text),
        s::Value::On(on) => v3::Value::On(on),
        s::Value::Chosen(keys) => v3::Value::Chosen(keys),
        s::Value::Number(number) => v3::Value::Number(number),
    };
    v3::FormValue {
        id: value.id,
        value: of,
    }
}

/// What Wallet does something with, and the screen that the person had in front
/// of them. The rest is Home's own affair.
fn event_of(event: s::Event) -> Option<(u64, v3::Event)> {
    use s::Happening as H;
    use v3::Happening as O;
    let what = match event.what {
        H::Pressed(id) => O::Pressed(id),
        H::RowPressed((list, key, item)) => O::RowPressed(list, key, item),
        H::RowOpened((list, key)) => O::RowOpened(list, key),
        H::RowsChosen((list, keys)) => O::RowsChosen(list, keys),
        H::FormSent((id, values)) => O::FormSent(id, values.into_iter().map(filled).collect()),
        H::Toggled((id, on)) => O::Toggled(id, on),
        H::Chosen((id, keys)) => O::Chosen(id, keys),
        H::Typed((id, text)) => O::Typed(id, text),
        H::PageShown((tabs, page)) => O::PageShown(tabs, page),
        H::Confirmed(id) => O::Confirmed(id),
        H::Left(id) => O::Left(id),
        H::RowsWanted((id, version, first, count)) => O::RowsWanted(id, version, first, count),
        H::Ended((task, ending)) => O::Ended(
            task,
            match ending {
                s::Ending::Done(size) => v3::Ending::Done(size),
                s::Ending::Failed(why) => v3::Ending::Failed(refused(why)),
                s::Ending::Cancelled => v3::Ending::Cancelled,
            },
        ),
        H::ServiceChanged(name) => O::ServiceChanged(name),
        H::WindowShown(width) => O::WindowShown(same!(width,
            s::WindowWidth => v3::WindowWidth { Compact, Medium, Wide })),
        H::WindowHidden => O::WindowHidden,
        _ => return None,
    };
    let own = v3::Event {
        window: event.window,
        press: event.press,
        what,
    };
    Some((event.revision, own))
}
