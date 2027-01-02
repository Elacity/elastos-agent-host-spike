//! An app for tests that speaks the agreed interfaces itself, without the app
//! library. It carries out what a test tells it, one line for each message, and
//! writes down what came of it. `end` gives that back as the reason of its end.
//!
//! Rights stay in one list and are named by their place in it, and people in
//! another.

wit_bindgen::generate!({
    path: [
        "../../../../wit/packages/core-0.1",
        "../../../../wit/packages/ui-0.2",
        "../../../../wit/packages/messaging-0.1",
    ],
    inline: "package elastos:app; world app {
        include elastos:core/core@0.1.0;
        import elastos:ui/ui@0.2.0;
        import elastos:messaging/people@0.1.0;
        import elastos:messaging/inbox@0.1.0;
    }",
    world: "elastos:app/app",
    generate_all,
});

use elastos::core::handles::{self, Grant, Person};
use elastos::core::providers::{self, InvokeRequest};
use elastos::core::types::BusError;
use elastos::messaging::types::{Delivery, InboxEvent, MessagingError};
use elastos::messaging::{inbox, people};
use elastos::ui::ui::{self, Block, Button, Image, Span};
use exports::elastos::core::lifecycle::{Deed, Event, Guest, Input};
use wit_bindgen::StreamReader;

#[derive(Default)]
struct App {
    rights: Vec<Option<Grant>>,
    people: Vec<Person>,
    said: Vec<String>,
}

fn why(error: BusError) -> String {
    match error {
        BusError::Denied(why) => format!("denied({why})"),
        BusError::NotFound(why) => format!("not found({why})"),
        BusError::Invalid(why) => format!("invalid({why})"),
        BusError::Unavailable(why) => format!("unavailable({why})"),
        BusError::Timeout(why) => format!("timeout({why})"),
        BusError::Conflict(why) => format!("conflict({why})"),
        BusError::Internal(why) => format!("internal({why})"),
    }
}

fn undelivered(error: MessagingError) -> String {
    match error {
        MessagingError::Unreachable(why) => format!("unreachable({why})"),
        MessagingError::Busy(why) => format!("busy({why})"),
        MessagingError::Rejected(why) => format!("rejected({why})"),
        MessagingError::NoCapability(why) => format!("no capability({why})"),
        MessagingError::Offline(why) => format!("offline({why})"),
        MessagingError::Timeout(why) => format!("timeout({why})"),
        MessagingError::PayloadTooLarge(why) => format!("too large({why})"),
    }
}

fn state(delivery: Delivery) -> String {
    match delivery {
        Delivery::Waiting => "waiting".into(),
        Delivery::Delivered => "delivered".into(),
        Delivery::Shown => "shown".into(),
        Delivery::Failed(why) => format!("failed({why})"),
        Delivery::Expired => "expired".into(),
    }
}

fn plain(text: &str) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

impl App {
    fn say(&mut self, words: String) {
        self.said.push(words);
    }

    /// The right at this place, or none when it was let go.
    fn right(&self, place: &str) -> Option<&Grant> {
        self.rights.get(place.parse::<usize>().ok()?)?.as_ref()
    }

    fn keep(&mut self, right: Grant) -> String {
        let actions = right.actions().join("+");
        let known = format!("{} {} {actions}", right.key(), right.resource());
        self.rights.push(Some(right));
        format!("{} is {known}", self.rights.len() - 1)
    }

    fn meet(&mut self, person: Person) -> String {
        let known = format!("{} {}", person.conversation(), person.name());
        self.people.push(person);
        format!("{} is {known}", self.people.len() - 1)
    }

    /// One line about people and messages. `None`: it is about something else.
    async fn writes(&mut self, line: &str) -> Option<Result<String, MessagingError>> {
        let words: Vec<_> = line.splitn(4, ' ').collect();
        let word = |at: usize| words.get(at).copied().unwrap_or_default();
        let right = |at: usize| {
            let missing = || MessagingError::NoCapability("this app let go of it".into());
            self.right(word(at)).ok_or_else(missing)
        };
        let done = match word(0) {
            "choose" => people::choose("a test".into())
                .await
                .map(|it| self.meet(it)),
            "again" => people::again(word(1).into()).await.map(|it| self.meet(it)),
            // send <person> <right> <text>
            "send" => {
                async {
                    let to = word(1)
                        .parse()
                        .ok()
                        .and_then(|at: usize| self.people.get(at));
                    let to =
                        to.ok_or_else(|| MessagingError::Rejected("this app knows nobody".into()))?;
                    inbox::send(to, right(2)?, word(3).into(), Vec::new()).await
                }
                .await
            }
            "look" => async { inbox::look_up(right(1)?, word(2).into()).await.map(state) }.await,
            "shown" => {
                async {
                    inbox::shown(right(1)?, word(2).into())
                        .await
                        .map(|()| "told".into())
                }
                .await
            }
            "next" => match async { inbox::next_event(right(1)?).await }.await {
                Ok(InboxEvent::Received(message)) => {
                    let (id, body, files) = (message.id, message.body, message.attachments.len());
                    let sender = self.meet(message.sender);
                    Ok(format!("{id} from {sender}, {body}, {files} files"))
                }
                Ok(InboxEvent::Changed((id, became))) => Ok(format!("{id} {}", state(became))),
                Err(why) => Err(why),
            },
            _ => return None,
        };
        Some(done)
    }

