//! Every kind of block that a screen can hold, and the event that each control sends.

use elastos_capsule_os::{
    export_app, App, Block, Bus, Card, Choice, Confirmation, Control, Document, Event, HostError,
    Item, Span, StatusBadge, Tab, Table,
};

#[derive(Default)]
struct Blocks {
    last: (&'static str, String),
    alerts: bool,
    loud: bool,
    second: bool,
}

fn words(text: &str) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

impl App for Blocks {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        // [heading]
        page.heading(1, "Every block")?; // from 1 to 6

        // A note can fill a whole span, so keep its label in a separate one.
        let (label, value) = &self.last;
        page.push(Block::Paragraph {
            spans: vec![
                Span::Plain(format!("Last: {label}")),
                Span::Plain(value.clone()),
            ],
        })?;
        // [/heading]
        // [paragraph]
        page.push(Block::Paragraph {
            spans: vec![
                Span::Strong("strong, ".into()),
                Span::Emphasis("with emphasis, ".into()),
                Span::Code("or code".into()),
            ],
        })?;
        // [/paragraph]
        // [code]
        page.push(Block::Code {
            text: "let x = 1;\nlet y = 2;".into(),
        })?;
        // [/code]
        // [quote]
        page.push(Block::Quote {
            paragraphs: vec![words("First paragraph."), words("Second paragraph.")],
        })?;
        // [/quote]
        // [list]
        page.push(Block::List {
            ordered: true,
            items: vec![
                Item::Spans(words("a line of text")),
                Item::Blocks(vec![
                    Block::Paragraph {
                        spans: words("blocks, one level deep"),
                    },
                    Block::Button(Control::new("inside", "A button in a list")),
                ]),
            ],
        })?;
        // [/list]
        // [rule]
        page.push(Block::Rule)?;
        // [/rule]
        // [table]
        page.push(Block::Table(Table(
            vec!["Name".into(), "Size".into()],
            vec![
                vec!["note".into(), "4".into()],
                vec!["letter".into(), "12".into()],
            ],
        )))?;
        // [/table]
        // [card]
        page.push(Block::Card(Card(
            "A card".into(),
            "A title and a text.".into(),
        )))?;
        // [/card]
        // [status-badge]
        page.push(Block::StatusBadge(StatusBadge(
            "Backup".into(),
            "ready".into(),
        )))?;
        // [/status-badge]
        // [button]
        page.button("press", "Press me")?;
        // [/button]
        // [composer]
        page.text_field("note", "Write a line")?;
        // [/composer]
        // [toggle]
        page.push(Block::Choice {
            control: Control::new("alerts", "Alerts"),
            state: Choice::Toggle(self.alerts),
        })?;
        // [/toggle]
        // [select]
        page.push(Block::Choice {
            control: Control::new("mode", "Mode"),
            state: Choice::Select {
                options: vec!["quiet".into(), "loud".into()],
                selected: if self.loud { "loud" } else { "quiet" }.into(),
            },
        })?;
        // [/select]
        // [tabs]
        page.push(Block::Tabs {
            tabs: vec![
                Tab(
                    words("First"),
                    words("The first page."),
                    Some("first".into()),
                    None,
                ),
                Tab(
                    words("Second"),
                    words("The second page."),
                    Some("second".into()),
                    None,
                ),
            ],
        })?;
        // [/tabs]
        // [modal-confirm]
        page.push(Block::ModalConfirm(Confirmation(
            Control::new("clear", "Clear"),
            words("Clear the last line?"),
        )))?;
        // [/modal-confirm]
        Ok(page)
    }

    // [events]
    async fn on_event<B: Bus>(&mut self, event: Event, _home: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(action) => self.last = ("pressed ", action),
            Event::TextSubmitted { text, .. } => self.last = ("wrote ", text),
            Event::ToggleChanged { on, .. } => {
                self.alerts = on;
                self.last = ("alerts ", if on { "on" } else { "off" }.into());
            }
            Event::SelectChanged { option, .. } => {
                self.loud = option == "loud";
                self.last = ("mode ", option);
            }
            Event::TabSelected(action) => {
                self.second = action == "second";
                self.last = ("tab ", action);
            }
            // Only a yes arrives. A no changes nothing and sends nothing.
            Event::Confirmed(_) => self.last = ("cleared", String::new()),
            // Home tells the app when its screen comes to the front or leaves it.
            Event::Opened | Event::Closed => {}
            // Bytes that Home hands to an app without a screen of its own.
            Event::Message(_) => {}
            // The answer to `App::news`, which this app does not ask for.
            Event::News(_) => {}
            // These belong to files and permissions: see the pages about them.
            Event::FilePicked { .. } | Event::Cancelled(_) | Event::GrantRevoked(_) => {}
        }
        Ok(())
    }
    // [/events]
}

export_app!(Blocks);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};

    #[test]
    fn a_thousand_byte_note_stays_in_its_own_span() {
        let (mut app, mut home) = (Blocks::default(), FakeHost::new());
        let note = "é".repeat(500);
        let sent = Event::TextSubmitted {
            action: "note".into(),
            text: note.clone(),
        };
        drive(app.on_event(sent, &mut home)).unwrap();
        let page = app.screen().unwrap();
        assert_eq!(
            page.blocks()[1],
            Block::Paragraph {
                spans: vec![Span::Plain("Last: wrote ".into()), Span::Plain(note)],
            }
        );
    }

    #[test]
    fn one_screen_holds_every_block_and_a_choice_stays_chosen() {
        let (mut app, mut home) = (Blocks::default(), FakeHost::new());
        let chosen = Event::SelectChanged {
            action: "mode".into(),
            option: "loud".into(),
        };
        drive(app.on_event(chosen, &mut home)).unwrap();
        assert!(app.loud);
        assert_eq!(app.screen().unwrap().blocks().len(), 16);
    }
}
