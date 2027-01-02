//! The only file that calls Home. It turns what Home says into what the app
//! knows, and holds two waits open side by side: one for the person, and one for
//! the next message while the app wants one.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

use elastos_capsule_os::parts::{Brought, Loader};
use elastos_capsule_os::{Block, Choice, Control, Document, HostError, Span};

use crate::app::{Desk, File, Happening, Post, Right, Sent, Shelves};
use crate::maker::{Checked, Maker};
use crate::shelf::MOST_BYTES;

wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2", "wit/modules-0.1", "wit/messaging-0.1"],
    inline: "package two-shelves:app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:modules/modules@0.1.0; import elastos:messaging/inbox@0.1.0; }",
    world: "two-shelves:app/app",
    generate_all,
});

use elastos::core::types::{BusError, Event, InvokeRequest};
use elastos::core::{capabilities, providers};
use elastos::messaging::inbox;
use elastos::messaging::types::{InboxEvent, MessagingError};
use elastos::modules::modules;
use elastos::ui::ui;

elastos_capsule_os::__same_error!(to_host_error, BusError, HostError);
elastos_capsule_os::__same_error!(to_bus_error, HostError, BusError);

const FOLDER: &str = "localhost://Users/self/Documents/Two-Shelves/";

/// What the maker of the module handed out, put here before the build.
const MAKER: &str = include_str!("../from-the-maker/maker.json");
const RECORD: &[u8] = include_bytes!("../from-the-maker/record.json");

struct Program;

#[derive(Default)]
struct Home {
    grants: Vec<(Right, String)>,
    shown: Option<Document>,
    /// The app's own check that its modules are those its signature names.
    loader: Loader,
}

/// One right as Home knows it: the resource, the action, and why.
fn request(right: Right) -> (String, &'static str, &'static str) {
    match right {
        Right::Read => (format!("{FOLDER}*"), "read", "open your shelf"),
        Right::Write => (format!("{FOLDER}*"), "write", "save your shelf"),
        Right::Send => (
            "elastos://messaging/inbox/send".into(),
            "message",
            "send your open books to your friend",
        ),
        Right::Receive => (
            "elastos://messaging/inbox/next_event".into(),
            "message",
            "take your friend's shelf",
        ),
    }
}

/// Every byte of one answer, or none. Gives Home's word for how it went too.
async fn invoke(request: InvokeRequest, most: usize) -> Result<(String, Vec<u8>), HostError> {
    let answer = providers::invoke(request, None).await;
    let (status, mut stream, ending) = answer.map_err(to_host_error)?;
    let mut read = elastos_capsule_os::WholeRead::new(most)?;
    loop {
        let (result, piece) = stream.read(Vec::with_capacity(16 * 1024)).await;
        read.push(&piece)?;
        match result {
            wit_bindgen::StreamResult::Complete(_) => {}
            wit_bindgen::StreamResult::Dropped => break,
            wit_bindgen::StreamResult::Cancelled => {
                return Err(HostError::Unavailable("the answer was cut short".into()));
            }
        }
    }
    let bytes = read.finish(ending.await.map_err(to_host_error))?;
    Ok((status.status, bytes))
}

impl Home {
    fn grant(&self, right: Right) -> Result<String, HostError> {
        let held = self.grants.iter().find(|(held, _)| *held == right);
        let held = held.map(|(_, id)| id.clone());
        held.ok_or_else(|| HostError::Denied("the app has no right to that".into()))
    }

    fn call(
        &self,
        right: Right,
        file: &str,
        params: serde_json::Value,
    ) -> Result<InvokeRequest, HostError> {
        Ok(InvokeRequest {
            resource: format!("{FOLDER}{file}"),
            operation: if right == Right::Read {
                "read"
            } else {
                "write"
            }
            .into(),
            grant: Some(self.grant(right)?),
            params: params.to_string().into_bytes(),
        })
    }
}

impl Desk for Home {
    fn holds(&self, right: Right) -> bool {
        self.grant(right).is_ok()
    }

    async fn ask(&mut self, right: Right) -> Result<(), HostError> {
        let (resource, action, why) = request(right);
        let grant = capabilities::request(resource, vec![action.into()], why.into()).await;
        self.grants.push((right, grant.map_err(to_host_error)?.id));
        Ok(())
    }

