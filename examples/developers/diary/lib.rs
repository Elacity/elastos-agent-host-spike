//! A diary with one page, saved in the app's own folder.

use elastos_capsule_os::{export_app, App, Bus, Call, Document, Event, HostError};

/// The app's own folder has the name of the app. `capsule.json` names this file in `asks`.
const PAGE: &str = "localhost://Users/self/.AppData/diary/page.txt";

#[derive(Default)]
struct Diary {
    page: String,
    said: String,
    may_read: Option<String>,
    may_write: Option<String>,
}

impl App for Diary {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Diary")?;
        page.paragraph(&self.page)?;
        page.paragraph(&self.said)?;
        page.button("open", "Open my diary")?;
        page.text_field("write", "Write a new page")?;
        Ok(page)
    }

    // [answer]
    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(_) => match self.open(home).await {
                Ok(page) => (self.page, self.said) = (page, "Opened.".into()),
                Err(HostError::NotFound(_)) => self.said = "You have not written yet.".into(),
                Err(why) => self.said = format!("Not opened: {why}"),
            },
            Event::TextSubmitted { text, .. } => match self.save(home, &text).await {
                Ok(()) => (self.page, self.said) = (text, "Saved.".into()),
                // What was typed stays on the screen, also while a question waits in Inbox.
                Err(why) => (self.page, self.said) = (text, format!("Not saved: {why}")),
            },
            Event::GrantRevoked(ended) => {
                self.may_read.take_if(|kept| *kept == ended);
                self.may_write.take_if(|kept| *kept == ended);
            }
            _ => {}
        }
        Ok(())
    }
    // [/answer]
}

// [keep]
/// Each question disturbs the person, so the app keeps the answer while it runs.
async fn keep<B: Bus>(
    kept: &mut Option<String>,
    home: &mut B,
    action: &str,
    why: &str,
) -> Result<String, HostError> {
    if kept.is_none() {
        *kept = Some(home.request_grant(PAGE, &[action], why).await?.id);
    }
    Ok(kept.clone().unwrap_or_default())
}
// [/keep]

impl Diary {
    // [read]
    async fn open<B: Bus>(&mut self, home: &mut B) -> Result<String, HostError> {
        let grant = keep(&mut self.may_read, home, "read", "open your diary").await?;
        let bytes = home.read_bytes(&grant, 1000).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    // [/read]

    // [write]
    async fn save<B: Bus>(&mut self, home: &mut B, text: &str) -> Result<(), HostError> {
        let grant = keep(&mut self.may_write, home, "write", "save your diary").await?;
        let call = Call {
            grant,
            resource: PAGE.into(),
            operation: "write".into(),
            // The content is a text, or the list of its bytes: [104, 105]
            params: format!(r#"{{"content":{:?}}}"#, text.as_bytes()).into_bytes(),
        };
        // It answers once the whole page is kept. A no comes as JSON that says why.
        let said = String::from_utf8_lossy(&home.call(call).await?).into_owned();
        match said.contains(r#""status":"ok""#) {
            true => Ok(()),
            false => Err(HostError::Unavailable(said)),
        }
    }
    // [/write]
}

export_app!(Diary);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};

    // [write-test]
    #[test]
    fn a_write_sends_the_page_and_shows_the_result() {
        use elastos_capsule_os::{Block, Span};

        let (mut app, mut home) = (Diary::default(), FakeHost::new());
        let saved = br#"{"status":"ok","data":{"revision":"1"}}"#.to_vec();
        home.answers.insert("write".into(), [Ok(saved)].into());
        let event = Event::text_submitted("write".into(), "hi".into());
        drive(app.on_event(event, &mut home)).unwrap();
        assert_eq!(home.calls.len(), 1);
        assert_eq!(home.calls[0].resource, PAGE);
        assert_eq!(
            home.calls[0].params.as_slice(),
            br#"{"content":[104, 105]}"#
        );
        assert_eq!((app.page.as_str(), app.said.as_str()), ("hi", "Saved."));
        let page = app.screen().unwrap();
        for text in ["hi", "Saved."] {
            assert!(page.blocks().contains(&Block::Paragraph {
                spans: vec![Span::Plain(text.into())],
            }));
        }
    }
    // [/write-test]

    #[test]
    fn the_saved_page_is_shown_and_a_no_is_said() {
        let (mut app, mut home) = (Diary::default(), FakeHost::new());
        home.bytes = b"It rained.".to_vec();
        drive(app.on_event(Event::Pressed("open".into()), &mut home)).unwrap();
        assert_eq!(
            (app.page.as_str(), app.said.as_str()),
            ("It rained.", "Opened.")
        );
        home.deny_grants = true;
        drive(app.on_event(Event::Pressed("open".into()), &mut home)).unwrap();
        assert_eq!(
            (app.said.as_str(), home.grants().len()),
            ("Opened.", 1),
            "it asked twice"
        );
        // The person takes the permission back, and says no the next time.
        let ended = home.grants()[0].id.clone();
        drive(app.on_event(Event::GrantRevoked(ended), &mut home)).unwrap();
        drive(app.on_event(Event::Pressed("open".into()), &mut home)).unwrap();
        assert!(app.said.starts_with("Not opened"));
        assert_eq!(app.page, "It rained.");
        let typed = Event::text_submitted("write".into(), "It snowed.".into());
        drive(app.on_event(typed, &mut home)).unwrap();
        assert!(app.said.starts_with("Not saved"));
        assert_eq!(app.page, "It snowed.", "what was typed is lost");
    }
}
