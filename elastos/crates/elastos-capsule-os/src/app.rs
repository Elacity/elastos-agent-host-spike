//! What an app writes, and the loop that runs it.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

use crate::host::{Bus, HostError, News};
use crate::messages::{MessageError, MessageEvent};
use crate::ui::Document;

/// What the person did, or what Home tells the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The app's screen is in front of the person, or no longer is.
    Opened,
    Closed,
    /// The action of the button.
    Pressed(String),
    /// Text from a field. Control characters other than a new line and a tab
    /// are left out, so the app can show it again.
    TextSubmitted {
        action: String,
        text: String,
    },
    TabSelected(String),
    /// The person said yes to a confirmation.
    Confirmed(String),
    ToggleChanged {
        action: String,
        on: bool,
    },
    SelectChanged {
        action: String,
        option: String,
    },
    /// The person chose a file for the app. `grant` is a name for that one
    /// file and is good for [`Bus::read_bytes`] and for a picture. It never
    /// says what the file is called or where it is kept.
    FilePicked {
        action: String,
        grant: String,
    },
    /// The person closed the list of files without a choice.
    Cancelled(String),
    /// Home took a permission back; the id is no longer good for a call. A
    /// shared file ends so when the person who shared it signs out.
    GrantRevoked(String),
    /// Bytes Home sends at the start, such as the item to open.
    Message(Vec<u8>),
    /// How the call of [`App::news`] ended.
    News(Result<Vec<u8>, HostError>),
}

impl Event {
    pub fn text_submitted(action: String, mut text: String) -> Self {
        text.retain(|ch| {
            elastos_frame_rules::control_refusal(ch.encode_utf8(&mut [0; 4])).is_none()
        });
        Self::TextSubmitted { action, text }
    }
}

/// An app: its state, its screen, and how an event changes it.
pub trait App {
    /// The whole screen for the state of now. It is asked for at the start and
    /// after every event.
    fn screen(&self) -> Result<Document, String>;

    /// A call that Home answers when there is something new, if the app wants
    /// one, or only some time that passes. It goes on beside the events, one at
    /// a time, and its answer comes as [`Event::News`]. After each event the app
    /// is asked whether it wants one.
    fn news(&self) -> Option<News> {
        None
    }

    /// The right to receive messages, once the person gave it. While the app
    /// names one, each message comes to [`App::on_message`], and so does what
    /// became of the app's own.
    fn messages(&self) -> Option<String> {
        None
    }

    /// A message, or news about one that the app sent. When this function has
    /// returned, the app is finished with it: keep what has to last before that.
    /// An app that ends earlier gets it again when it is opened the next time.
    fn on_message<B: Bus>(
        &mut self,
        event: MessageEvent,
        bus: &mut B,
    ) -> impl Future<Output = Result<(), HostError>> {
        let _ = (event, bus);
        async { Ok(()) }
    }

    /// What the person did on a screen that the app has replaced since: they
    /// pressed "Yes" to one question, and another one stands there by now. The
    /// app must not take it for an answer to that. It comes here instead, so
    /// that an app can keep what somebody wrote. Without this function nothing
    /// is done.
    fn late(&mut self, event: Event) {
        let _ = event;
    }

    /// Change the state. An error ends the app, and Home shows its text.
    /// Write it as `async fn on_event(..)`.
    fn on_event<B: Bus>(
        &mut self,
        event: Event,
        bus: &mut B,
    ) -> impl Future<Output = Result<(), HostError>>;
}

/// The events of one run. `None` ends it: the person closed the app, or Home did.
pub trait Events {
    fn next(&mut self) -> impl Future<Output = Option<Event>>;
}

type Pending<T> = Pin<Box<dyn Future<Output = T>>>;

/// What an app waits for beside its events.
#[derive(Default)]
struct Beside {
    news: Option<Pending<Result<Vec<u8>, HostError>>>,
    /// The next message, and the right it is asked for with.
    message: Option<(String, Pending<Result<MessageEvent, MessageError>>)>,
    /// Home has nothing more for this right.
    over: Option<String>,
}

