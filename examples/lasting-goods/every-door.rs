//! Goes once through every door that ElastOS 3.0 froze and that no other app on
//! the shelf uses, and shows what it found. It is a measuring tool, not an app
//! for people.
//!
//! What differs from run to run (the random bytes, the version of ElastOS) is
//! never shown, only whether it was there.
wit_bindgen::generate!({
    path: ["wit/core-0.1", "wit/ui-0.2"],
    inline: "package elastos:doors; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:doors/app",
    generate_all,
});

use elastos::core::capabilities::request;
use elastos::core::types::{BusError, Event, InvokeRequest};
use elastos::core::{clock, identity, providers, random, runtime};
use elastos::ui::ui::{
    present, Block, Button, Choice, ChoiceState, Image, Item, Nested, Selection, Span,
};
use std::future::Future;
use std::task::Poll;
use wit_bindgen::StreamResult;

const NOTES: &str = "localhost://Users/self/.AppData/every-door/notes.txt";

struct Doors;

fn plain(text: impl Into<String>) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

fn control(action: &str, label: &str, grant: Option<&str>) -> Button {
    Button {
        action: action.to_string(),
        label: plain(label),
        grant: grant.map(str::to_string),
    }
}

fn facts() -> Vec<String> {
    let (about, who) = (runtime::info(), identity::context());
    let there = |value: &str| if value.is_empty() { "missing" } else { "there" };
    vec![
        format!("interface: {}", about.abi),
        format!("version of ElastOS: {}", there(&about.runtime_version)),
        format!("this app: {}", about.capsule_cid.unwrap_or_default()),
        format!("named: {}", who.capsule),
        format!("person: {}", who.principal.unwrap_or_default()),
        format!("their identity: {}", who.principal_did.is_some()),
        format!("session: {}", who.session),
        format!("device: {}", who.device.unwrap_or_default()),
    ]
}

/// Everything a list may hold, in one list.
fn nested(grant: &str) -> Vec<Nested> {
    vec![
        Nested::Heading((3, plain("In a list"))),
        Nested::Paragraph(vec![
            Span::Strong("strong ".into()),
            Span::Emphasis("soft ".into()),
            Span::Code("code".into()),
        ]),
        Nested::CodeBlock("let door = open;".into()),
        Nested::Quote(vec![plain("said once"), plain("said twice")]),
        Nested::List((true, vec![plain("first"), plain("second")])),
        Nested::Rule,
        Nested::Image(Image {
            grant: grant.into(),
            alt: "a picture in a list".into(),
        }),
        Nested::Button(control("in.button", "Button", None)),
        Nested::Composer(control("in.field", "Field", None)),
        Nested::Choice(Choice {
            control: control("in.choice", "Choice", None),
            state: ChoiceState::Select(Selection {
                options: vec!["one".into(), "two".into()],
                selected: "one".into(),
            }),
        }),
    ]
}

async fn show(lines: &[String], grant: Option<&str>) -> Result<(), BusError> {
    let mut page = vec![
        Block::Heading((1, plain("Every door"))),
        Block::List((
            false,
            lines
                .iter()
                .map(|line| Item::Spans(plain(line.clone())))
                .collect(),
        )),
        Block::Button(control("go", "Go through", grant)),
    ];
    if let Some(grant) = grant {
        page.push(Block::CodeBlock("fn door() {}".into()));
        page.push(Block::Quote(vec![plain("a quote")]));
        page.push(Block::Image(Image {
            grant: grant.into(),
            alt: "a picture".into(),
        }));
        page.push(Block::List((false, vec![Item::Blocks(nested(grant))])));
    }
    present(page).await
}

/// Runs both, and gives what the first one gave.
async fn both<T>(first: impl Future<Output = T>, second: impl Future<Output = ()>) -> T {
    let (mut first, mut second) = (std::pin::pin!(first), std::pin::pin!(second));
    let (mut answer, mut done) = (None, false);
    std::future::poll_fn(|context| {
        if answer.is_none() {
            if let Poll::Ready(value) = first.as_mut().poll(context) {
                answer = Some(value);
            }
        }
        done = done || second.as_mut().poll(context).is_ready();
        match done {
            true => answer.take().map_or(Poll::Pending, Poll::Ready),
            false => Poll::Pending,
        }
    })
    .await
}

