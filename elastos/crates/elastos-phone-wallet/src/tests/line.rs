//! The same talk over a real line of frames: WebSocket on a pair of local
//! sockets, so that nothing outside this process can be reached.

use super::world::*;
use crate::stand_in::*;
use crate::{Answer, Ask, Event, Talk, What, MAX_FRAME};
use serde_json::json;
use std::os::unix::net::UnixStream;
use std::time::Duration;
use tungstenite::{
    client::IntoClientRequest,
    handshake::server::{Callback, ErrorResponse, Request, Response},
    protocol::WebSocketConfig,
    Message, WebSocket,
};

fn limits() -> WebSocketConfig {
    WebSocketConfig {
        max_message_size: Some(MAX_FRAME),
        max_frame_size: Some(MAX_FRAME),
        ..Default::default()
    }
}
/// Keeps the address that Home called.
struct Remember<'a>(&'a mut String);
impl Callback for Remember<'_> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        *self.0 = request.uri().to_string();
        Ok(response)
    }
}
fn text(line: &mut WebSocket<UnixStream>) -> String {
    loop {
        match line.read().unwrap() {
            Message::Text(text) => return text,
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("only text frames: {other:?}"),
        }
    }
}

#[test]
fn a_phone_is_paired_and_signs_over_a_real_line() {
    let (home_end, relay_end) = UnixStream::pair().unwrap();
    for end in [&home_end, &relay_end] {
        end.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        end.set_write_timeout(Some(Duration::from_secs(20)))
            .unwrap();
    }
    let mut world = World::new();
    world.talk = Talk::new(CHAINS.to_vec()).unwrap();
    let now = world.now;
    let address = world.talk.address("stand-in-project", now).unwrap();
    let (show, screen) = std::sync::mpsc::channel::<String>();
    let words = "a".repeat(20_000);
    let sent = words.clone();

    let relay = std::thread::spawn(move || {
        let mut asked_for = String::new();
        let mut line = tungstenite::accept_hdr_with_config(
            relay_end,
            Remember(&mut asked_for),
            Some(limits()),
        )
        .unwrap();
        assert!(asked_for.contains("projectId=stand-in-project"));
        let mut relay = Relay::default();
        let until = |line: &mut WebSocket<UnixStream>, relay: &mut Relay, tag: u64| loop {
            if let Some(answer) = relay.take(&text(line)) {
                line.send(Message::Text(answer)).unwrap();
            }
            if relay.tags().last() == Some(&tag) {
                return;
            }
        };
        until(&mut line, &mut relay, 1100);
        let mut phone = Phone::scan(&screen.recv().unwrap(), &relay);
        let yes = phone.yes();
        let (_, frame) = relay.delivery(&phone.pairing.topic(), &yes);
        line.send(Message::Text(frame)).unwrap();
        let settled = phone.settle(all(), START + 7 * DAY);
        // The relay service keeps it until Home listens to the new topic.
        while !relay.listening.contains(&phone.topic()) {
            if let Some(answer) = relay.take(&text(&mut line)) {
                line.send(Message::Text(answer)).unwrap();
            }
        }
        let (_, frame) = relay.delivery(&phone.topic(), &settled);
        line.send(Message::Text(frame)).unwrap();
        until(&mut line, &mut relay, 1108);
        let question = phone.hears(relay.posted.last().unwrap());
        assert_eq!(
            question["params"]["request"]["params"][0],
            format!("0x{}", hex::encode(sent))
        );
        let signed = phone.answer(question["id"].as_u64().unwrap(), json!("0xabcd"));
        let (delivery, frame) = relay.delivery(&phone.topic(), &signed);
        line.send(Message::Text(frame)).unwrap();
        // Hangs up only when Home has said that it has the answer.
        while relay.receipts.last() != Some(&delivery) {
            relay.take(&text(&mut line));
        }
    });

    let request = address.as_str().into_client_request().unwrap();
    let (mut line, _) =
        tungstenite::client::client_with_config(request, home_end, Some(limits())).unwrap();
    let send = |line: &mut WebSocket<UnixStream>, frames: Vec<String>| {
        for frame in frames {
            line.send(Message::Text(frame)).unwrap();
        }
    };
    send(&mut line, world.talk.line_opened(now).frames);
    let (code, step) = world.talk.connect(&card(), now).unwrap();
    send(&mut line, step.frames);
    show.send(code.as_str().to_owned()).unwrap();
    let mut events = Vec::new();
    while !matches!(events.last(), Some(Event::Answer { .. })) {
        let step = world.talk.receive(&text(&mut line), now);
        send(&mut line, step.frames);
        if matches!(step.events[..], [Event::Connected(_)]) {
            let ask = Ask {
                chain: 1,
                address: ADDRESS.into(),
                what: What::Words(words.clone().into_bytes()),
                seconds: 300,
            };
            let (_, step) = world.talk.ask(&ask, now).unwrap();
            send(&mut line, step.frames);
        }
        events.extend(step.events);
    }
    relay.join().unwrap();
    assert!(matches!(
        &events[..],
        [Event::Connected(_), Event::Answer { late: false, answer: Answer::Signature(signature), .. }]
            if signature == "0xabcd"
    ));
}
