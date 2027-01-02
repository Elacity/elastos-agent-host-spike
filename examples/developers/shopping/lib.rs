//! A shopping list: a text field adds, a button takes away, a switch hides what you have.

use elastos_capsule_os::{
    export_app, App, Block, Bus, Choice, Control, Document, Event, HostError, Item, Span,
};

/// Eight controls fit on a screen. The field and the switch take two of them.
const MOST: usize = 6;

// [state]
#[derive(Default)]
struct Shopping {
    things: Vec<Thing>,
    hide: bool,
    said: String,
}

struct Thing {
    name: String,
    bought: bool,
}
// [/state]

// [app]
impl App for Shopping {
    // [screen]
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Shopping")?;
        if !self.said.is_empty() {
            page.paragraph(&self.said)?;
        }
        let mut items = Vec::new();
        for (at, thing) in self.things.iter().enumerate() {
            if thing.bought && self.hide {
                continue;
            }
            let mut row = vec![Block::Paragraph {
                spans: vec![Span::Plain(thing.name.clone())],
            }];
            if !thing.bought {
                row.push(Block::Button(Control::new(&format!("got-{at}"), "Got it")));
            }
            items.push(Item::Blocks(row));
        }
        if !items.is_empty() {
            page.push(Block::List {
                ordered: false,
                items,
            })?;
        }
        page.push(Block::Choice {
            control: Control::new("hide", "Hide what I have"),
            state: Choice::Toggle(self.hide),
        })?;
        page.text_field("add", "Add something")?;
        Ok(page)
    }
    // [/screen]

    // [events]
    async fn on_event<B: Bus>(&mut self, event: Event, _home: &mut B) -> Result<(), HostError> {
        self.said.clear();
        match event {
            Event::TextSubmitted { action, text } if action == "add" => self.add(text.trim()),
            Event::ToggleChanged { on, .. } => self.hide = on,
            Event::Pressed(action) => {
                let at = action.strip_prefix("got-").and_then(|at| at.parse().ok());
                if let Some(thing) = at.and_then(|at: usize| self.things.get_mut(at)) {
                    thing.bought = true;
                }
            }
            _ => {}
        }
        Ok(())
    }
    // [/events]
}

export_app!(Shopping);
// [/app]

impl Shopping {
    fn add(&mut self, name: &str) {
        self.things.retain(|thing| !thing.bought);
        if name.is_empty() {
            self.said = "Write what you need first.".into();
        } else if self.things.len() == MOST {
            self.said = format!("The list is full: {MOST} things.");
        } else {
            self.things.push(Thing {
                name: name.chars().take(100).collect(),
                bought: false,
            });
        }
    }
}

// [tests]
#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};

    fn send(app: &mut Shopping, event: Event) {
        drive(app.on_event(event, &mut FakeHost::new())).unwrap();
        app.screen()
            .expect("every state of the app has a screen that Home takes");
    }

    #[test]
    fn a_full_list_says_so_and_a_bought_thing_makes_room() {
        let mut app = Shopping::default();
        for name in ["milk", "bread", "salt", "rice", "tea", "eggs", "jam"] {
            send(&mut app, Event::text_submitted("add".into(), name.into()));
        }
        assert_eq!(app.things.len(), MOST);
        assert_eq!(app.said, "The list is full: 6 things.");
        send(&mut app, Event::Pressed("got-0".into()));
        send(&mut app, Event::text_submitted("add".into(), "jam".into()));
        assert_eq!(app.things.last().unwrap().name, "jam");
    }
}
// [/tests]
