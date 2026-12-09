//! A resident guest: it handles events until the host closes its events
//! stream, then returns.
//!
//! Test controls, sent as `message` events, so one guest covers each ending:
//! - `linger`: after the close, wait instead of returning;
//! - `fail-on-stop`: after the close, return an error;
//! - `return-now`: return at once, before any close.
//!
//! `stop-requested` is ignored: closing the stream is the one way to stop.

wit_bindgen::generate!({ path: "../../wit", world: "product-capsule-v2" });

use capsule_kit_guest::v2::Transport;

use elastos::bus::types::{BusError, Event};
use elastos::bus::ui::{Block, Span};
use elastos::bus::{clock, ui};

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

impl exports::elastos::bus::lifecycle::Guest for Resident {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let (mut seen, mut linger, mut fail) = (0u32, false, false);
        while let Some(event) = events.next().await {
            match event {
                Event::Message(bytes) if bytes == b"linger" => linger = true,
                Event::Message(bytes) if bytes == b"fail-on-stop" => fail = true,
                Event::Message(bytes) if bytes == b"return-now" => return Ok(()),
                Event::Pressed(_)
                | Event::StopRequested
                | Event::GrantRevoked(_)
                | Event::Opened
                | Event::Closed => {}
                Event::UserInput(bytes) | Event::Message(bytes) => {
                    seen += 1;
                    draw(&format!("event {seen}: {} bytes", bytes.len())).await?;
                }
            }
        }
        if linger {
            clock::sleep_until_ms(u64::MAX).await;
        }
        if fail {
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
