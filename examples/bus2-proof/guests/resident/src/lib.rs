//! A resident guest: it handles events until the host closes its events
//! stream, then returns.
//!
//! Test controls, sent as `message` events, so one guest covers each ending:
//! - `linger`: after the close, wait instead of returning;
//! - `fail-on-stop`: after the close, return an error;
//! - `return-now`: return at once, before any close;
//! - `report-cleanup`: after the close, draw how many times cleanup ran;
//! - `panic`: take a grant on `stub:resident-session`, then panic. The release
//!   build has panic = "abort", so this is a trap with no cleanup.
//!
//! `stop-requested` is ignored: closing the stream is the one way to stop.
//! The loop and its cleanup are the capsule kit's (`v2::resident`).

wit_bindgen::generate!({
    path: [
        "../../../../elastos/wit/packages-earlier/core-0.1",
        "../../../../elastos/wit/packages-earlier/ui-0.2",
        "../../../../elastos/wit/packages-earlier/modules-0.1",
        "../../wit",
    ],
    world: "elastos:bus2-proof/proof",
    generate_all,
});

use capsule_kit_guest::v2::resident::{self, Ended, Flow};
use capsule_kit_guest::v2::Transport;

use elastos::core::types::{BusError, Event};
use elastos::core::{capabilities, clock};
use elastos::ui::ui;
use elastos::ui::ui::{Block, Span};

capsule_kit_guest::v2_error_conversions!(BusError);

struct Resident;
struct UiTransport;

impl Transport for UiTransport {
    type Request = Vec<Block>;
    type Response = ();
    async fn call(&mut self, document: Vec<Block>) -> Result<(), capsule_kit_guest::v2::BusError> {
        ui::present(document).await.map_err(Into::into)
    }
}

async fn draw(text: &str) -> Result<(), BusError> {
    UiTransport
        .call(vec![Block::Paragraph(vec![Span::Plain(text.to_string())])])
        .await
        .map_err(Into::into)
}

/// The host's events stream, for the kit's loop.
struct Stream(wit_bindgen::StreamReader<Event>);

impl resident::Events for Stream {
    type Event = Event;
    async fn next(&mut self) -> Option<Event> {
        self.0.next().await
    }
}

/// What one session keeps: its count and the test controls it was sent.
#[derive(Default)]
struct Session {
    seen: u32,
    linger: bool,
    fail: bool,
    report: bool,
    cleanups: u32,
}

impl resident::Resident for Session {
    type Event = Event;
    async fn handle(&mut self, event: Event) -> Result<Flow, capsule_kit_guest::v2::BusError> {
        match event {
            Event::Message(bytes) if bytes == b"linger" => self.linger = true,
            Event::Message(bytes) if bytes == b"fail-on-stop" => self.fail = true,
            Event::Message(bytes) if bytes == b"report-cleanup" => self.report = true,
            Event::Message(bytes) if bytes == b"return-now" => return Ok(Flow::Return),
            Event::Message(bytes) if bytes == b"panic" => {
                let (resource, actions) = ("stub:resident-session", vec!["read".to_string()]);
                capabilities::request(resource.into(), actions, "held across a panic".into())
                    .await?;
                panic!("asked to panic while holding a grant");
            }
            Event::TabSelected(_)
            | Event::Confirmed(_)
            | Event::Cancelled(_)
            | Event::FilePicked(_) => {}
            Event::Pressed(_)
            | Event::TextSubmitted(_)
            | Event::ToggleChanged(_)
            | Event::SelectChanged(_)
            | Event::StopRequested
            | Event::GrantRevoked(_)
            | Event::Opened
            | Event::Closed => {}
            Event::UserInput(bytes) | Event::Message(bytes) => {
                self.seen += 1;
                draw(&format!("event {}: {} bytes", self.seen, bytes.len())).await?;
            }
        }
        Ok(Flow::Continue)
    }

    fn cleanup(&mut self) {
        self.seen = 0;
        self.cleanups += 1;
    }
}

impl exports::elastos::core::lifecycle::Guest for Resident {
    async fn run(events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut session = Session::default();
        if resident::run(Stream(events), &mut session).await? == Ended::Returned {
            return Ok(());
        }
        if session.report {
            draw(&format!("cleanup ran {} time(s)", session.cleanups)).await?;
        }
        if session.linger {
            clock::sleep_until_ms(u64::MAX).await;
        }
        if session.fail {
            return Err(BusError::Internal("asked to fail when stopped".to_string()));
        }
        Ok(())
    }
}

export!(Resident);

#[cfg(test)]
mod tests {
    use super::BusError;

    #[test]
    fn generated_errors_preserve_identity_and_reason() {
        let variants = [
            BusError::Denied,
            BusError::NotFound,
            BusError::Invalid,
            BusError::Unavailable,
            BusError::Timeout,
            BusError::Conflict,
            BusError::Internal,
        ];
        for variant in variants {
            let original = variant("the selected object changed".into());
            let expected = format!("{original:?}");
            let shared = capsule_kit_guest::v2::BusError::from(original);
            assert_eq!(format!("{:?}", BusError::from(shared)), expected);
        }
    }
}
