//! Writes a postcard to a person and shows what came back. It uses every call
//! of the messaging interface.
//!
//! This example uses the earlier interfaces, like the frozen Postcard.
//! See README.md for the separate build and replay checks.
wit_bindgen::generate!({
    path: [
        "../../elastos/wit/packages-earlier/core-0.1",
        "../../elastos/wit/packages-earlier/ui-0.2",
        "../../elastos/wit/packages-earlier/messaging-0.1",
    ],
    inline: "package elastos:postcard; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; import elastos:messaging/inbox@0.1.0; }",
    world: "elastos:postcard/app",
    generate_all,
});

use elastos::core::capabilities::request;
use elastos::core::types::{BusError, Event};
use elastos::messaging::inbox::{next_event, send};
use elastos::messaging::types::{InboxEvent, MessagingError};
use elastos::ui::ui::{present, Block, Button, Card, Span};

pub struct Postcard;

// Six 1,000-byte pieces leave room for senders and controls on a 16 KiB screen.
const PER_PAGE: usize = 6;

enum Post {
    Sent(String, &'static str),
    Received(Card),
}

#[derive(Default)]
struct Desk {
    to: String,
    said: String,
    history: Vec<Post>,
    page: usize,
}

fn plain(text: &str) -> Vec<Span> {
    vec![Span::Plain(text.to_string())]
}

fn control(action: &str, label: &str) -> Button {
    Button {
        action: action.to_string(),
        label: plain(label),
        grant: None,
    }
}

/// Every way a card can fail to go, in words.
fn why(error: MessagingError) -> String {
    let (what, text) = match error {
        MessagingError::Unreachable(text) => ("The person cannot be reached", text),
        MessagingError::Busy(text) => ("Home is busy", text),
        MessagingError::Rejected(text) => ("The card was not taken", text),
        MessagingError::NoCapability(text) => ("Home does not allow it", text),
        MessagingError::Offline(text) => ("This Home is on its own", text),
        MessagingError::Timeout(text) => ("The wait ended", text),
        MessagingError::PayloadTooLarge(text) => ("The card is too long", text),
    };
    format!("{what}: {text}")
}

impl Desk {
    fn screen(&self) -> Vec<Block> {
        let mut page = vec![
            Block::Heading((1, plain("Postcard"))),
            Block::Composer(control("to", "Who gets it? Write the person's address")),
        ];
        if !self.to.is_empty() {
            page.push(Block::Paragraph(vec![
                Span::Plain("To ".to_string()),
                Span::Code(self.to.clone()),
            ]));
            page.push(Block::Composer(control("write", "Write your postcard")));
        }
        page.push(Block::Button(control("look", "Look for post")));
        if !self.said.is_empty() {
            page.push(Block::Paragraph(plain(&self.said)));
        }
        let pages = self.history.len().div_ceil(PER_PAGE);
        if pages > 1 {
            page.push(Block::Paragraph(plain(&format!(
                "Page {} of {pages}",
                self.page + 1
            ))));
        }
        for post in self.history[self.page * PER_PAGE..].iter().take(PER_PAGE) {
            page.push(Block::Card(match post {
                Post::Sent(id, state) => Card {
                    title: id.clone(),
                    body: state.to_string(),
                },
                Post::Received(card) => card.clone(),
            }));
        }
        if self.page > 0 {
            page.push(Block::Button(control("older", "Previous page")));
        }
        if self.page + 1 < pages {
            page.push(Block::Button(control("newer", "Next page")));
        }
        page
    }

    fn turn(&mut self, action: &str) {
        match action {
            "older" if self.page > 0 => self.page -= 1,
            "newer" if self.page + 1 < self.history.len().div_ceil(PER_PAGE) => self.page += 1,
            _ => return,
        }
        self.said.clear();
    }

    async fn write(&mut self, body: String) -> Result<(), BusError> {
        let right = request(
            "elastos://messaging/inbox/send".to_string(),
            vec!["message".to_string()],
            "send your postcard".to_string(),
        );
        if let Err(error) = right.await {
            self.said = format!("You did not allow it: {error:?}");
            return Ok(());
        }
        let result = send(self.to.clone(), body, Vec::new()).await;
        self.record_send(result);
        Ok(())
    }

