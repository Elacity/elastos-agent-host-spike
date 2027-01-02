//! What waits for the person's yes: a model outside this Home, the plan of an
//! agent, a right that an agent asks for. The yes itself is given in Home's
//! own question. This app shows what is asked, and can say no.

use serde_json::{json, Value};

use crate::app::{Assistant, Step};
use crate::data::{self, words, Fields};
use crate::home::{Ending, Home, Service, Tone, Why, Work};

/// What this page shows of the inbox. The rest is counted.
const KINDS: [&str; 3] = ["hosted_route_decision", "agent_plan", "capability_request"];
/// More cards than anybody reads; the inbox has them all.
pub const MOST: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// A name for its elements on the screen.
    pub name: String,
    pub title: String,
    pub body: String,
    pub cut: bool,
    pub at: u64,
    /// Names what was asked as it was shown.
    pub mark: Option<String>,
    /// What can be answered, in the words of whoever asks.
    pub answers: Vec<Reply>,
    /// A no without a name of its own is possible.
    pub can_refuse: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: String,
    pub label: String,
    /// It allows something. Any other takes away, or allows nothing.
    pub yes: bool,
    /// Home puts its own question first.
    asks: bool,
}

#[derive(Debug, Default)]
pub struct Waiting {
    pub known: bool,
    pub entries: Vec<Entry>,
    /// How many of these do not fit on the page.
    pub more: usize,
    pub error: Option<String>,
    /// The task that waits for the person's answer to Home's own question.
    pub asked: Option<u64>,
    /// What the person answers there allows something.
    says_yes: bool,
}

fn entry(fields: &Fields) -> Option<Entry> {
    let id = words(fields, "id").to_string();
    let kind = words(fields, "kind");
    // Apps ask for rights as well; those stay in the inbox.
    let agents = kind != "capability_request" || id.contains(":agent:");
    // One that has its answer stands in the inbox, where it can be ended.
    let waits = fields.get("waits") != Some(&Value::Bool(false));
    if id.is_empty() || !KINDS.contains(&kind) || !agents || !waits {
        return None;
    }
    let answers = fields.get("answers").and_then(Value::as_array);
    let answers = answers
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|answer| {
            let answer = answer.as_object()?;
            let yes = words(answer, "says") != "no";
            let instead = if yes { "Yes" } else { "No" };
            Some(Reply {
                label: data::label(words(answer, "label"), 100, instead),
                asks: yes || data::yes(answer, "asks"),
                id: words(answer, "id").to_string(),
                yes,
            })
            .filter(|answer| !answer.id.is_empty())
        });
    let answers: Vec<Reply> = answers.take(6).collect();
    let named = answers.iter().any(|answer| !answer.yes);
    // A button names a position in this particular set of answers.
    let mark = words(fields, "mark");
    let body = data::plain(words(fields, "body"));
    let shown = data::cut_bytes(&body, 32_000);
    Some(Entry {
        name: data::content_mark(&format!("{id}{mark}")),
        title: data::label(words(fields, "title"), 200, "Something waits for you"),
        body: shown.to_string(),
        cut: data::yes(fields, "cut") || shown.len() < body.len(),
        at: data::number(fields.get("at")),
        mark: (!mark.is_empty()).then(|| mark.to_string()),
        can_refuse: !named && fields.get("can_refuse") != Some(&Value::Bool(false)),
        answers,
        id,
    })
}

impl Waiting {
    fn take(&mut self, answer: &Value) {
        self.entries.clear();
        self.more = 0;
        self.known = true;
        self.error = None;
        self.add_page(answer);
    }

    fn add_page(&mut self, answer: &Value) {
        // Leave room for the controls and the rest of the window.
        let mut bytes: usize = self.entries.iter().map(|item| item.body.len()).sum();
        let entries = answer.get("entries").and_then(Value::as_array);
        let entries = entries.into_iter().flatten();
        for item in entries.filter_map(|one| entry(one.as_object()?)) {
            bytes += item.body.len();
            if self.more > 0 || self.entries.len() >= MOST || bytes > 320_000 {
                self.more += 1;
            } else {
                self.entries.push(item);
            }
        }
    }

    pub fn count(&self) -> usize {
        self.entries.len() + self.more
    }
}

/// Seconds or milliseconds since 1970, whichever Home gave.
pub fn in_ms(at: u64) -> u64 {
    if at < 100_000_000_000 {
        at * 1_000
    } else {
        at
    }
}

impl Assistant {
    pub async fn read_inbox(&mut self, home: &impl Home) {
        // The first page may contain only news. Keep the previous list until
        // all pages of the same look have arrived.
        let mut found = Waiting::default();
        let mut params = json!({});
        let mut from = 0;
        loop {
            let answer = match self.ask(home, Service::Inbox, "list", params).await {
                Ok(answer) => answer,
                Err(refused) => {
                    self.waiting.error = Some(data::cut_bytes(&refused.said, 600).to_string());
                    return;
                }
            };
            if from == 0 {
                found.take(&answer);
            } else {
                found.add_page(&answer);
            }
            let Some(next) = answer["next"].as_u64() else {
                break;
            };
            let at = answer["at"].as_str().unwrap_or_default();
            if next <= from || at.is_empty() {
                self.waiting.error = Some("Home could not show the rest of the inbox.".into());
                return;
            }
            from = next;
            params = json!({"from": from, "at": at});
        }
        self.waiting.entries = found.entries;
        self.waiting.more = found.more;
        self.waiting.known = true;
        self.waiting.error = None;
    }

