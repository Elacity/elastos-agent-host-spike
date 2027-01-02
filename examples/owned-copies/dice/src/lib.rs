//! An app that a person owns a copy of: two dice in a cup.

use elastos_capsule_os::{Bus, Document, Event, HostError};
use elastos_owned_copy::{export_owned_copy, OwnedCopy, Work};

#[derive(Default)]
struct Cup {
    thrown: Option<[u8; 2]>,
    throws: u32,
}

/// A die from random bytes, without favouring a side: 252 to 255 count for none.
fn die(random: &mut impl Iterator<Item = u8>) -> Option<u8> {
    random.find(|byte| *byte < 252).map(|byte| byte % 6 + 1)
}

impl Work for Cup {
    fn screen(&self, copy: &OwnedCopy) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Dice cup")?;
        page.paragraph(&match self.thrown {
            Some([one, two]) => format!("Throw {}: {one} and {two}", self.throws),
            None => "The dice are in the cup.".into(),
        })?;
        page.button("throw", "Throw")?;
        page.paragraph(&format!("Copy {} of {}", copy.number, copy.copies))?;
        if copy.lent_until.is_some() {
            page.paragraph("This copy is lent to you. It goes back by itself.")?;
        }
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
        if matches!(&event, Event::Pressed(action) if action == "throw") {
            let mut random = bus.random_fill(32).into_iter();
            if let (Some(one), Some(two)) = (die(&mut random), die(&mut random)) {
                self.thrown = Some([one, two]);
                self.throws += 1;
            }
        }
        Ok(())
    }
}

export_owned_copy!(
    Cup,
    "../capsule.json",
    "../../../elastos/wit/packages/core-0.1",
    "../../../elastos/wit/packages/ui-0.2",
    "../../../elastos/wit/packages/modules-0.1",
    "../../../elastos/wit/packages/access-0.1"
);