    async fn show(&mut self, page: &Document) -> Result<(), HostError> {
        let blocks = page
            .blocks()
            .iter()
            .map(block)
            .collect::<Result<Vec<_>, _>>()?;
        ui::present(blocks).await.map_err(to_host_error)?;
        self.shown = Some(page.clone());
        Ok(())
    }

    async fn read(&mut self, file: &str) -> Result<File, HostError> {
        // Asked for as a range, so that Home names the version it gave. One byte
        // more than fits tells a file that is too long from one that is whole.
        let params = serde_json::json!({"offset": 0, "length": MOST_BYTES + 1});
        let (status, bytes) = invoke(self.call(Right::Read, file, params)?, MOST_BYTES + 1).await?;
        if bytes.len() > MOST_BYTES {
            return Err(HostError::Invalid("the file is too long".into()));
        }
        let version = status
            .strip_prefix("ok;revision=")
            .unwrap_or_default()
            .to_string();
        Ok(File { bytes, version })
    }

    async fn write(
        &mut self,
        file: &str,
        text: &str,
        over: Option<&str>,
    ) -> Result<String, HostError> {
        let params = match over {
            Some(version) => serde_json::json!({"content": text, "if_revision": version}),
            None => serde_json::json!({"content": text, "create_only": true}),
        };
        let (_, answer) = invoke(self.call(Right::Write, file, params)?, 64 * 1024).await?;
        let answer: serde_json::Value = serde_json::from_slice(&answer)
            .map_err(|_| HostError::Internal("Home's answer to the save cannot be read".into()))?;
        if answer["status"] == "ok" {
            let version = answer["data"]["revision"].as_str().unwrap_or_default();
            return Ok(version.into());
        }
        if answer["code"] == "revision_conflict" {
            return Err(HostError::Conflict(
                "the file is there already, or somebody changed it.".into(),
            ));
        }
        Err(HostError::Internal(
            answer["message"]
                .as_str()
                .unwrap_or("the save failed")
                .into(),
        ))
    }

    async fn send(&mut self, to: &str, text: &str) -> Sent {
        match inbox::send(to.into(), text.into(), Vec::new()).await {
            Ok(_) => Sent::Arrived,
            // The text of this one is the ID of the message.
            Err(MessagingError::Timeout(id)) => Sent::Unknown(id),
            Err(why) => Sent::Not(reason(why)),
        }
    }

    fn module(&mut self, name: &str) -> Result<Vec<u8>, HostError> {
        self.loader.part(name, || {
            let own = modules::inputs().map_err(to_host_error)?;
            let files = own.dependencies.into_iter();
            Ok(Brought {
                program: own.root,
                files: files.map(|file| (file.name, file.bytes)).collect(),
                makers: own.trusted_creators,
            })
        })
    }

    async fn run(
        &mut self,
        name: &str,
        module: &Checked,
        input: &[u8],
    ) -> Result<Vec<u8>, HostError> {
        let answer = modules::instantiate(name.into(), module.bytes().into(), input.into());
        answer.await.map_err(to_host_error)
    }
}

fn reason(error: MessagingError) -> String {
    match error {
        MessagingError::Unreachable(why)
        | MessagingError::Busy(why)
        | MessagingError::Rejected(why)
        | MessagingError::NoCapability(why)
        | MessagingError::Offline(why)
        | MessagingError::Timeout(why)
        | MessagingError::PayloadTooLarge(why) => why,
    }
}

/// Ask Home for the next message. This says that the last one is dealt with.
async fn next_post() -> Post {
    match inbox::next_event().await {
        Ok(InboxEvent::Received((_, from, text, _))) => Post::Letter { from, text },
        Ok(InboxEvent::Delivered(id)) => Post::Arrived(id),
        // It does not mean that the friend saw anything, so nobody is told.
        Ok(InboxEvent::Read(_)) | Err(MessagingError::Timeout(_)) => Post::Nothing,
        Err(why) => Post::Closed(reason(why)),
    }
}