    async fn call(&self, place: &str, resource: &str, operation: &str) -> Result<String, BusError> {
        let on = self
            .right(place)
            .ok_or_else(|| BusError::NotFound("this app let go of it".into()))?;
        let request = InvokeRequest {
            on,
            resource: match resource {
                "" => on.resource(),
                other => other.into(),
            },
            operation: operation.into(),
            params: match operation {
                "read" => br#"{"max_bytes":64}"#.to_vec(),
                _ => b"{}".to_vec(),
            },
        };
        let (status, mut bytes, ending) = providers::invoke(request, None).await?;
        let mut whole = Vec::new();
        loop {
            let (result, piece) = bytes.read(Vec::with_capacity(1024)).await;
            whole.extend(piece);
            if !matches!(result, wit_bindgen::StreamResult::Complete(_)) {
                break;
            }
        }
        ending.await?;
        Ok(format!(
            "{} {}",
            status.status,
            String::from_utf8_lossy(&whole)
        ))
    }

    /// One line of a test.
    async fn does(&mut self, line: &str) {
        let mut words = line.split(' ');
        let mut next = || words.next().unwrap_or_default();
        let (verb, first, second, third) = (next(), next(), next(), next());
        if let Some(done) = self.writes(line).await {
            let done = done.unwrap_or_else(undelivered);
            return self.say(format!("{verb}: {done}"));
        }
        let done = match verb {
            "ask" => handles::request(first.into(), vec![second.into()], "a test".into())
                .await
                .map(|right| self.keep(right)),
            "read" => self.call(first, second, "read").await,
            "call" => self.call(first, second, third).await,
            "drop" => {
                let place = first.parse::<usize>().unwrap_or(usize::MAX);
                let gone = self.rights.get_mut(place).and_then(Option::take);
                Ok(if gone.is_some() { "let go" } else { "nothing" }.into())
            }
            // A screen with one button, and with a picture of a file if one is named.
            "show" => {
                let button = Button {
                    action: "go".into(),
                    label: plain(first),
                    grant: self.right(third),
                };
                let mut page = vec![Block::Button(button)];
                if let Some(grant) = self.right(second) {
                    let alt = "a picture".into();
                    page.push(Block::MediaSurface(Image { grant, alt }));
                }
                let pick = Button {
                    action: "pick".into(),
                    label: plain("Choose"),
                    grant: None,
                };
                page.push(Block::FilePickerIntent(pick));
                ui::present(page).await.map(|it| format!("revision {it}"))
            }
            _ => Err(BusError::Invalid("no such line".into())),
        };
        let done = done.unwrap_or_else(why);
        self.say(format!("{verb}: {done}"));
    }

    fn hears(
        &mut self,
        Input {
            revision,
            action,
            deed,
        }: Input,
    ) {
        let deed = match deed {
            Deed::Pressed => "pressed".into(),
            Deed::Text(text) => format!("text {text}"),
            Deed::TabSelected => "tab".into(),
            Deed::Confirmed => "confirmed".into(),
            Deed::Toggled(on) => format!("toggled {on}"),
            Deed::Selected(option) => format!("selected {option}"),
            Deed::Cancelled => "cancelled".into(),
            Deed::FilePicked(file) => format!("picked, {}", self.keep(file)),
        };
        self.say(format!("on {revision} {action}: {deed}"));
    }
}

struct Program;

impl Guest for Program {
    async fn run(mut events: StreamReader<Event>) -> Result<(), BusError> {
        let mut app = App::default();
        while let Some(event) = events.next().await {
            match event {
                Event::Message(line) => {
                    let line = String::from_utf8_lossy(&line).into_owned();
                    if line == "end" {
                        return Err(BusError::Internal(app.said.join("; ")));
                    }
                    app.does(&line).await;
                }
                Event::Input(input) => app.hears(input),
                Event::GrantRevoked(key) => app.say(format!("over: {key}")),
                Event::Opened => app.say("opened".into()),
                Event::Closed => app.say("closed".into()),
                Event::StopRequested => break,
            }
        }
        Ok(())
    }
}

export!(Program);
