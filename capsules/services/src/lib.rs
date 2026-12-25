//! Sharing: what a person shares with their contacts, and what they asked their
//! contacts for. System opens it.
//!
//! The app has one name to ask for, `localhost://services/offers`. Home keeps
//! the list, checks every change and talks to the contacts. The app knows
//! nobody and keeps nothing; what it shows is in `sharing.rs`.
wit_bindgen::generate!({ path: "../../elastos/wit-bus-v2", world: "product-capsule-v2" });

mod sharing;

use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::{capabilities, clock, providers, ui};
use elastos_capsule_os::{Block, Control, Span};
use sharing::{Answer, Sharing, Step};

const OFFERS: &str = "localhost://services/offers";
/// More than Home's longest list.
const MOST_BYTES: usize = 512 * 1024;
const PIECE: usize = 16 * 1024;
/// A contact's Home answers in its own time. The person sees the list as soon
/// as it is there, and can look again later.
const MODEL_LOOKS: usize = 8;
const MODEL_WAIT_MS: u64 = 750;

struct Program;

/// The permissions of this run: one to read the list, one to change it.
#[derive(Default)]
struct Home {
    grants: Vec<(&'static str, String)>,
}

impl Home {
    async fn grant(&mut self, action: &'static str) -> Result<String, BusError> {
        if let Some((_, id)) = self.grants.iter().find(|(held, _)| *held == action) {
            return Ok(id.clone());
        }
        let why = "show and change what you share".to_string();
        let grant = capabilities::request(OFFERS.into(), vec![action.into()], why).await?;
        self.grants.push((action, grant.id.clone()));
        Ok(grant.id)
    }

    async fn ask(&mut self, operation: &str, params: String) -> Answer {
        let action = if operation == "list" { "read" } else { "write" };
        match self.call(action, operation, params).await {
            Ok(bytes) => Answer::read(&bytes),
            Err(BusError::Timeout(_)) => Answer::no("Home gave no answer in time. Try again."),
            Err(_) => Answer::no("Home did not answer. Close Sharing and open it again."),
        }
    }

    async fn call(
        &mut self,
        action: &'static str,
        operation: &str,
        params: String,
    ) -> Result<Vec<u8>, BusError> {
        let grant = self.grant(action).await?;
        let request = InvokeRequest {
            resource: OFFERS.into(),
            operation: operation.into(),
            grant: Some(grant),
            params: params.into_bytes(),
        };
        let (_, mut stream, ending) = providers::invoke(request, None).await?;
        let mut bytes = Vec::new();
        loop {
            let (result, piece) = stream.read(Vec::with_capacity(PIECE)).await;
            bytes.extend_from_slice(&piece);
            if bytes.len() > MOST_BYTES {
                return Err(BusError::Invalid("the list is too long".into()));
            }
            match result {
                wit_bindgen::StreamResult::Complete(_) => {}
                wit_bindgen::StreamResult::Dropped => break,
                wit_bindgen::StreamResult::Cancelled => {
                    return Err(BusError::Unavailable("the read was cut short".into()));
                }
            }
        }
        ending.await.map(|()| bytes)
    }
}

fn spans(list: &[Span]) -> Vec<ui::Span> {
    let one = |span: &Span| match span {
        Span::Plain(text) => ui::Span::Plain(text.clone()),
        Span::Strong(text) => ui::Span::Strong(text.clone()),
        Span::Emphasis(text) => ui::Span::Emphasis(text.clone()),
        Span::Code(text) => ui::Span::Code(text.clone()),
    };
    list.iter().map(one).collect()
}

fn button(control: &Control) -> ui::Button {
    ui::Button {
        action: control.0.clone(),
        label: spans(&control.1),
        grant: control.2.clone(),
    }
}

/// The kinds of block this app shows, in the words of Home's interface.
fn block(block: &Block) -> Result<ui::Block, BusError> {
    Ok(match block {
        Block::Heading { level, spans: text } => ui::Block::Heading((*level, spans(text))),
        Block::Paragraph { spans: text } => ui::Block::Paragraph(spans(text)),
        Block::Rule => ui::Block::Rule,
        Block::Button(control) => ui::Block::Button(button(control)),
        Block::Card(card) => ui::Block::Card(ui::Card {
            title: card.0.clone(),
            body: card.1.clone(),
        }),
        Block::ModalConfirm(confirm) => ui::Block::ModalConfirm(ui::Confirmation {
            opener: button(&confirm.0),
            prompt: spans(&confirm.1),
        }),
        _ => return Err(BusError::Internal("Sharing has no such block".into())),
    })
}

async fn show(app: &Sharing) -> Result<(), BusError> {
    let page = app.screen().map_err(BusError::Internal)?;
    let blocks: Result<Vec<_>, _> = page.blocks().iter().map(block).collect();
    ui::present(blocks?).await
}

async fn look(app: &mut Sharing, home: &mut Home) {
    let answer = home.ask("list", app.asks_for()).await;
    app.look_at(answer);
}

/// Do what the person chose, then show how things are now.
async fn go_on(app: &mut Sharing, home: &mut Home, step: Step) -> Result<(), BusError> {
    match step {
        Step::Stay => {}
        Step::Look => {
            show(app).await?;
            look(app, home).await;
        }
        Step::Change(change) => {
            show(app).await?;
            let answer = home.ask("change", change.params).await;
            let done = app.changed(answer, change.done);
            for turn in 0..if change.models { MODEL_LOOKS } else { 1 } {
                if done && change.models {
                    clock::sleep_until_ms(clock::now_ms() + MODEL_WAIT_MS).await;
                }
                look(app, home).await;
                if !done || app.has_models() {
                    break;
                }
                if turn + 1 == MODEL_LOOKS {
                    app.no_models_yet();
                }
            }
        }
    }
    show(app).await
}

impl exports::elastos::bus::lifecycle::Guest for Program {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let (mut app, mut home) = (Sharing::default(), Home::default());
        show(&app).await?;
        while let Some(event) = events.next().await {
            let step = match event {
                Event::StopRequested => break,
                // Home names the page of every opening, also when the app runs already.
                Event::Message(bytes) => app.open(&bytes),
                Event::Pressed(action) | Event::Confirmed(action) => app.act(&action),
                Event::GrantRevoked(ended) => {
                    home.grants.retain(|(_, id)| *id != ended);
                    continue;
                }
                _ => continue,
            };
            go_on(&mut app, &mut home, step).await?;
        }
        Ok(())
    }
}
export!(Program);
