//! Letters: a small app that writes to a contact and shows what comes back.
//!
//! It knows the name of the contact that its person chose, and nothing of who that is or where their Home is. show.py
//! puts it into two Homes.
use elastos_capsule_os::messages::{MAY_RECEIVE, MAY_SEND, MESSAGE};
use elastos_capsule_os::{export_app, App, Bus, Delivery, Document, Event, HostError, MessageEvent, Person};

#[derive(Default)]
struct Letters {
    to: Option<Person>,
    may_send: Option<String>,
    may_receive: Option<String>,
    /// What happened, the newest last.
    lines: Vec<String>,
}

impl Letters {
    fn say(&mut self, line: impl std::fmt::Display) {
        let number = self.lines.len() + 1;
        self.lines.push(format!("{number}. {line}"));
    }

    async fn write<B: Bus>(&mut self, home: &mut B, letter: &str) -> String {
        let Some(to) = &self.to else {
            return "Choose a contact first.".into();
        };
        if self.may_send.is_none() {
            let asked = home.request_grant(MAY_SEND, &[MESSAGE], "send your letters").await;
            match asked {
                Ok(right) => self.may_send = Some(right.id),
                // Nobody said no: the question waits in Inbox.
                Err(HostError::Timeout(why)) => return format!("Not sent: {why} Then send it again."),
                Err(why) => return format!("Not sent: {why}."),
            }
        }
        let Some(right) = &self.may_send else {
            return "Not sent.".into();
        };
        match home.send_message(&to.conversation, right, letter, &[]).await {
            Ok(_) => format!("Your Home takes your letter to {}.", to.name),
            Err(why) => format!("Not sent: {why}."),
        }
    }
}

impl App for Letters {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Letters")?;
        page.button("choose", "Choose a contact")?;
        if let Some(to) = &self.to {
            page.text_field("letter", &format!("Letter to {}", to.name))?;
        }
        if self.may_receive.is_none() {
            page.button("look", "Show what comes")?;
        }
        page.paragraph(self.lines.last().map_or("0. Ready.", String::as_str))?;
        for line in self.lines.iter().rev().skip(1).take(8) {
            page.paragraph(line)?;
        }
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(action) if action == "choose" => match home.choose_person("write a letter to").await {
                Ok(person) => {
                    self.say(format!("Your letters go to {}.", person.name));
                    self.to = Some(person);
                }
                Err(why) => self.say(why),
            },
            Event::Pressed(_) => match home.request_grant(MAY_RECEIVE, &[MESSAGE], "show your letters").await {
                Ok(right) => {
                    self.may_receive = Some(right.id);
                    self.say("Letters come to you here.");
                }
                Err(why) => self.say(why),
            },
            Event::TextSubmitted { text, .. } => {
                let line = self.write(home, &text).await;
                self.say(line);
            }
            Event::GrantRevoked(ended) => {
                self.may_send.take_if(|kept| *kept == ended);
                self.may_receive.take_if(|kept| *kept == ended);
            }
            _ => {}
        }
        Ok(())
    }

    fn messages(&self) -> Option<String> {
        self.may_receive.clone()
    }

    async fn on_message<B: Bus>(&mut self, event: MessageEvent, _home: &mut B) -> Result<(), HostError> {
        match event {
            MessageEvent::Received(letter) => {
                self.say(format!("A letter from {}: {}", letter.sender.name, letter.body));
                self.to = Some(letter.sender);
            }
            MessageEvent::Changed(_, Delivery::Delivered) => self.say("The other Home has your letter."),
            MessageEvent::Changed(_, Delivery::Failed(why)) => self.say(format!("Your letter does not go: {why}.")),
            MessageEvent::Changed(..) => {}
        }
        Ok(())
    }
}

export_app!(Letters, messages);
