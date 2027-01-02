//! Archive as the library runs it: what the app needs goes to Home, and what
//! Home answers comes back.

use std::collections::BTreeMap;

use elastos_capsule_os::v3::words::{Ending, Happening, Refused, Row, Service, Work};
use elastos_capsule_os::v3::{Answer, App, Event, Home, Screen};
use serde_json::Value;

use crate::app::{Archives, Ask};

#[derive(Default)]
pub struct Archive {
    app: Archives,
    /// What the app needs of Home. It is asked after the screen is shown, so
    /// the person sees that something goes on.
    waiting: Vec<Ask>,
    /// The tasks that go on, and what the app calls each.
    tasks: BTreeMap<u64, u64>,
    /// The rights of this run by resource and action.
    rights: BTreeMap<(String, &'static str), String>,
}

const LIBRARY: &str = "elastos://home/library";

impl App for Archive {
    fn screen(&self, _window: u32, page: &mut Screen) {
        self.app.screen(page);
    }

    fn rows(&self, _window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        self.app.rows(list, first as usize, count as usize)
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        match event {
            Event::Started(message) => self.app.message(&message),
            Event::GrantEnded(id) => self.rights.retain(|_, known| *known != id),
            Event::Did(event) => match &event.what {
                Happening::Ended(task, ending) => {
                    if let Some(tag) = self.tasks.remove(task) {
                        let answer = brought(*task, ending, home).await;
                        self.app.told(tag, answer);
                    }
                }
                _ => self.app.hear(&event),
            },
        }
        self.waiting.extend(self.app.asks());
        Ok(())
    }

    fn is_live(&self) -> bool {
        !self.waiting.is_empty()
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        for ask in std::mem::take(&mut self.waiting) {
            self.ask(ask, home).await;
        }
        self.waiting.extend(self.app.asks());
        Ok(())
    }
}

/// What a task brought. Every answer this app asks for is a JSON object.
async fn brought(task: u64, ending: &Ending, home: &impl Home) -> Result<Value, String> {
    match ending {
        Ending::Done(_) => {
            let bytes = home.task_result(task).await.map_err(words)?;
            serde_json::from_slice(&bytes).map_err(|_| "Home gave an unexpected answer.".into())
        }
        Ending::Failed(why) => Err(why.said.clone()),
        Ending::Cancelled => Err("This was stopped.".into()),
    }
}

fn words(why: Refused) -> String {
    why.said
}

impl Archive {
    async fn right(
        &mut self,
        resource: &str,
        action: &'static str,
        reason: &str,
        home: &impl Home,
    ) -> Result<String, String> {
        let name = (resource.to_string(), action);
        if let Some(known) = self.rights.get(&name) {
            return Ok(known.clone());
        }
        let grant = home.allow(resource, action, reason).await.map_err(words)?;
        self.rights.insert(name, grant.id.clone());
        Ok(grant.id)
    }

    async fn ask(&mut self, ask: Ask, home: &mut impl Home) {
        let (tag, task) = match ask {
            Ask::App { press, app } => {
                if let Err(why) = home.open_app(press, app, "{}").await {
                    self.app.refused(words(why));
                }
                return;
            }
            Ask::Focus(id) => {
                // When the element is gone by now, nothing is lost.
                let _ = home.focus(0, id).await;
                return;
            }
            Ask::Archive {
                tag,
                operation,
                action,
                params,
            } => {
                let reason = match action {
                    "write" => "Copy files out of the archive you opened",
                    _ => "Show what is inside the archive you opened",
                };
                let resource = format!("localhost://object/{operation}");
                let task = match self.right(&resource, action, reason, home).await {
                    Ok(grant) => {
                        let work = Work::Provider {
                            resource,
                            operation: operation.into(),
                            grant: Some(grant),
                        };
                        home.start(work, params.to_string().into_bytes())
                            .await
                            .map_err(words)
                    }
                    Err(why) => Err(why),
                };
                (tag, task)
            }
            Ask::Library {
                tag,
                operation,
                change,
                params,
            } => {
                let (action, reason) = match change {
                    true => ("write", "Make a new ZIP file of what you choose"),
                    false => ("read", "Let you choose a folder or a file of your Library"),
                };
                let task = match self.right(LIBRARY, action, reason, home).await {
                    Ok(_) => {
                        let (service, operation) = (Service::Library, operation.into());
                        let work = Work::Service { service, operation };
                        home.start(work, params.to_string().into_bytes())
                            .await
                            .map_err(words)
                    }
                    Err(why) => Err(why),
                };
                (tag, task)
            }
        };
        match task {
            Ok(task) => {
                self.tasks.insert(task, tag);
            }
            Err(why) => self.app.told(tag, Err(why)),
        }
    }
}

#[cfg(test)]
#[path = "program_tests.rs"]
mod tests;
