//! An app that writes to a person by their Elastos Number, as one uses a phone.
//!
//! README.md beside this file says how to try it. The app knows no connection
//! and no device. It sends to `elastos://messaging:1234-5678`, and Home finds
//! the person and where they are now. The interface is `elastos:messaging@0.1`,
//! unchanged: a number is one more way to say who the person is.
wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/messaging-0.1"],
    inline: "package example:call-by-number; world app {
        include elastos:core/core@0.1.0;
        import elastos:ui/ui@0.2.0;
        import elastos:messaging/inbox@0.1.0;
    }",
    world: "example:call-by-number/app",
    generate_all,
});

use elastos::core::types::{BusError, Event};
use elastos::messaging::inbox::{next_event, send};
use elastos::messaging::types::{InboxEvent, MessagingError};
use elastos::ui::ui::{present, Block, Button, Span};

struct Capsule;

fn plain(text: impl Into<String>) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

fn button(action: &str, label: &str) -> Button {
    Button { action: action.into(), label: plain(label), grant: None }
}

/// Home's own words. They never say more than that the number leads to nobody
/// whom the person knows.
fn words(error: MessagingError) -> String {
    match error {
        MessagingError::Unreachable(why)
        | MessagingError::Busy(why)
        | MessagingError::Rejected(why)
        | MessagingError::NoCapability(why)
        | MessagingError::Offline(why)
        | MessagingError::Timeout(why)
        | MessagingError::PayloadTooLarge(why) => format!("Not sent: {why}."),
    }
}

/// The rights that the owner gave while this app is open.
#[derive(Default)]
struct Allowed(Vec<&'static str>);

impl Allowed {
    /// The owner says yes to each right once, in Inbox.
    async fn to(&mut self, verb: &'static str, reason: &str) -> Result<(), String> {
        if !self.0.contains(&verb) {
            let right = format!("elastos://messaging/inbox/{verb}");
            let asked = elastos::core::capabilities::request(right, vec!["message".into()], reason.into());
            asked.await.map_err(|_| "Home did not allow it.")?;
            self.0.push(verb);
        }
        Ok(())
    }
}

async fn write(allowed: &mut Allowed, number: &str, text: String) -> Result<String, String> {
    allowed.to("send", "write to the person with this number").await?;
    let sent = send(format!("elastos://messaging:{number}"), text, Vec::new()).await;
    sent.map(|_| format!("{number} has your message.")).map_err(words)
}

async fn look(allowed: &mut Allowed) -> Result<String, String> {
    allowed.to("next_event", "show what people write to you").await?;
    Ok(match next_event().await {
        Ok(InboxEvent::Received((_, _, text, _))) => format!("Somebody you know writes: {text}"),
        Ok(InboxEvent::Delivered(_)) => "Your message has arrived.".into(),
        Ok(InboxEvent::Read(_)) => "The other app is finished with your message.".into(),
        Err(_) => "Nothing new.".into(),
    })
}

async fn show(number: &str, said: &str) -> Result<(), BusError> {
    let who = match number.is_empty() {
        true => "Type the number of somebody you know, like 1234-5678.".to_string(),
        false => format!("You write to {number}."),
    };
    let mut page = vec![Block::Heading((1, plain("Call by number"))), Block::Paragraph(plain(who))];
    page.push(Block::Composer(button("number", "Number")));
    if !number.is_empty() {
        page.push(Block::Composer(button("message", "Message")));
    }
    page.push(Block::Button(button("look", "Look for messages")));
    if !said.is_empty() {
        page.push(Block::Paragraph(plain(said)));
    }
    present(page).await
}

impl exports::elastos::core::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let (mut number, mut allowed) = (String::new(), Allowed::default());
        show(&number, "").await?;
        while let Some(event) = events.next().await {
            let said = match event {
                Event::TextSubmitted((action, text)) if action == "number" => {
                    number = text.trim().to_string();
                    Ok(String::new())
                }
                Event::TextSubmitted((_, text)) => write(&mut allowed, &number, text).await,
                Event::Pressed(_) => look(&mut allowed).await,
                Event::StopRequested => break,
                _ => continue,
            };
            show(&number, &said.unwrap_or_else(|why| why)).await?;
        }
        Ok(())
    }
}

export!(Capsule);
