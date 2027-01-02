//! Postcards to a contact, and the ones that come back.

use elastos_capsule_os::messages::{MAY_RECEIVE, MAY_SEND, MAY_TELL, MESSAGE};
use elastos_capsule_os::{
    export_app, App, Block, Bus, Choice, Control, Delivery, Document, Event, HostError,
    MessageError, MessageEvent, Person,
};

#[derive(Default)]
struct Postcard {
    to: Option<Person>,
    said: String,
    may_send: Option<String>,
    may_receive: Option<String>,
    may_tell: Option<String>,
    tell: bool,
    /// The cards that went out, and what is known of each. The last one is the newest.
    sent: Vec<(String, String)>,
    /// A card that came and has not been shown yet.
    came: Option<String>,
}

impl App for Postcard {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Postcard")?;
        page.button("choose", "Choose a contact")?;
        if let Some(to) = &self.to {
            // The person reads in the field itself who gets the card.
            page.text_field("card", &format!("Write a postcard to {}", to.name))?;
        }
        if self.may_receive.is_none() {
            page.button("wait", "Show me my postcards")?;
        } else {
            page.push(Block::Choice {
                control: Control::new("tell", "Tell senders that I saw their card"),
                state: Choice::Toggle(self.tell),
            })?;
            if !self.sent.is_empty() {
                page.button("where", "Where is my card?")?;
            }
        }
        for (_, known) in self.sent.iter().rev().take(8) {
            page.paragraph(known)?;
        }
        page.paragraph(&self.said)?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        match event {
            // [choose]
            Event::Pressed(action) if action == "choose" => {
                // Home shows the contacts. This app learns the name of one of them.
                match home.choose_person("write a postcard to").await {
                    Ok(person) => self.to = Some(person),
                    Err(why) => self.said = format!("Nobody was chosen: {why}"),
                }
            }
            // [/choose]
            // [again]
            Event::Opened if self.to.is_some() => {
                // The word of the conversation finds the same person again. Saved, it does so
                // after a restart too. This one may not be a contact any more.
                let word = self.to.take().map(|to| to.conversation).unwrap_or_default();
                self.to = home.person_again(&word).await.ok();
            }
            // [/again]
            Event::TextSubmitted { text, .. } => {
                self.said =
                    match keep(&mut self.may_send, home, MAY_SEND, "send your postcard").await {
                        Ok(right) => self.send(home, &right, &text).await,
                        Err(why) => format!("Not sent: {why}"),
                    }
            }
            // [shown]
            Event::ToggleChanged { on, .. } => {
                self.tell = on;
                if !on {
                    return Ok(());
                }
                let why = "tell senders that you saw their card";
                let right = match keep(&mut self.may_tell, home, MAY_TELL, why).await {
                    Ok(right) => right,
                    Err(why) => {
                        self.tell = false;
                        self.said = format!("Not allowed: {why}");
                        return Ok(());
                    }
                };
                // Keep the card until Home accepts the report.
                if let Some(id) = &self.came {
                    if home.message_shown(&right, id).await.is_ok() {
                        self.came = None;
                    }
                }
            }
            // [/shown]
            // [look-up]
            Event::Pressed(action) if action == "where" => {
                if let (Some(right), Some((id, _))) = (&self.may_receive, self.sent.last()) {
                    let id = id.clone();
                    match home.message_state(right, &id).await {
                        Ok(state) => self.said = self.became(&id, state),
                        Err(why) => self.said = why.to_string(),
                    }
                }
            }
            // [/look-up]
            Event::Pressed(_) => {
                let why = "show your postcards";
                if let Err(why) = keep(&mut self.may_receive, home, MAY_RECEIVE, why).await {
                    self.said = format!("Not allowed: {why}");
                }
            }
            Event::GrantRevoked(ended) => {
                self.may_send.take_if(|kept| *kept == ended);
                self.may_receive.take_if(|kept| *kept == ended);
                if self.may_tell.take_if(|kept| *kept == ended).is_some() {
                    self.tell = false;
                }
            }
            _ => {}
        }
        Ok(())
    }

    // [receive]
    /// While this names a right, each message comes to `on_message`.
    fn messages(&self) -> Option<String> {
        self.may_receive.clone()
    }

    /// When this returns, the app is finished with the message.
    async fn on_message<B: Bus>(
        &mut self,
        event: MessageEvent,
        _home: &mut B,
    ) -> Result<(), HostError> {
        self.said = match event {
            MessageEvent::Received(card) => {
                let said = format!("{} writes: {}", card.sender.name, card.body);
                self.to = Some(card.sender);
                self.came = Some(card.id);
                said
            }
            // It can be a card from before the last one.
            MessageEvent::Changed(id, state) => self.became(&id, state),
        };
        Ok(())
    }
    // [/receive]
}

// [say]
/// No more than what is known.
fn say(id: &str, state: Delivery) -> String {
    match state {
        Delivery::Waiting => format!("{id} waits in your Home."),
        Delivery::Delivered => format!("{id} is in the other Home."),
        // An app there may say so only when its person allows it.
        Delivery::Shown => format!("{id} was on their screen."),
        Delivery::Failed(why) => format!("{id} did not go: {why}"),
        Delivery::Expired => format!("{id} waited for seven days."),
    }
}
// [/say]

// [keep]
/// Each question disturbs the person, so the app keeps the right while it runs. It is a right for
/// one kind of call, and it says nothing about whom the app may write to.
async fn keep<B: Bus>(
    kept: &mut Option<String>,
    home: &mut B,
    right: &str,
    why: &str,
) -> Result<String, HostError> {
    match kept {
        Some(right) => Ok(right.clone()),
        None => {
            let grant = home.request_grant(right, &[MESSAGE], why).await?;
            Ok(kept.insert(grant.id).clone())
        }
    }
}
// [/keep]

