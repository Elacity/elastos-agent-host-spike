//! An app that reads its own parts and runs one, with the calls of the interface itself. The app library does the same
//! in one call, `run_part`. Start with `elastos capsule init <name> --with-part`, which brings the part `words`.

use elastos_capsule_os::parts::{Brought, Parts as Mine};
use elastos_capsule_os::{export_app, App, Bus, Document, Event, HostError};

mod calls {
    wit_bindgen::generate!({
        path: ["wit/core-0.1", "wit/modules-0.1"],
        inline: "package my:parts; world calls { import elastos:modules/modules@0.1.0; }",
        world: "my:parts/calls",
        generate_all,
    });
    pub use elastos::modules::modules::{inputs, instantiate};
}

#[derive(Default)]
struct Parts {
    said: String,
}

impl App for Parts {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Parts")?;
        page.paragraph(&self.said)?;
        page.button("list", "What did I bring?")?;
        page.text_field("count", "Count words")?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _home: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(_) => self.said = list(),
            Event::TextSubmitted { text, .. } => self.said = count(&text).await,
            _ => {}
        }
        Ok(())
    }
}

// [inputs]
/// The app's own files, as Home hands them over.
fn list() -> String {
    match calls::inputs() {
        Err(why) => format!("{why:?}"),
        Ok(mine) => {
            let parts = mine.dependencies.iter();
            let parts: Vec<_> = parts
                .map(|part| format!("{} ({} bytes)", part.name, part.bytes.len()))
                .collect();
            format!(
                "A program of {} bytes, signed by {} publisher, with the parts {}",
                mine.root.len(),
                mine.trusted_creators.len(),
                parts.join(", ")
            )
        }
    }
}
// [/inputs]

// [instantiate]
/// The app checks every part against its own signature before it runs one.
fn checked() -> Result<Mine, String> {
    let mine = calls::inputs().map_err(|why| format!("{why:?}"))?;
    let files = mine.dependencies.into_iter();
    Mine::checked(Brought {
        program: mine.root,
        files: files.map(|part| (part.name, part.bytes)).collect(),
        makers: mine.trusted_creators,
    })
}

/// Bytes in, bytes out. Home gets exactly the bytes that the app checked.
async fn count(text: &str) -> String {
    let parts = match checked() {
        Ok(parts) => parts,
        Err(why) => return why,
    };
    let Some(part) = parts.get("words") else {
        return "This app has no part named words.".into();
    };
    match calls::instantiate("words".into(), part.to_vec(), text.as_bytes().to_vec()).await {
        Ok(answer) => String::from_utf8_lossy(&answer).into_owned(),
        Err(why) => format!("{why:?}"), // the part broke; the app goes on
    }
}
// [/instantiate]

export_app!(Parts);