fn block(block: &Block) -> Result<ui::Block, HostError> {
    let spans = |list: &[Span]| {
        let span = |span: &Span| match span {
            Span::Plain(text) => ui::Span::Plain(text.clone()),
            Span::Strong(text) => ui::Span::Strong(text.clone()),
            Span::Emphasis(text) => ui::Span::Emphasis(text.clone()),
            Span::Code(text) => ui::Span::Code(text.clone()),
        };
        list.iter().map(span).collect::<Vec<_>>()
    };
    let button = |control: &Control| ui::Button {
        action: control.0.clone(),
        label: spans(&control.1),
        grant: control.2.clone(),
    };
    Ok(match block {
        Block::Heading { level, spans: text } => ui::Block::Heading((*level, spans(text))),
        Block::Paragraph { spans: text } => ui::Block::Paragraph(spans(text)),
        Block::Button(control) => ui::Block::Button(button(control)),
        Block::Composer(control) => ui::Block::Composer(button(control)),
        Block::Choice {
            control,
            state: Choice::Toggle(on),
        } => ui::Block::Choice(ui::Choice {
            control: button(control),
            state: ui::ChoiceState::Toggle(*on),
        }),
        Block::Table(table) => ui::Block::Table(ui::Table {
            headers: table.0.clone(),
            rows: table.1.clone(),
        }),
        Block::Card(card) => ui::Block::Card(ui::Card {
            title: card.0.clone(),
            body: card.1.clone(),
        }),
        _ => return Err(HostError::Invalid("this app draws no such block".into())),
    })
}

type Events = wit_bindgen::StreamReader<Event>;
type NextEvent = Pin<Box<dyn Future<Output = (Events, Option<Event>)>>>;
type NextPost = Pin<Box<dyn Future<Output = Post>>>;

enum First {
    Event(Events, Option<Event>),
    Post(Post),
}

fn next_event(mut events: Events) -> NextEvent {
    Box::pin(async move {
        let event = events.next().await;
        (events, event)
    })
}

/// Whichever comes first. The other wait goes on, so nothing that came is lost.
async fn first(event: &mut NextEvent, post: &mut Option<NextPost>) -> First {
    std::future::poll_fn(|context| {
        if let Poll::Ready((events, event)) = event.as_mut().poll(context) {
            return Poll::Ready(First::Event(events, event));
        }
        let Some(wait) = post else {
            return Poll::Pending;
        };
        wait.as_mut().poll(context).map(|came| {
            *post = None;
            First::Post(came)
        })
    })
    .await
}

impl Home {
    /// What this event is for the app, and whether the person did it.
    fn happening(&mut self, event: Event) -> Option<(Happening, bool)> {
        Some(match event {
            Event::Pressed(action) => (Happening::Pressed(action), true),
            Event::TextSubmitted((action, text)) => (Happening::Typed { action, text }, true),
            Event::ToggleChanged((action, on)) => (Happening::Switched { action, on }, true),
            Event::GrantRevoked(ended) => {
                let place = self.grants.iter().position(|(_, id)| *id == ended)?;
                (Happening::Ended(self.grants.remove(place).0), false)
            }
            _ => return None,
        })
    }
}

async fn run(events: Events) -> Result<(), HostError> {
    let mut app = Shelves::new(Maker::read(MAKER, RECORD)?);
    let mut home = Home::default();
    home.show(&app.screen()?).await?;
    let (mut event, mut post) = (next_event(events), None);
    loop {
        if post.is_none() && app.wants_post() {
            post = Some(Box::pin(next_post()) as NextPost);
        }
        let (happening, by_person) = match first(&mut event, &mut post).await {
            First::Post(came) => (Happening::Post(came), false),
            First::Event(_, None | Some(Event::StopRequested)) => return Ok(()),
            First::Event(events, Some(came)) => {
                event = next_event(events);
                match home.happening(came) {
                    Some(known) => known,
                    None => continue,
                }
            }
        };
        if app.ends_run(&happening) {
            return Ok(());
        }
        app.on_happening(happening, &mut home).await;
        // Home waits for a new screen after everything a person does. What comes
        // by itself changes the screen only when there is something new on it, so
        // a press that is under way still fits it.
        let screen = app.screen()?;
        if by_person || home.shown.as_ref() != Some(&screen) {
            home.show(&screen).await?;
        }
    }
}

impl exports::elastos::core::lifecycle::Guest for Program {
    async fn run(events: Events) -> Result<(), BusError> {
        run(events).await.map_err(to_bus_error)
    }
}

export!(Program);