/// Before Home is asked again for a message when it was not ready.
const MESSAGE_PAUSE_MS: u64 = 5_000;

enum Came {
    Event(Event),
    Message(MessageEvent),
    /// No message: Home had none for a while, or was not ready. Then the app
    /// waits before it asks again.
    NoMessage {
        ready: bool,
    },
}

impl Beside {
    /// Asks for what the app wants now and does not ask for yet.
    fn ask(&mut self, app: &impl App, bus: &mut impl Bus, pause: bool) {
        if self.news.is_none() {
            self.news = app.news().map(|News { after_ms, call }| {
                let pause = bus.sleep(after_ms);
                // A pause names no resource, and Home is asked nothing.
                let answer = (!call.resource.is_empty()).then(|| bus.call(call));
                Box::pin(async move {
                    if after_ms > 0 {
                        pause.await;
                    }
                    match answer {
                        Some(answer) => answer.await,
                        None => Ok(Vec::new()),
                    }
                }) as Pending<_>
            });
        }
        let wanted = app.messages();
        // An app that wants none now, or has another right, waits no longer.
        // Home gives what was on its way again.
        self.message
            .take_if(|(right, _)| Some(&*right) != wanted.as_ref());
        self.over.take_if(|right| Some(&*right) != wanted.as_ref());
        if let (None, None, Some(right)) = (&self.message, &self.over, wanted) {
            let wait = pause.then(|| bus.sleep(MESSAGE_PAUSE_MS));
            let next = bus.next_message(&right);
            let next = async move {
                if let Some(wait) = wait {
                    wait.await;
                }
                next.await
            };
            self.message = Some((right, Box::pin(next)));
        }
    }

    fn poll(&mut self, context: &mut std::task::Context<'_>) -> Poll<Came> {
        if let Some(call) = &mut self.news {
            if let Poll::Ready(answer) = call.as_mut().poll(context) {
                self.news = None;
                return Poll::Ready(Came::Event(Event::News(answer)));
            }
        }
        let Some((_, next)) = &mut self.message else {
            return Poll::Pending;
        };
        let answer = std::task::ready!(next.as_mut().poll(context));
        let right = self.message.take().map(|(right, _)| right);
        Poll::Ready(match answer {
            Ok(event) => Came::Message(event),
            Err(MessageError::Timeout(_)) => Came::NoMessage { ready: true },
            Err(why) => {
                self.over = right.filter(|_| !why.passes());
                Came::NoMessage { ready: false }
            }
        })
    }
}

/// The next thing that happens: an event, the end of them, or something that
/// the app waits for beside them. An event waits in `next` until it is taken,
/// so an answer that comes first loses none.
///
/// Without an event only inputs came, for a screen that is gone. They are in
/// `late`, as those are that came just before an event.
async fn first(
    next: &mut Pin<&mut impl Future<Output = Option<Event>>>,
    beside: &mut Beside,
    (bus, late): (&mut impl Bus, &mut Vec<Event>),
) -> Option<Option<Came>> {
    std::future::poll_fn(|context| {
        let event = next.as_mut().poll(context);
        late.extend(bus.late());
        if let Poll::Ready(event) = event {
            return Poll::Ready(event.map(|event| Some(Came::Event(event))));
        }
        if !late.is_empty() {
            return Poll::Ready(Some(None));
        }
        beside.poll(context).map(|came| Some(Some(came)))
    })
    .await
}

/// The app's screen, and the refusal of a newer one that still has to be explained.
struct Shown {
    screen: Document,
    /// Its number, see [`Bus::screens`].
    number: u64,
    refused: Option<(HostError, String)>,
}

