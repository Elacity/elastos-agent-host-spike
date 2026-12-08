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

use capsule_kit_guest::v2::{
    self, ByteStream, OpenedRead, RangeInvoke, RangeRequest, StreamEnd, Transport,
};

use elastos::bus::types::{BusError, Event};
use elastos::bus::ui::{Block, Span};
use elastos::bus::{capabilities, clock, providers, ui};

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

struct Stream(wit_bindgen::StreamReader<u8>);
impl ByteStream for Stream {
    async fn read(&mut self, limit: usize) -> (StreamEnd, Vec<u8>) {
        let (result, bytes) = self.0.read(Vec::with_capacity(limit)).await;
        let end = match result {
            wit_bindgen::StreamResult::Complete(_) => StreamEnd::More,
            wit_bindgen::StreamResult::Dropped => StreamEnd::Closed,
            wit_bindgen::StreamResult::Cancelled => StreamEnd::Cancelled,
        };
        (end, bytes)
    }
}
struct StorageTransport;
impl Transport for StorageTransport {
    type Request = RangeInvoke;
    type Response = OpenedRead<Stream, wit_bindgen::FutureReader<Result<(), BusError>>>;
    async fn call(&mut self, request: RangeInvoke) -> Result<Self::Response, v2::BusError> {
        let (status, stream, trailer) = providers::invoke(
            elastos::bus::types::InvokeRequest {
                resource: request.resource,
                operation: request.operation.into(),
                grant: Some(request.grant),
                params: request.params,
            },
            None,
        )
        .await?;
        Ok(OpenedRead {
            status: status.status,
            stream: Stream(stream),
            trailer,
        })
    }
}

// Test control: range <offset> <length> <cap> <uri> [if_revision].
async fn draw_range(message: &[u8]) -> Result<(), BusError> {
    let invalid =
        || BusError::Invalid("expected range <offset> <length> <cap> <uri> [if_revision]".into());
    let text = std::str::from_utf8(message).map_err(|_| invalid())?;
    let fields: Vec<_> = text.split_whitespace().collect();
    if !(5..=6).contains(&fields.len()) {
        return Err(invalid());
    }
    let offset = fields[1].parse().map_err(|_| invalid())?;
    let length = fields[2].parse().map_err(|_| invalid())?;
    let cap = fields[3].parse().map_err(|_| invalid())?;
    let grant = capabilities::request(
        fields[4].into(),
        vec!["read".into()],
        "read a bounded window".into(),
    )
    .await?;
    let read = v2::read_range(
        &mut StorageTransport,
        RangeRequest {
            resource: fields[4],
            grant: &grant.id,
            offset,
            length,
            if_revision: fields.get(5).copied(),
        },
        cap,
        64 * 1024,
    )
    .await?;
    let text = std::str::from_utf8(&read.bytes)
        .map_err(|_| BusError::Invalid("range text must be UTF-8".into()))?;
    draw(&format!("range:{}:{text}", read.revision)).await
}

impl exports::elastos::bus::lifecycle::Guest for Resident {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let (mut seen, mut linger, mut fail) = (0u32, false, false);
        while let Some(event) = events.next().await {
            match event {
                Event::Message(bytes) if bytes.starts_with(b"range ") => draw_range(&bytes).await?,
                Event::Message(bytes) if bytes == b"linger" => linger = true,
                Event::Message(bytes) if bytes == b"fail-on-stop" => fail = true,
                Event::Message(bytes) if bytes == b"return-now" => return Ok(()),
                Event::StopRequested | Event::GrantRevoked(_) | Event::Opened | Event::Closed => {}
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
