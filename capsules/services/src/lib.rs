//! Sharing: what a person shares with their contacts, and what they asked their
//! contacts for. System opens it.
//!
//! The app has one name to ask for, `localhost://services/offers`. Home keeps
//! the list, checks every change and talks to the contacts. The app knows
//! nobody and keeps nothing; what it shows is in `sharing.rs`.
#[macro_use]
mod words_en;

mod sharing;

use elastos_capsule_os::{App, Bus, Call, Document, Event, HostError};
use sharing::{Answer, Sharing, Step};

const OFFERS: &str = "localhost://services/offers";
/// A contact's Home answers in its own time. The person sees the list as soon
/// as it is there, and can look again later.
const MODEL_LOOKS: usize = 8;
const MODEL_WAIT_MS: u64 = 750;

/// The app, and the permissions of this run: one to read the list, one to
/// change it.
#[derive(Default)]
pub struct Program {
    sharing: Sharing,
    grants: Vec<(&'static str, String)>,
}

impl Program {
    async fn grant(
        &mut self,
        bus: &mut impl Bus,
        action: &'static str,
    ) -> Result<String, HostError> {
        if let Some((_, id)) = self.grants.iter().find(|(held, _)| *held == action) {
            return Ok(id.clone());
        }
        let why = "show and change what you share";
        let grant = bus.request_grant(OFFERS, &[action], why).await?;
        self.grants.push((action, grant.id.clone()));
        Ok(grant.id)
    }

    async fn ask(&mut self, bus: &mut impl Bus, operation: &str, params: String) -> Answer {
        let action = if operation == "list" { "read" } else { "write" };
        let answer = match self.grant(bus, action).await {
            Ok(grant) => {
                let call = Call {
                    grant,
                    resource: OFFERS.into(),
                    operation: operation.into(),
                    params: params.into_bytes(),
                };
                bus.call(call).await
            }
            Err(refused) => Err(refused),
        };
        match answer {
            Ok(bytes) => Answer::read(&bytes),
            Err(HostError::Timeout(_)) => {
                Answer::no(say!("services.home_gave_no_answer_in_time_try_again"))
            }
            Err(_) => Answer::no(say!(
                "services.home_did_not_answer_close_sharing_and_open_it"
            )),
        }
    }

    async fn look(&mut self, bus: &mut impl Bus) {
        let answer = self.ask(bus, "list", self.sharing.asks_for()).await;
        self.sharing.look_at(answer);
    }

    /// What is going on, while Home does it.
    async fn show(&self, bus: &mut impl Bus) -> Result<(), HostError> {
        bus.present(&self.screen()?).await
    }

    /// Do what the person chose. The library then shows how things are now.
    async fn go_on(&mut self, bus: &mut impl Bus, step: Step) -> Result<(), HostError> {
        match step {
            Step::Stay => {}
            Step::Look => {
                self.show(bus).await?;
                self.look(bus).await;
            }
            Step::Change(change) => {
                self.show(bus).await?;
                let answer = self.ask(bus, "change", change.params).await;
                let done = self.sharing.changed(answer, change.done);
                for turn in 0..if change.models { MODEL_LOOKS } else { 1 } {
                    if done && change.models {
                        bus.sleep(MODEL_WAIT_MS).await;
                    }
                    self.look(bus).await;
                    if !done || self.sharing.has_models() {
                        break;
                    }
                    if turn + 1 == MODEL_LOOKS {
                        self.sharing.no_models_yet();
                    }
                }
            }
        }
        Ok(())
    }
}

impl App for Program {
    fn screen(&self) -> Result<Document, String> {
        self.sharing.screen()
    }

    async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
        let step = match event {
            // Home names the page of every opening, also when the app runs already.
            Event::Message(bytes) => self.sharing.open(&bytes),
            Event::Pressed(action) | Event::Confirmed(action) => self.sharing.act(&action),
            Event::GrantRevoked(ended) => {
                self.grants.retain(|(_, id)| *id != ended);
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.go_on(bus, step).await
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_app!(
    Program,
    "../../elastos/wit/packages/core-0.1",
    "../../elastos/wit/packages/ui-0.2",
    "../../elastos/wit/packages/modules-0.1"
);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};
    use elastos_capsule_os::{Block, Card, Events, Span};

    struct Script(Vec<Event>);

    impl Events for Script {
        async fn next(&mut self) -> Option<Event> {
            (!self.0.is_empty()).then(|| self.0.remove(0))
        }
    }

    /// The person opens Sharing again in System, on the page where it stands.
    /// It looks at the list once more, and says so only while it does.
    #[test]
    fn a_page_that_is_opened_again_is_there_again_after_the_look() {
        let list = |name: &str| {
            let offer = serde_json::json!({
                "offer_id": "one", "kind": "browser_engine", "name": name, "shared": true
            });
            let answer = serde_json::json!({"status": "ok", "data": {
                "mine": [offer], "people": [], "page": 0, "pages": 1, "set_up_here": []
            }});
            Ok(answer.to_string().into_bytes())
        };
        let mut home = FakeHost::new();
        let answers = home.answers.entry("list".into()).or_default();
        answers.extend([list("Kitchen"), list("Office")]);
        let open = || Event::Message(br#"{"view":"mine"}"#.to_vec());
        let mut app = Program::default();
        let mut events = Script(vec![open(), open()]);
        drive(elastos_capsule_os::run(&mut app, &mut home, &mut events)).unwrap();
        assert_eq!(home.calls.len(), 2);
        let shows = |page: &Document, name: &str| {
            page.blocks().iter().any(|block| {
                matches!(block, Block::Card(Card(title, _)) if title.contains(name))
            })
        };
        assert!(home.presented().iter().any(|page| shows(page, "Kitchen")));
        let page = home.presented().last().unwrap();
        let heading = [Span::Plain("What you share".into())];
        assert!(matches!(
            page.blocks().first(),
            Some(Block::Heading { level: 1, spans }) if *spans == heading
        ));
        assert!(shows(page, "Office") && !shows(page, "Kitchen"));
        let last = format!("{page:?}");
        assert!(!last.contains("One moment"), "{last}");
        assert_eq!(home.presented().last(), Some(&app.screen().unwrap()));
    }
}