    /// `taken` is the place of the answer that the person took; none is the no
    /// without a name.
    pub async fn answer_waiting(&mut self, home: &impl Home, name: &str, taken: Option<usize>) {
        if self.waiting.asked.is_some() {
            return;
        }
        let Some(entry) = self.waiting.entries.iter().find(|entry| entry.name == name) else {
            return;
        };
        let mut params = json!({ "id": entry.id });
        if let Some(mark) = &entry.mark {
            // Home does nothing when the request is another one by now.
            params["mark"] = json!(mark);
        }
        let answer = taken.and_then(|place| entry.answers.get(place).cloned());
        if taken.is_some() && answer.is_none() {
            return;
        }
        if let Some(answer) = &answer {
            params["answer"] = json!(answer.id);
        }
        if !answer.as_ref().is_some_and(|answer| answer.asks) {
            match self.ask(home, Service::Inbox, "refuse", params).await {
                Ok(answer) => self.waiting_told(&answer, "You said no."),
                Err(refused) => self.refused(&refused),
            }
            return self.look_at_waiting();
        }
        self.waiting.says_yes = answer.is_some_and(|answer| answer.yes);
        // Home asks its own question first, and a person takes their time.
        let service = Service::Inbox;
        let work = Work::Service {
            service,
            operation: "answer".into(),
        };
        let started = match self.right(home, service, "answer").await {
            Ok(()) => home.start(work, params.to_string().into_bytes()).await,
            Err(refused) => Err(refused),
        };
        match started {
            Ok(task) => self.waiting.asked = Some(task),
            Err(refused) => self.refused(&refused),
        }
    }

    /// Home's question was answered. `false`: this task was another one.
    pub async fn waiting_ended(&mut self, home: &impl Home, task: u64, ending: &Ending) -> bool {
        if self.waiting.asked != Some(task) {
            return false;
        }
        self.waiting.asked = None;
        match ending {
            Ending::Done(size) => {
                let told = match home.task_result(task).await {
                    Ok(bytes) if bytes.is_empty() && *size == 0 => Some(Value::Null),
                    Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .filter(Value::is_object),
                    Err(_) => None,
                };
                let Some(told) = told else {
                    self.say(
                        "Home could not show the result. Check the inbox before you try again.",
                        Tone::Warning,
                    );
                    self.look_at_waiting();
                    return true;
                };
                let instead = match self.waiting.says_yes {
                    true => "You said yes.",
                    false => "You said no.",
                };
                self.waiting_told(&told, instead);
            }
            // The person closed Home's question, or said no in it.
            Ending::Failed(refused) if refused.why == Why::Denied => {
                self.say(refused.said.clone(), Tone::Neutral);
            }
            Ending::Failed(refused) => self.refused(refused),
            Ending::Cancelled => {}
        }
        self.look_at_waiting();
        true
    }

    fn waiting_told(&mut self, answer: &Value, instead: &str) {
        let said = answer
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.say(data::label(said, 600, instead), Tone::Good);
    }

    fn look_at_waiting(&mut self) {
        self.later(Step::Inbox);
        self.later(Step::Models);
        if self.agents.known {
            self.later(Step::Agents);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_belongs_here_is_shown_and_the_rest_is_counted() {
        let one = |id: usize, kind: &str| {
            json!({ "id": format!("capability-request:agent:{id}"), "kind": kind, "title": "T", "body": "B",
                "at": 5, "answers": [{ "id": "yes", "label": "Allow" }, { "label": "no id" }] })
        };
        let mut entries: Vec<Value> = (0..50).map(|id| one(id, "agent_plan")).collect();
        entries.push(one(99, "direct_message"));
        entries.push(json!({ "id": "capability-request:app:1", "kind": "capability_request" }));
        entries.push(json!(7));
        let mut waiting = Waiting::default();
        waiting.take(&json!({ "entries": entries }));
        assert_eq!(
            (waiting.entries.len(), waiting.more, waiting.count()),
            (40, 10, 50)
        );
        assert_eq!(
            waiting.entries[0].answers,
            [Reply {
                id: "yes".into(),
                label: "Allow".into(),
                yes: true,
                asks: true
            }]
        );
        assert!(waiting.entries[0].can_refuse);
        // A model that was allowed has only its end. That is no question.
        let ended = json!({ "id": "a", "kind": "hosted_route_decision", "waits": false,
            "answers": [{ "id": "end", "label": "End", "says": "no", "asks": true }] });
        waiting.take(&json!({ "entries": [ended] }));
        assert_eq!(waiting.count(), 0);
        waiting.take(&json!(null));
        assert!(waiting.known && waiting.count() == 0);
        assert_eq!(
            (in_ms(1_760_000_000), in_ms(1_760_000_000_123)),
            (1_760_000_000_000, 1_760_000_000_123)
        );
    }
}
