//! The person's agents: which there are, what each is doing, and the stop.
//! Making one, turning it on and starting it stay on Home's own page.

use serde_json::{json, Value};

use crate::app::{Assistant, Step};
use crate::data::{self, words};
use crate::home::{Home, Service, Tone, Why};

pub const MOST: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub active: bool,
    /// `running` or `stopping`, when Home knows it.
    pub state: String,
    pub outcome: String,
    pub file: String,
}

#[derive(Debug, Default)]
pub struct Agents {
    pub known: bool,
    /// The owner allowed agents on this Home.
    pub on: bool,
    pub all: Vec<Agent>,
    pub version: u64,
    pub error: Option<String>,
    /// This Home does not tell apps about agents; its own page has them.
    pub elsewhere: bool,
}

impl Agent {
    pub fn told(&self) -> String {
        let state = match (self.state.as_str(), self.active) {
            ("running", _) => "Running",
            ("stopping", _) => "Stopping…",
            (_, true) => "On",
            (_, false) => "Off",
        };
        if self.outcome.is_empty() {
            state.to_string()
        } else if self.file.is_empty() {
            format!("{state} · {}", self.outcome)
        } else {
            format!("{state} · {} {}", self.outcome, self.file)
        }
    }
}

impl Agents {
    fn take(&mut self, answer: &Value) {
        let agents = answer.get("agents").and_then(Value::as_array);
        let all = agents
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|agent| {
                let agent = agent.as_object()?;
                let id = words(agent, "id").to_string();
                Some(Agent {
                    name: data::label(words(agent, "name"), 160, "An agent without a name"),
                    active: data::yes(agent, "active"),
                    state: words(agent, "state").to_string(),
                    outcome: data::label(words(agent, "outcome"), 600, ""),
                    file: data::cut_bytes(words(agent, "file"), 255).to_string(),
                    id,
                })
                .filter(|agent| !agent.id.is_empty())
            });
        let all: Vec<Agent> = all.take(MOST).collect();
        if all != self.all || !self.known {
            self.version += 1;
        }
        self.all = all;
        self.on = answer.get("on") == Some(&Value::Bool(true));
        self.known = true;
        self.elsewhere = false;
        self.error = None;
    }
}

impl Assistant {
    pub async fn read_agents(&mut self, home: &impl Home) {
        match self
            .ask(home, Service::Assistant, "agents", json!({}))
            .await
        {
            Ok(answer) => self.agents.take(&answer),
            Err(refused) if refused.why == Why::NotFound => {
                self.agents.known = true;
                self.agents.elsewhere = true;
            }
            Err(refused) => {
                self.agents.error = Some(data::cut_bytes(&refused.said, 600).to_string());
            }
        }
    }

    pub async fn stop_agent(&mut self, home: &impl Home, row: &str) {
        let mut agents = self.agents.all.iter();
        let Some(agent) = agents.find(|agent| crate::list::key(&agent.id) == row) else {
            return;
        };
        let (id, name) = (agent.id.clone(), agent.name.clone());
        match self
            .ask(home, Service::Assistant, "stop-agent", json!({ "id": id }))
            .await
        {
            Ok(answer) => {
                let word = |key: &str| answer.get(key).and_then(Value::as_str).unwrap_or_default();
                let (mut said, mut tone) = match word("state") {
                    "stopping" => (format!("{name} is stopping."), Tone::Neutral),
                    "stopped" => (format!("{name} is stopped."), Tone::Good),
                    _ => (
                        format!("Home could not confirm that {name} stopped."),
                        Tone::Warning,
                    ),
                };
                let step = word("unknown");
                if !step.is_empty() {
                    said.push_str(&format!(" Home could not confirm how step {step} ended."));
                    tone = Tone::Warning;
                }
                self.say(said, tone);
            }
            Err(refused) => self.refused(&refused),
        }
        self.later(Step::Agents);
    }
}