/// Asks for the right to `operation` and makes one call with it, with `body` if
/// there is one. It gives a line about what came back, and the right to read a
/// picture when a picture came.
async fn call(operation: &str, body: Option<Vec<u8>>) -> (String, Option<String>) {
    let actions = vec![operation.to_string()];
    let asked = request(NOTES.to_string(), actions, "keep a note".to_string());
    let (grant, ends) = match asked.await {
        Ok(grant) => (grant.id, grant.expires_at_ms),
        Err(error) => return (format!("{operation}: not asked, {error:?}"), None),
    };
    let request = InvokeRequest {
        resource: NOTES.to_string(),
        operation: operation.to_string(),
        grant: Some(grant.clone()),
        params: match operation {
            "read" => br#"{"max_bytes":4096}"#.to_vec(),
            _ => Vec::new(),
        },
    };
    // The body goes out while the call is open.
    let answer = match body {
        None => providers::invoke(request, None).await,
        Some(bytes) => {
            let (mut writer, reader) = wit_stream::new();
            let sent = async move { drop(writer.write_all(bytes).await) };
            both(providers::invoke(request, Some(reader)), sent).await
        }
    };
    let (status, mut stream, ending) = match answer {
        Ok(answer) => answer,
        Err(error) => return (format!("{operation}: {error:?}"), None),
    };
    let mut bytes = Vec::new();
    loop {
        let (result, piece) = stream.read(Vec::with_capacity(4096)).await;
        bytes.extend_from_slice(&piece);
        if !matches!(result, StreamResult::Complete(_)) {
            break;
        }
    }
    let ended = match ending.await {
        Ok(()) => "whole".to_string(),
        Err(error) => format!("{error:?}"),
    };
    if bytes.starts_with(b"\x89PNG") {
        let line = format!("{operation}: {} a picture {ended}", status.status);
        return (line, Some(grant));
    }
    let text = String::from_utf8_lossy(&bytes);
    let line = format!("{operation}: {} {text:?} {ended}, ends {ends:?}", status.status);
    (line, None)
}

/// One line about every event an app can get.
fn heard(event: &Event) -> String {
    match event {
        Event::UserInput(bytes) => format!("keys: {} bytes", bytes.len()),
        Event::Message(bytes) => format!("message: {} bytes", bytes.len()),
        Event::GrantRevoked(grant) => format!("taken back: {grant}"),
        Event::Opened => "opened".into(),
        Event::Closed => "closed".into(),
        Event::Cancelled(action) => format!("cancelled: {action}"),
        Event::Confirmed(action) => format!("confirmed: {action}"),
        Event::TabSelected(action) => format!("tab: {action}"),
        Event::Pressed(action) => format!("pressed: {action}"),
        Event::TextSubmitted((action, text)) => format!("text: {action} {text}"),
        Event::ToggleChanged((action, on)) => format!("toggle: {action} {on}"),
        Event::SelectChanged((action, option)) => format!("select: {action} {option}"),
        Event::FilePicked((action, grant)) => format!("file: {action} {grant}"),
        Event::StopRequested => "stop".into(),
    }
}

impl exports::elastos::core::lifecycle::Guest for Doors {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut lines = facts();
        lines.push(format!("clock at the start: {}", clock::now_ms()));
        lines.push(format!("random bytes: {}", random::fill(32).len()));
        show(&lines, None).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested) {
                break;
            }
            lines = vec![heard(&event)];
            let mut held = None;
            if matches!(&event, Event::Pressed(action) if action == "go") {
                let before = clock::now_ms();
                clock::sleep_until_ms(before + 5).await;
                let slept = clock::now_ms() >= before + 5;
                lines.push(format!("slept: {slept}"));
                let note = Some(br#"{"note":"kept"}"#.to_vec());
                lines.push(call("write", note).await.0);
                let (line, picture) = call("read", None).await;
                lines.push(line);
                held = picture;
            }
            show(&lines, held.as_deref()).await?;
        }
        Ok(())
    }
}

export!(Doors);