    fn record_send(&mut self, result: Result<String, MessagingError>) {
        let (id, state) = match result {
            Ok(id) => {
                self.said = "The postcard is on its way.".into();
                (id, "was sent")
            }
            Err(MessagingError::Timeout(id)) => {
                self.said = "Look for post later to check delivery.".into();
                (id, "Delivery is unconfirmed.")
            }
            Err(error) => {
                self.said = why(error);
                return;
            }
        };
        self.page = self.history.len() / PER_PAGE;
        self.history.push(Post::Sent(id, state));
    }

    fn mark(&mut self, id: &str, state: &'static str) {
        for (index, post) in self.history.iter_mut().enumerate() {
            let Post::Sent(sent, status) = post else {
                continue;
            };
            if sent == id {
                *status = state;
                self.page = index / PER_PAGE;
                break;
            }
        }
    }

    async fn look(&mut self) -> Result<(), BusError> {
        let right = request(
            "elastos://messaging/inbox/next_event".to_string(),
            vec!["message".to_string()],
            "see who wrote to you".to_string(),
        );
        if let Err(error) = right.await {
            self.said = format!("You did not allow it: {error:?}");
            return Ok(());
        }
        self.record_event(next_event().await);
        Ok(())
    }

    fn record_event(&mut self, result: Result<InboxEvent, MessagingError>) {
        self.said.clear();
        match result {
            Ok(InboxEvent::Received((_, from, body, _))) => {
                // Start at the first piece, even when the card spans several pages.
                self.page = self.history.len() / PER_PAGE;
                // Escape before paging so the visible text still fits. Quote a
                // literal backslash too, to distinguish it from a control.
                let mut sender = format!("From {from}");
                let body = if elastos_frame_rules::control_refusal(&body).is_some() {
                    sender.push_str(" (escaped controls)");
                    let mut visible = String::new();
                    for ch in body.chars() {
                        if ch == '\\' || (ch < ' ' && !matches!(ch, '\n' | '\t')) {
                            visible.extend(ch.escape_debug());
                        } else {
                            visible.push(ch);
                        }
                    }
                    visible
                } else {
                    body
                };
                let mut rest = body.as_str();
                let mut title = sender.clone();
                loop {
                    let end = rest.floor_char_boundary(elastos_frame_rules::MAX_TEXT_BYTES);
                    let (piece, tail) = rest.split_at(end);
                    self.history.push(Post::Received(Card {
                        title,
                        body: piece.into(),
                    }));
                    if tail.is_empty() {
                        break;
                    }
                    rest = tail;
                    title = format!("{sender} (continued)");
                }
            }
            Ok(InboxEvent::Delivered(id)) => self.mark(&id, "is in the other Home"),
            Ok(InboxEvent::Read(id)) => self.mark(&id, "was taken by an app there"),
            Err(MessagingError::Timeout(_)) => self.said = "No new post yet.".into(),
            Err(error) => self.said = why(error),
        }
    }
}

impl exports::elastos::core::lifecycle::Guest for Postcard {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut desk = Desk::default();
        present(desk.screen()).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::StopRequested => break,
                Event::TextSubmitted((action, text)) if action == "to" => {
                    desk.to = text.trim().to_string();
                }
                Event::TextSubmitted((_, text)) => desk.write(text).await?,
                Event::Pressed(action) if action == "look" => desk.look().await?,
                Event::Pressed(action) => desk.turn(&action),
                _ => continue,
            }
            present(desk.screen()).await?;
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
export!(Postcard);

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(desk: &mut Desk, body: &str) {
        desk.record_event(Ok(InboxEvent::Received((
            "in".into(),
            "Sam".into(),
            body.into(),
            Vec::new(),
        ))));
    }

