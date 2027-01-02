//! An app that shows every kind of block of the app library and answers every
//! input. kit_journey.py puts it into a new project and uses it.

use elastos_capsule_os::{
    export_app, App, Block, Bus, Card, Choice, Confirmation, Control, Document, Event, HostError,
    Item, Span, StatusBadge, Tab, Table,
};

#[derive(Default)]
struct EveryBlock {
    last: String,
    alerts: bool,
    loud: bool,
}

fn words(text: &str) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

impl App for EveryBlock {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Every block")?;
        // A note can fill a whole span of 1,000 bytes. 250 characters always fit.
        let last: Vec<char> = self.last.chars().collect();
        let mut spans = words("Last: ");
        spans.extend(last.chunks(250).map(|part| Span::Plain(part.iter().collect())));
        page.push(Block::Paragraph { spans })?;
        for block in [
            Block::Paragraph {
                spans: vec![
                    Span::Strong("strong".into()),
                    Span::Emphasis("emphasis".into()),
                    Span::Code("code".into()),
                ],
            },
            Block::Code { text: "let x = 1;".into() },
            Block::Quote { paragraphs: vec![words("quoted")] },
            Block::List {
                ordered: true,
                items: vec![
                    Item::Spans(words("one")),
                    Item::Blocks(vec![
                        Block::Paragraph { spans: words("two") },
                        Block::Button(Control::new("nested", "Nested")),
                    ]),
                ],
            },
            Block::Rule,
            Block::Table(Table(
                vec!["Name".into(), "Size".into()],
                vec![vec!["note".into(), "4".into()]],
            )),
            Block::Card(Card("Card".into(), "Body".into())),
            Block::StatusBadge(StatusBadge("Build".into(), "ready".into())),
            Block::Choice {
                control: Control::new("alerts", "Alerts"),
                state: Choice::Toggle(self.alerts),
            },
            Block::Choice {
                control: Control::new("mode", "Mode"),
                state: Choice::Select {
                    options: vec!["quiet".into(), "loud".into()],
                    selected: if self.loud { "loud" } else { "quiet" }.into(),
                },
            },
            Block::Tabs {
                tabs: vec![
                    Tab(words("First"), words("1"), Some("first".into()), None),
                    Tab(words("Second"), words("2"), Some("second".into()), None),
                ],
            },
            Block::ModalConfirm(Confirmation(
                Control::new("remove", "Remove"),
                words("Remove it?"),
            )),
        ] {
            page.push(block)?;
        }
        page.text_field("note", "Write")?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        match &event {
            Event::ToggleChanged { on, .. } => self.alerts = *on,
            Event::SelectChanged { option, .. } => self.loud = option == "loud",
            Event::Pressed(action) if action == "nested" => {
                // The calls that need no permission all answer.
                let known = home.runtime_info().abi.len() + home.identity_context().capsule.len();
                assert!(known > 0 && home.now_ms() == 0 && home.random_fill(4).len() == 4);
                // The preview has no items, so a permission is refused, not a crash.
                let asked = home.request_grant("localhost://Users/self/x", &["read"], "test").await;
                self.last = format!("asked, {}", if asked.is_err() { "refused" } else { "granted" });
                return Ok(());
            }
            _ => {}
        }
        self.last = format!("{event:?}");
        Ok(())
    }
}

export_app!(EveryBlock);