// [send]
impl Postcard {
    async fn send<B: Bus>(&mut self, home: &mut B, right: &str, card: &str) -> String {
        let Some(to) = &self.to else {
            return "Choose a contact first.".into();
        };
        // The last value names files that this app may read. The other person gets the names, not the files.
        match home.send_message(&to.conversation, right, card, &[]).await {
            // Your Home has it and takes care of it. What becomes of it comes to `on_message`.
            Ok(id) => {
                let said = format!("{id} is on its way to {}.", to.name);
                self.sent.push((id, said.clone()));
                said
            }
            // Nobody knows yet whether Home has it. The app must not send it again by itself.
            Err(MessageError::Timeout(id)) => {
                let said = format!("Not certain yet: {id}");
                self.sent.push((id, said.clone()));
                said
            }
            Err(why) => format!("Not sent: {why}"),
        }
    }

    fn became(&mut self, id: &str, state: Delivery) -> String {
        let said = say(id, state);
        if let Some(card) = self.sent.iter_mut().find(|(sent, _)| sent == id) {
            card.1 = said.clone();
        }
        said
    }
}
// [/send]

export_app!(Postcard, messages);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};

    fn ann() -> Person {
        Person {
            conversation: "word-of-ann".into(),
            name: "Ann".into(),
        }
    }

    // [test]
    #[test]
    fn a_card_goes_to_the_person_that_was_chosen() {
        let (mut app, mut home) = (Postcard::default(), FakeHost::new());
        home.contacts = vec![ann()];
        drive(app.on_event(Event::Pressed("choose".into()), &mut home)).unwrap();
        let card = Event::text_submitted("card".into(), "Greetings".into());
        drive(app.on_event(card, &mut home)).unwrap();
        assert_eq!(home.sent, [("word-of-ann".into(), "Greetings".into())]);
        assert_eq!(app.said, "sent-0 is on its way to Ann.");
    }
    // [/test]

    #[test]
    fn a_person_who_is_no_contact_any_more_is_forgotten() {
        let (mut app, mut home) = (Postcard::default(), FakeHost::new());
        app.to = Some(ann());
        home.contacts = vec![ann()];
        drive(app.on_event(Event::Opened, &mut home)).unwrap();
        assert_eq!(app.to, Some(ann()));
        home.contacts.clear();
        drive(app.on_event(Event::Opened, &mut home)).unwrap();
        assert_eq!(app.to, None);
    }

    #[test]
    fn a_sender_hears_of_it_only_when_the_person_wants_that() {
        let (mut app, mut home) = (Postcard::default(), FakeHost::new());
        drive(app.on_event(Event::Pressed("wait".into()), &mut home)).unwrap();
        let card = MessageEvent::Received(elastos_capsule_os::Message {
            id: "m-1".into(),
            sender: ann(),
            body: "Hello".into(),
            attachments: Vec::new(),
        });
        drive(app.on_message(card, &mut home)).unwrap();
        assert_eq!(app.said, "Ann writes: Hello");
        assert!(home.shown.is_empty());
        let tell = |on| Event::ToggleChanged {
            action: "tell".into(),
            on,
        };
        drive(app.on_event(tell(true), &mut home)).unwrap();
        assert_eq!(home.shown, ["m-1"]);
        drive(app.on_event(tell(false), &mut home)).unwrap();
        assert!(app.screen().unwrap().blocks().contains(&Block::Choice {
            control: Control::new("tell", "Tell senders that I saw their card"),
            state: Choice::Toggle(false),
        }));
        assert_eq!(home.shown, ["m-1"]);
    }

    #[test]
    fn switching_back_on_keeps_the_card_and_asks_only_once() {
        let (mut app, mut home) = (Postcard::default(), FakeHost::new());
        let tell = |on| Event::ToggleChanged {
            action: "tell".into(),
            on,
        };
        drive(app.on_event(tell(true), &mut home)).unwrap();
        app.came = Some("m-2".into());
        drive(app.on_event(tell(false), &mut home)).unwrap();
        assert!(home.shown.is_empty());
        assert_eq!(app.came.as_deref(), Some("m-2"));
        drive(app.on_event(tell(true), &mut home)).unwrap();
        assert_eq!(home.grants().len(), 1);
        assert_eq!(home.shown, ["m-2"]);
        assert!(app.came.is_none());
    }

    #[test]
    fn what_comes_late_stands_at_the_card_that_it_is_about() {
        let shows = |app: &Postcard, text: &str| {
            app.screen().unwrap().blocks().contains(&Block::Paragraph {
                spans: vec![elastos_capsule_os::Span::Plain(text.into())],
            })
        };
        let (mut app, mut home) = (Postcard::default(), FakeHost::new());
        app.to = Some(ann());
        home.contacts = vec![ann()];
        for card in ["One", "Two"] {
            let card = Event::text_submitted("card".into(), card.into());
            drive(app.on_event(card, &mut home)).unwrap();
        }
        let late = MessageEvent::Changed("sent-0".into(), Delivery::Delivered);
        drive(app.on_message(late, &mut home)).unwrap();
        assert!(shows(&app, "sent-0 is in the other Home."));
        assert!(shows(&app, "sent-1 is on its way to Ann."));
        assert_eq!(app.sent.len(), 2);
    }

    #[test]
    fn nothing_is_sent_when_the_person_says_no() {
        let (mut app, mut home) = (Postcard::default(), FakeHost::new());
        app.to = Some(ann());
        home.deny_grants = true;
        let card = Event::text_submitted("card".into(), "Greetings".into());
        drive(app.on_event(card, &mut home)).unwrap();
        assert!(app.said.starts_with("Not sent"));
        assert!(home.sent.is_empty());
    }
}
