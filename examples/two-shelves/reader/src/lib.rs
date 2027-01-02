//! Shelf Reader: a helper that answers questions about two book shelves.
//!
//! It asks for one right, to read one file, and `capsule.json` names no other.
//! Home holds it to that: it cannot write, send a message, run a module or read
//! another file, whatever this program tries. It reads the file again for every
//! question, so what its person takes back is gone from the next answer.
//!
//! It uses rules and no AI model. A model needs a right of its own, and then
//! this helper could do more than read.

pub mod answer;

use elastos_capsule_os::{App, Bus, Document, Event, HostError};

pub const PAGE: &str = "localhost://Users/self/Documents/Two-Shelves/links.json";
/// Two Shelves writes no page that is longer.
pub const MOST_BYTES: usize = 128 * 1024;

#[derive(Default)]
pub struct Reader {
    grant: Option<String>,
    question: String,
    said: Vec<String>,
}

impl Reader {
    /// The page of now. The right to read is asked for once, with the first question.
    async fn page<B: Bus>(&mut self, home: &mut B) -> Result<Vec<u8>, HostError> {
        let grant = match &self.grant {
            Some(grant) => grant.clone(),
            None => {
                let asked = home.request_grant(
                    PAGE,
                    &["read"],
                    "answer your questions about the two shelves",
                );
                let grant = asked.await?.id;
                self.grant = Some(grant.clone());
                grant
            }
        };
        home.read_bytes(&grant, MOST_BYTES).await
    }
}

impl App for Reader {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Shelf Reader")?;
        page.paragraph(
            "I may read one file: the links that Two Shelves keeps for me in your Documents. I cannot change it, send \
             it, or read anything else. I use rules, not an AI model.",
        )?;
        if !self.question.is_empty() {
            page.heading(2, &answer::cut(&self.question, 300))?;
        }
        for line in &self.said {
            page.paragraph(&answer::cut(line, 900))?;
        }
        page.text_field("ask", "Ask about the two shelves")?;
        if self.question.is_empty() {
            page.paragraph("For example: What do we both have? What should I borrow? Who has something about bees?")?;
        }
        page.button("invented", "Try me on two invented shelves")?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        match event {
            Event::TextSubmitted { text, .. } => {
                self.said = match self.page(home).await {
                    Ok(page) => answer::answer(&page, &text),
                    Err(why) => vec![
                        format!("I have nothing to read. Home said: {why}"),
                        "In Two Shelves, turn on “Compare with a friend” and “Let a helper read the links”.".into(),
                    ],
                };
                self.question = text;
            }
            Event::Pressed(_) => {
                self.question = "What should I borrow? (from two invented shelves)".into();
                self.said = answer::answer(
                    include_bytes!("../samples/links.json"),
                    "What should I borrow?",
                );
            }
            Event::GrantRevoked(_) => {
                self.grant = None;
                self.question = String::new();
                self.said = vec![
                    "You took my right to read back, so I have forgotten the last answer.".into(),
                ];
            }
            _ => {}
        }
        Ok(())
    }
}

// The interface files lie in `wit/` of a project, not in this checkout.
#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_app!(Reader);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::{fake::drive, fake::FakeHost, Block};

    fn ask(reader: &mut Reader, home: &mut FakeHost, text: &str) -> String {
        drive(reader.on_event(Event::text_submitted("ask".into(), text.into()), home)).unwrap();
        reader.screen().unwrap();
        reader.said.join("\n")
    }

    #[test]
    fn it_asks_for_one_right_once_and_that_is_all_its_manifest_names() {
        let (mut reader, mut home) = (Reader::default(), FakeHost::new());
        home.bytes = include_bytes!("../samples/links.json").to_vec();
        ask(&mut reader, &mut home, "What do we both have?");
        ask(&mut reader, &mut home, "What should I borrow?");
        let held: Vec<_> = home
            .grants()
            .iter()
            .map(|it| (it.resource.as_str(), it.actions.join(" ")))
            .collect();
        assert_eq!(held, [(PAGE, "read".to_string())]);
        assert!(
            home.calls.is_empty(),
            "it calls no service: {:?}",
            home.calls
        );
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../capsule.json")).unwrap();
        assert_eq!(
            manifest["asks"],
            serde_json::json!([{"resource": PAGE, "actions": ["read"]}])
        );
    }

    #[test]
    fn it_reads_the_page_again_for_every_question() {
        let (mut reader, mut home) = (Reader::default(), FakeHost::new());
        home.bytes = include_bytes!("../samples/links.json").to_vec();
        assert!(ask(&mut reader, &mut home, "What do we both have?")
            .contains("A Clock for the Lighthouse"));
        home.bytes = br#"{"format":"two-shelves/links@1","on":false}"#.to_vec();
        let said = ask(&mut reader, &mut home, "What do we both have?");
        assert!(
            said.contains("“Compare with a friend” or") && !said.contains("Clock"),
            "{said}"
        );
    }

    #[test]
    fn without_the_right_it_says_so_and_forgets_what_it_knew() {
        let (mut reader, mut home) = (Reader::default(), FakeHost::new());
        home.deny_grants = true;
        assert!(ask(&mut reader, &mut home, "What do we both have?")
            .contains("I have nothing to read."));
        home.deny_grants = false;
        home.bytes = include_bytes!("../samples/links.json").to_vec();
        ask(&mut reader, &mut home, "What do we both have?");
        let ended = Event::GrantRevoked(reader.grant.clone().unwrap());
        drive(reader.on_event(ended, &mut home)).unwrap();
        assert!(reader.grant.is_none() && !reader.said.join("").contains("Clock"));
    }

    #[test]
    fn no_screen_names_what_lies_beneath() {
        let (mut reader, mut home) = (Reader::default(), FakeHost::new());
        drive(reader.on_event(Event::Pressed("invented".into()), &mut home)).unwrap();
        for block in reader.screen().unwrap().blocks() {
            let (Block::Heading { spans, .. } | Block::Paragraph { spans }) = block else {
                continue;
            };
            let words = format!("{spans:?}");
            for word in ["nternet", "etwork", "arrier", "DID", "did:"] {
                assert!(!words.contains(word), "{word}: {words}");
            }
        }
    }
}
