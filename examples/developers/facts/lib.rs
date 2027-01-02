//! What an app knows by itself, and how it learns who the person is.

use elastos_capsule_os::{export_app, App, Bus, Document, Event, HostError};

/// The person's own public name. `capsule.json` has to name it in `asks`.
const WHO: &str = "localhost://people/self/identity";

#[derive(Default)]
struct Facts {
    lines: Vec<String>,
}

impl App for Facts {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Facts")?;
        for line in &self.lines {
            page.paragraph(line)?;
        }
        page.button("look", "Look")?;
        page.button("who", "Who am I?")?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(action) if action == "look" => self.lines = look(home),
            Event::Pressed(action) if action == "who" => self.lines = vec![who(home).await],
            _ => {}
        }
        Ok(())
    }
}

// [look]
/// These need no permission.
fn look<B: Bus>(home: &mut B) -> Vec<String> {
    let system = home.runtime_info();
    let me = home.identity_context();
    let dice = home.random_fill(1)[0] % 6 + 1;
    vec![
        format!("ElastOS {} runs {}", system.runtime_version, system.abi),
        format!(
            "The ID of this app is {}",
            system.capsule_cid.unwrap_or_default()
        ),
        format!("This start is called {}", me.session),
        format!("Somebody opened it: {}", me.principal.is_some()),
        format!("A dice says {dice}"),
    ]
}
// [/look]

// [who]
/// Home gives the person's public name only after the person allowed it.
async fn who<B: Bus>(home: &mut B) -> String {
    let asked = home.request_grant(WHO, &["read"], "greet you by your name");
    match asked.await {
        // Nobody said no. The question waits in Inbox, and the next press asks for the answer.
        Err(HostError::Timeout(why)) => format!("{why} Then press the button again."),
        Err(why) => format!("You did not tell me: {why}"),
        Ok(_) => match home.identity_context().principal_did {
            Some(name) => format!("You are {name}"),
            None => "You have no profile in this Home yet.".into(),
        },
    }
}
// [/who]

export_app!(Facts);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};

    #[test]
    fn a_no_is_shown_and_the_app_goes_on() {
        let (mut app, mut home) = (Facts::default(), FakeHost::new());
        home.deny_grants = true;
        drive(app.on_event(Event::Pressed("who".into()), &mut home)).unwrap();
        assert!(app.lines[0].starts_with("You did not tell me"));
        drive(app.on_event(Event::Pressed("look".into()), &mut home)).unwrap();
        assert_eq!(app.lines.len(), 5);
    }
}
