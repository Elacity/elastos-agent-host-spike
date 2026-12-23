//! What an app writes, and the loop that runs it.

use std::future::Future;

use crate::host::{Bus, HostError};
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

/// Show the app's screen, then bring it each event until there are no more.
pub async fn run(
    app: &mut impl App,
    bus: &mut impl Bus,
    events: &mut impl Events,
) -> Result<(), HostError> {
    let mut shown = app.screen()?;
    bus.present(&shown).await?;
    // A right can end just before the app shows its picture. Home then refuses
    // the screen, and the app hears why with the next event. So the refusal
    // waits for that event: only the end of this very right explains it, and
    // anything else ends the app with Home's reason.
    let mut refused: Option<(HostError, String)> = None;
    while let Some(event) = events.next().await {
        let owed = refused.is_some();
        if let Some((why, picture)) = refused.take() {
            if !matches!(&event, Event::GrantRevoked(ended) if *ended == picture) {
                return Err(why);
            }
        }
        // Home waits for a new screen after everything a person sends. It sends
        // these by itself, also right at the start; an app that they do not
        // change keeps its screen, so a press under way still fits it.
        let by_home = matches!(
            event,
            Event::Opened | Event::Closed | Event::Message(_) | Event::GrantRevoked(_)
        );
        app.on_event(event, bus).await?;
        let screen = app.screen()?;
        if owed || !by_home || screen != shown {
            match (bus.present(&screen).await, screen.picture_grant()) {
                (Ok(()), _) => shown = screen,
                (Err(why @ HostError::Denied(_)), Some(picture)) => {
                    refused = Some((why, picture.to_string()));
                }
                (Err(why), _) => return Err(why),
            }
        }
    }
    refused.map_or(Ok(()), |(why, _)| Err(why))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{drive, FakeHost};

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
}