impl Shown {
    async fn after(
        &mut self,
        event: Event,
        app: &mut impl App,
        bus: &mut impl Bus,
    ) -> Result<(), HostError> {
        let owed = self.refused.is_some();
        if let Some((why, picture)) = self.refused.take() {
            if !matches!(&event, Event::GrantRevoked(ended) if *ended == picture) {
                return Err(why);
            }
        }
        // Home waits for a new screen after everything a person sends. It sends
        // these by itself, also right at the start; an app that they do not
        // change keeps its screen, so a press under way still fits it.
        let by_home = matches!(
            event,
            Event::Opened
                | Event::Closed
                | Event::Message(_)
                | Event::GrantRevoked(_)
                | Event::News(_)
        );
        app.on_event(event, bus).await?;
        self.show(app, bus, owed || !by_home).await
    }

    /// Shows the screen of now, if it is another one or Home waits for one. The
    /// app can have shown one by itself since, to say what is going on.
    async fn show(
        &mut self,
        app: &impl App,
        bus: &mut impl Bus,
        wanted: bool,
    ) -> Result<(), HostError> {
        let screen = app.screen()?;
        if wanted || screen != self.screen || bus.screens() != self.number {
            match (bus.present(&screen).await, screen.picture_grant()) {
                (Ok(()), _) => (self.screen, self.number) = (screen, bus.screens()),
                (Err(why @ HostError::Denied(_)), Some(picture)) => {
                    self.refused = Some((why, picture.to_string()));
                }
                (Err(why), _) => return Err(why),
            }
        }
        Ok(())
    }
}