    fn cards(desk: &Desk) -> Vec<Card> {
        let screen = desk.screen();
        assert!(screen.len() <= 32);
        let cards: Vec<_> = screen
            .into_iter()
            .filter_map(|block| match block {
                Block::Card(card) => Some(card),
                _ => None,
            })
            .collect();
        assert!(cards.len() <= PER_PAGE);
        assert!(cards
            .iter()
            .all(|card| card.title.len() <= 1000 && card.body.len() <= 1000));
        for card in &cards {
            assert_eq!(elastos_frame_rules::control_refusal(&card.body), None);
        }
        cards
    }

    fn offered(desk: &Desk, action: &str) -> bool {
        desk.screen()
            .iter()
            .any(|block| matches!(block, Block::Button(b) if b.action == action))
    }

    fn check_pages(text: &str, expected: &str) {
        let mut desk = Desk::default();
        receive(&mut desk, text);
        let mut read = String::new();
        for _ in 0..=desk.history.len() {
            let shown = cards(&desk);
            assert!(!shown.is_empty());
            for card in shown {
                assert!(card.title.contains("Sam"));
                assert_eq!(card.title.contains("(escaped controls)"), text != expected);
                read.push_str(&card.body);
            }
            assert!(read.len() <= expected.len());
            if !offered(&desk, "newer") {
                assert_eq!(read, expected);
                return;
            }
            desk.turn("newer");
        }
        panic!("the last page was never reached");
    }

    #[test]
    fn a_full_message_fits_and_reads_back_in_order() {
        let text = format!("{}{}!", "a".repeat(999), "🌻".repeat(7942));
        assert_eq!(text.len(), 32 * 1024);
        check_pages(&text, &text);
    }

    #[test]
    fn refused_controls_are_visible_and_distinct_from_literal_escapes() {
        let text = "a\r\n\0\t\\r!".repeat(4096);
        assert_eq!(text.len(), 32 * 1024);
        check_pages(&text, &"a\\r\n\\0\t\\\\r!".repeat(4096));
        check_pages("\\r", "\\r");
        check_pages("", "");
    }

    #[test]
    fn late_notices_update_the_unconfirmed_card() {
        let mut desk = Desk::default();
        desk.record_send(Err(MessagingError::Timeout("late".into())));
        assert!(cards(&desk)[0].body.contains("unconfirmed"));
        for _ in 0..40 {
            receive(&mut desk, "Other mail");
        }
        desk.record_event(Ok(InboxEvent::Delivered("late".into())));
        assert_eq!(cards(&desk)[0].title, "late");
        assert_eq!(cards(&desk)[0].body, "is in the other Home");
        desk.record_event(Ok(InboxEvent::Read("late".into())));
        assert_eq!(cards(&desk)[0].body, "was taken by an app there");
        assert_eq!(desk.history.len(), 41);
    }

    #[test]
    fn an_empty_inbox_says_nothing_about_sending() {
        let mut desk = Desk::default();
        desk.record_event(Err(MessagingError::Timeout("nothing came".into())));
        assert_eq!(desk.said, "No new post yet.");
        assert!(cards(&desk).is_empty());
    }

    #[test]
    fn older_and_newer_pages_keep_every_card() {
        let mut desk = Desk::default();
        for i in 0..80 {
            desk.record_send(Ok(format!("sent-{i}")));
            receive(&mut desk, &format!("received-{i}"));
        }
        assert!(!offered(&desk, "newer"));
        assert_eq!(cards(&desk).len(), 4);
        let mut history = Vec::new();
        loop {
            let shown = cards(&desk);
            assert!(!shown.is_empty());
            for card in shown.into_iter().rev() {
                history.push((card.title, card.body));
            }
            assert!(history.len() <= 160);
            if !offered(&desk, "older") {
                break;
            }
            desk.turn("older");
        }
        for i in 0..80 {
            assert_eq!(history.pop().unwrap().0, format!("sent-{i}"));
            assert_eq!(history.pop().unwrap().1, format!("received-{i}"));
        }
        assert!(history.is_empty() && offered(&desk, "newer"));
        desk.turn("newer");
        assert!(offered(&desk, "older"));
        assert_eq!(cards(&desk).len(), 6);
    }
}
