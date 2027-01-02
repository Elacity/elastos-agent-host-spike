//! A work that a person owns a copy of: four short poems with their own reader.
//! The book carries its reader, so nothing else has to know how to show it, and
//! no maker has to be there when it is opened.

use elastos_capsule_os::{Bus, Document, Event, HostError};
use elastos_owned_copy::{export_owned_copy, OwnedCopy, Work};

const POEMS: [(&str, &str, &str); 4] = [
    (
        "Spring",
        "The ice lets go of the river,",
        "and the river remembers its way.",
    ),
    (
        "Summer",
        "Noon stands still in the orchard.",
        "Only the bees are at work.",
    ),
    (
        "Autumn",
        "The hill gives back its colours,",
        "one leaf and then another.",
    ),
    (
        "Winter",
        "Snow writes on the whole field",
        "and signs it with a bird.",
    ),
];

#[derive(Default)]
struct Book {
    page: usize,
}

impl Work for Book {
    fn screen(&self, copy: &OwnedCopy) -> Result<Document, String> {
        let (title, first, second) = POEMS[self.page];
        let mut page = Document::new();
        page.heading(1, title)?;
        page.paragraph(first)?;
        page.paragraph(second)?;
        if self.page > 0 {
            page.button("back", "Back")?;
        }
        if self.page + 1 < POEMS.len() {
            page.button("next", "Next poem")?;
        }
        page.paragraph(&format!("Copy {} of {}", copy.number, copy.copies))?;
        if copy.lent_until.is_some() {
            page.paragraph("This copy is lent to you. It goes back by itself.")?;
        }
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(action) if action == "next" => {
                self.page = (self.page + 1).min(POEMS.len() - 1);
            }
            Event::Pressed(action) if action == "back" => {
                self.page = self.page.saturating_sub(1);
            }
            _ => {}
        }
        Ok(())
    }
}

export_owned_copy!(
    Book,
    "../capsule.json",
    "../../../elastos/wit/packages/core-0.1",
    "../../../elastos/wit/packages/ui-0.2",
    "../../../elastos/wit/packages/modules-0.1",
    "../../../elastos/wit/packages/access-0.1"
);