/// Show the app's screen, then bring it each event until there are no more.
pub async fn run(
    app: &mut impl App,
    bus: &mut impl Bus,
    events: &mut impl Events,
) -> Result<(), HostError> {
    let screen = app.screen()?;
    bus.present(&screen).await?;
    // A right can end just before the app shows its picture. Home then refuses
    // the screen, and the app hears why with the next event. So the refusal
    // waits for that event: only the end of this very right explains it, and
    // anything else ends the app with Home's reason.
    let refused = None;
    let number = bus.screens();
    let mut shown = Shown {
        screen,
        number,
        refused,
    };
    let mut beside = Beside::default();
    let mut pause = false;
    loop {
        let mut next = std::pin::pin!(events.next());
        loop {
            beside.ask(app, bus, std::mem::take(&mut pause));
            let mut late = Vec::new();
            let came = first(&mut next, &mut beside, (bus, &mut late)).await;
            for event in late {
                app.late(event);
            }
            let event = match came {
                Some(Some(Came::Event(event))) => event,
                Some(Some(Came::Message(event))) => {
                    app.on_message(event, bus).await?;
                    // A picture that Home refused waits for its own event.
                    if shown.refused.is_none() {
                        shown.show(app, bus, false).await?;
                    }
                    continue;
                }
                Some(Some(Came::NoMessage { ready })) => {
                    pause = !ready;
                    continue;
                }
                // Only what came too late. The app may show that it kept it.
                Some(None) if shown.refused.is_none() => {
                    shown.show(app, bus, false).await?;
                    continue;
                }
                Some(None) => continue,
                None => return shown.refused.map_or(Ok(()), |(why, _)| Err(why)),
            };
            let is_news = matches!(event, Event::News(_));
            shown.after(event, app, bus).await?;
            if !is_news {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{drive, FakeHost};
    use crate::host::Call;
    use crate::messages::{self, Delivery, Message, Person};

    #[derive(Default)]
    struct Notes {
        note: String,
        saved: Vec<u8>,
    }

    impl App for Notes {
        fn screen(&self) -> Result<Document, String> {
            let mut page = Document::new();
            page.heading(1, "Notes")?;
            page.paragraph(&self.note)?;
            page.button("open", "Open")?;
            page.text_field("note", "Write")?;
            Ok(page)
        }

        async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
            match event {
                Event::TextSubmitted { text, .. } => self.note = text,
                Event::Pressed(_) => {
                    let grant = bus.request_grant("localhost://Users/note", &["read"], "show");
                    let grant = grant.await?;
                    self.saved = bus.read_bytes(&grant.id, 8).await?;
                    self.saved.extend(bus.run_part("greeting", b"hello").await?);
                }
                _ => {}
            }
            Ok(())
        }
    }

    struct Script(Vec<Event>);

    impl Events for Script {
        async fn next(&mut self) -> Option<Event> {
            (!self.0.is_empty()).then(|| self.0.remove(0))
        }
    }

    #[test]
    fn an_app_shows_its_screen_first_and_after_each_event_and_ends_with_the_events() {
        let mut host = FakeHost::new();
        host.bytes = b"saved ".to_vec();
        host.parts.insert("greeting".into(), b"part".to_vec());
        let mut app = Notes::default();
        let events = vec![
            Event::text_submitted("note".into(), "a\u{7}b\r\n".into()),
            Event::Pressed("open".into()),
        ];
        drive(run(&mut app, &mut host, &mut Script(events))).unwrap();
        assert_eq!(host.presented().len(), 3);
        assert_eq!(app.note, "ab\n");
        assert_eq!(app.saved, b"saved part");
    }

    /// Says that it works while it does, and then has nothing new to show.
    struct Works(bool);

    impl App for Works {
        fn screen(&self) -> Result<Document, String> {
            let mut page = Document::new();
            page.paragraph(if self.0 { "One moment" } else { "Done" })?;
            Ok(page)
        }

        async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
            if matches!(event, Event::Message(_)) {
                self.0 = true;
                bus.present(&self.screen()?).await?;
                self.0 = false;
            }
            Ok(())
        }
    }

    /// Nobody pressed anything, and the app ends where it began. What it showed
    /// by itself meanwhile does not stay.
    #[test]
    fn a_screen_that_an_app_shows_by_itself_does_not_stay_when_it_is_done() {
        let mut host = FakeHost::new();
        let mut app = Works(false);
        let events = vec![Event::Message(vec![1]), Event::Opened];
        drive(run(&mut app, &mut host, &mut Script(events))).unwrap();
        let done = app.screen().unwrap();
        assert_eq!(host.presented().last(), Some(&done));
        assert_eq!(host.presented().len(), 3, "and no screen for nothing");
    }

    #[derive(Default)]
    struct Viewer(Option<String>, Vec<u8>);

    impl App for Viewer {
        fn screen(&self) -> Result<Document, String> {
            let mut page = Document::new();
            page.file_picker("choose", "Choose a file")?;
            if let Some(grant) = &self.0 {
                page.picture(grant, "The picture you chose")?;
            }
            Ok(page)
        }

        async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
            match event {
                Event::FilePicked { grant, .. } => {
                    self.1 = bus.read_bytes(&grant, 8).await?;
                    self.0 = Some(grant);
                }
                Event::Cancelled(_) => self.0 = None,
                Event::GrantRevoked(ended) if Some(&ended) == self.0.as_ref() => self.0 = None,
                _ => {}
            }
            Ok(())
        }
    }

    /// The right ends after the app read the file and before it shows it.
    #[test]
    fn an_app_outlives_a_refused_picture_only_when_it_then_hears_that_its_right_ended() {
        let ended = |grant: &str| Event::GrantRevoked(grant.into());
        let pressed = Event::Pressed("choose".into());
        for (next, lives) in [
            (vec![ended("shared-file:0")], true),
            (vec![ended("other"), ended("shared-file:0")], false),
            (vec![pressed], false),
            (vec![], false),
        ] {
            let mut host = FakeHost::new();
            let grant = host.hand_over_a_file();
            host.ended.push(grant.clone());
            let action = "choose".into();
            let mut events = vec![Event::FilePicked { action, grant }];
            events.extend(next);
            let result = drive(run(&mut Viewer::default(), &mut host, &mut Script(events)));
            assert_eq!(result.is_ok(), lives, "{result:?}");
            assert!(lives || matches!(result, Err(HostError::Denied(_))));
            assert_eq!(host.presented().len(), 1 + usize::from(lives));
        }
    }

    /// At sign-out several rights end at once, and the app hears of the
    /// picture's right last. Until then its screen stays as it is.
    #[test]
    fn an_app_hears_of_other_rights_that_ended_and_keeps_its_screen() {
        let mut host = FakeHost::new();
        let grant = host.hand_over_a_file();
        let mut app = Viewer(Some(grant.clone()), Vec::new());
        let mut events = vec![Event::GrantRevoked("a".into())];
        events.extend([
            Event::GrantRevoked("b".into()),
            Event::GrantRevoked(grant.clone()),
        ]);
        drive(run(&mut app, &mut host, &mut Script(events))).unwrap();
        let shown = host.presented().iter().map(|page| page.blocks().len());
        assert_eq!(shown.collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn an_app_shows_a_file_it_was_handed_until_the_right_ends() {
        let mut host = FakeHost::new();
        host.bytes = b"picture".to_vec();
        let grant = host.hand_over_a_file();
        let mut app = Viewer::default();
        let events = vec![
            Event::Cancelled("choose".into()),
            Event::FilePicked {
                action: "choose".into(),
                grant: grant.clone(),
            },
            Event::GrantRevoked(grant),
        ];
        drive(run(&mut app, &mut host, &mut Script(events))).unwrap();
        assert_eq!(app.1, b"picture");
        let shown = host.presented().iter().map(|page| page.blocks().len());
        assert_eq!(shown.collect::<Vec<_>>(), [1, 1, 2, 1]);
    }

    #[test]
    fn opening_an_app_shows_its_screen_once_and_every_input_shows_one() {
        let mut host = FakeHost::new();
        let text = |text: &str| Event::text_submitted("note".into(), text.into());
        let events = vec![
            Event::Opened,
            Event::Message(vec![1]),
            text(""),
            text(""),
            Event::Closed,
        ];
        drive(run(&mut Notes::default(), &mut host, &mut Script(events))).unwrap();
        assert_eq!(host.presented().len(), 3);
    }

    /// Counts what is new, and asks for more until Home refuses.
    #[derive(Default)]
    struct Reader {
        grant: String,
        seen: Vec<String>,
        over: bool,
    }

    impl App for Reader {
        fn screen(&self) -> Result<Document, String> {
            let mut page = Document::new();
            page.paragraph(&self.seen.join(" "))?;
            Ok(page)
        }

        fn news(&self) -> Option<News> {
            let call = Call {
                grant: self.grant.clone(),
                resource: "localhost://people/app/summary".into(),
                operation: "summary".into(),
                params: format!(r#"{{"seen":{}}}"#, self.seen.len()).into_bytes(),
            };
            let after_ms = 10 * self.seen.len() as u64;
            (!self.grant.is_empty() && !self.over).then_some(News { after_ms, call })
        }

        async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
            match event {
                Event::Opened => {
                    let asked = bus.request_grant("localhost://people/app", &["read"], "show");
                    self.grant = asked.await?.id;
                }
                Event::News(Ok(news)) => self.seen.push(String::from_utf8(news).unwrap()),
                Event::News(Err(_)) => self.over = true,
                Event::Pressed(action) => self.seen.push(action),
                _ => {}
            }
            Ok(())
        }
    }

    /// Lets time pass until it has done so three times.
    #[derive(Default)]
    struct Waits(u32);

    impl App for Waits {
        fn screen(&self) -> Result<Document, String> {
            let mut page = Document::new();
            page.paragraph(&self.0.to_string())?;
            Ok(page)
        }

        fn news(&self) -> Option<News> {
            // The shortest pause is a second, whatever an app asks for.
            (self.0 < 3).then(|| News::pause(u64::from(self.0)))
        }

        async fn on_event<B: Bus>(&mut self, event: Event, _: &mut B) -> Result<(), HostError> {
            if event == Event::News(Ok(Vec::new())) {
                self.0 += 1;
            }
            Ok(())
        }
    }

    #[test]
    fn an_app_can_let_time_pass_without_a_call() {
        let mut host = FakeHost::new();
        let mut app = Waits::default();
        {
            let events = &mut Late(vec![(9, Event::Opened)]);
            let mut running = std::pin::pin!(run(&mut app, &mut host, events));
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            while running.as_mut().poll(&mut context).is_pending() {}
        }
        assert_eq!((app.0, host.now), (3, 3000));
        assert_eq!(host.calls, []);
    }

    /// Each event is held back for so many looks at it.
    struct Late(Vec<(usize, Event)>);

    impl Events for Late {
        async fn next(&mut self) -> Option<Event> {
            if self.0.is_empty() {
                return None;
            }
            let (mut looks, event) = self.0.remove(0);
            let wait = std::future::poll_fn(|_| match looks {
                0 => Poll::Ready(()),
                _ => {
                    looks -= 1;
                    Poll::Pending
                }
            });
            wait.await;
            Some(event)
        }
    }

    /// `Late` takes an event out before it waits, as Home's stream does. So an
    /// answer that comes first must not let go of the wait.
    #[test]
    fn news_come_beside_the_events_and_no_event_is_lost() {
        let mut host = FakeHost::new();
        let news = |text: &str| Ok(text.as_bytes().to_vec());
        let refused = HostError::Denied("over".into());
        let answers = [news("a"), news("b"), news("b"), Err(refused)];
        host.answers.insert("summary".into(), answers.into());
        let mut events = Late(vec![
            (0, Event::Opened),
            (2, Event::Pressed("press".into())),
            (2, Event::Closed),
        ]);
        let mut app = Reader::default();
        drive(run(&mut app, &mut host, &mut events)).unwrap();
        assert_eq!(app.seen, ["a", "b", "press", "b"]);
        assert!(app.over);
        let asked = host.calls.iter().map(|call| call.params.clone());
        let asked: Vec<_> = asked.map(|it| String::from_utf8(it).unwrap()).collect();
        assert_eq!(asked[..2], [r#"{"seen":0}"#, r#"{"seen":1}"#]);
        assert_eq!(asked.len(), 4, "one call at a time: {asked:?}");
        // One screen at the start, one for each change, and none for the refusal.
        assert_eq!(host.presented().len(), 5);
        assert_eq!(host.now, 10 + 20 + 40, "it waits as long as the app says");
    }

    #[test]
    fn a_call_without_its_right_is_refused() {
        let mut host = FakeHost::new();
        let call = Call {
            grant: "none".into(),
            resource: "localhost://people/app/summary".into(),
            operation: "summary".into(),
            params: b"{}".to_vec(),
        };
        assert!(matches!(drive(host.call(call)), Err(HostError::Denied(_))));
    }

    #[test]
    fn a_refused_call_or_screen_ends_the_app_with_its_reason() {
        let mut host = FakeHost::new();
        let pressed = || Script(vec![Event::Pressed("open".into())]);
        let error = drive(run(&mut Notes::default(), &mut host, &mut pressed())).unwrap_err();
        assert_eq!(error.to_string(), "the app has no part named greeting");
        host.deny_grants = true;
        let error = drive(run(&mut Notes::default(), &mut host, &mut pressed())).unwrap_err();
        assert!(matches!(error, HostError::Denied(_)));
        let mut long = Notes {
            note: "a".repeat(1001),
            ..Default::default()
        };
        let shown = host.presented().len();
        let error = drive(run(&mut long, &mut host, &mut pressed())).unwrap_err();
        assert!(matches!(error, HostError::Invalid(_)), "{error}");
        assert_eq!(host.presented().len(), shown);
    }

    #[test]
    fn a_read_gives_no_bytes_when_it_is_too_long_or_its_ending_fails() {
        use crate::host::WholeRead;
        assert!(WholeRead::new(0).is_err());
        let read = |ending| {
            let mut read = WholeRead::new(4).unwrap();
            read.push(b"ab").unwrap();
            read.push(b"cd").unwrap();
            read.finish(ending)
        };
        assert_eq!(read(Ok(())).unwrap(), b"abcd");
        let broken = HostError::Unavailable("the file is gone".into());
        assert_eq!(read(Err(broken.clone())).unwrap_err(), broken);
        let mut long = WholeRead::new(4).unwrap();
        long.push(b"abc").unwrap();
        assert!(long.push(b"de").is_err());
    }

    /// An app that answers each message and keeps what became of its own.
    #[derive(Default)]
    struct Letters {
        right: Option<String>,
        may_send: String,
        came: Vec<String>,
    }

    impl App for Letters {
        fn screen(&self) -> Result<Document, String> {
            let mut page = Document::new();
            page.heading(1, "Letters")?;
            page.paragraph(&self.came.join(" "))?;
            Ok(page)
        }

        fn messages(&self) -> Option<String> {
            self.right.clone()
        }

        async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
            match event {
                Event::Opened => {
                    let grant = bus.request_grant(messages::MAY_SEND, &[messages::MESSAGE], "send");
                    self.may_send = grant.await?.id;
                    let grant =
                        bus.request_grant(messages::MAY_RECEIVE, &[messages::MESSAGE], "get");
                    self.right = Some(grant.await?.id);
                    let person = bus.choose_person("whom to write to").await?;
                    bus.send_message(&person.conversation, &self.may_send, "hello", &[])
                        .await?;
                }
                Event::Closed => self.right = None,
                _ => {}
            }
            Ok(())
        }

        async fn on_message<B: Bus>(
            &mut self,
            event: MessageEvent,
            bus: &mut B,
        ) -> Result<(), HostError> {
            match event {
                MessageEvent::Received(message) => {
                    let to = message.sender.conversation;
                    bus.send_message(&to, &self.may_send, "thank you", &[])
                        .await?;
                    self.came.push(message.body);
                }
                MessageEvent::Changed(id, state) => self.came.push(format!("{id}:{state:?}")),
            }
            Ok(())
        }
    }

    /// Waits for good after its events, as Home does while the app is open.
    struct Open(Vec<Event>);

    impl Events for Open {
        async fn next(&mut self) -> Option<Event> {
            match self.0.is_empty() {
                true => std::future::pending().await,
                false => Some(self.0.remove(0)),
            }
        }
    }

    #[test]
    fn messages_come_to_an_app_beside_its_events_while_it_has_the_right() {
        let ann = Person {
            conversation: "word-of-ann".into(),
            name: "Ann".into(),
        };
        let letter = |body: &str| {
            Ok(MessageEvent::Received(Message {
                id: "m-1".into(),
                sender: ann.clone(),
                body: body.into(),
                attachments: Vec::new(),
            }))
        };
        let nothing = || Err(MessageError::Timeout("nothing came".into()));
        let not_ready = || Err(MessageError::Busy("one moment".into()));
        let run_with = |events: Vec<Event>, messages: Vec<_>| {
            let mut host = FakeHost::new();
            host.contacts = vec![ann.clone()];
            host.messages = messages.into();
            let mut app = Letters::default();
            let mut events = Open(events);
            {
                let mut running = std::pin::pin!(run(&mut app, &mut host, &mut events));
                let mut context = std::task::Context::from_waker(std::task::Waker::noop());
                let ended = running.as_mut().poll(&mut context);
                assert!(ended.is_pending(), "{ended:?}");
            }
            (app, host)
        };
        let delivered = Ok(MessageEvent::Changed("sent-0".into(), Delivery::Delivered));
        let all = vec![
            nothing(),
            letter("one"),
            not_ready(),
            delivered,
            letter("two"),
        ];
        let (app, host) = run_with(vec![Event::Opened], all);
        assert_eq!(app.came, ["one", "sent-0:Delivered", "two"]);
        let texts: Vec<_> = host.sent.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["hello", "thank you", "thank you"]);
        assert_eq!(
            host.now, MESSAGE_PAUSE_MS,
            "it waited where Home was not ready"
        );
        assert_eq!(host.presented().len(), 4, "a new screen after each message");

        // Without the right nothing is asked for, and a refusal ends it.
        let (app, host) = run_with(Vec::new(), vec![letter("one")]);
        assert!(app.came.is_empty() && host.messages.len() == 1);
        let gone = Err(MessageError::NoCapability("taken back".into()));
        let (app, host) = run_with(vec![Event::Opened], vec![gone, letter("one")]);
        assert!(app.came.is_empty() && host.messages.len() == 1);
    }
}
