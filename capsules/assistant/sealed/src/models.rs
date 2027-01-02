//! The models a person can ask, as Home lists them.

use serde_json::Value;

use crate::context::Window;
use crate::data::{self, words, Fields};
use crate::workspace::Choice;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Here,
    Someone,
    Outside,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Makes {
    #[default]
    Text,
    Image,
    Video,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    /// The name of the model itself; it stays when Home offers it anew.
    pub cid: Option<String>,
    pub name: String,
    pub place: Place,
    pub makes: Makes,
    pub ready: bool,
    pub why: String,
    pub goes_to: String,
    pub facts: Vec<(String, String)>,
    pub window: Window,
    pub getting: Option<(u64, u64)>,
    /// The entry of the inbox that waits for the owner's yes.
    pub waits_for: Option<String>,
}

impl Model {
    fn of(fields: &Fields) -> Option<Self> {
        let id = words(fields, "id").to_string();
        if id.is_empty() {
            return None;
        }
        let number = |of: &Fields, key: &str| data::number(of.get(key));
        let optional = |key: &str| {
            let text = words(fields, key).to_string();
            (!text.is_empty()).then_some(text)
        };
        let place = match words(fields, "where") {
            "someone" => Place::Someone,
            "outside" => Place::Outside,
            _ => Place::Here,
        };
        let name = data::label(words(fields, "name"), 160, "Model");
        let mut window = Window::default();
        if let Some(Value::Object(sizes)) = fields.get("context") {
            let (holds, answers) = (number(sizes, "window"), number(sizes, "answer"));
            if answers > 0 && answers < holds {
                window = Window {
                    holds,
                    answers,
                    ..window
                };
            }
        }
        if let most @ 1.. = number(fields, "most_bytes") {
            window.bytes = most;
        }
        let facts = fields.get("facts").and_then(Value::as_array);
        let facts = facts
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|fact| {
                let fact = fact.as_object()?;
                let [term, value] =
                    ["term", "value"].map(|key| data::label(words(fact, key), 500, ""));
                (!term.is_empty() && !value.is_empty()).then_some((term, value))
            });
        Some(Self {
            place,
            makes: match words(fields, "makes") {
                "image" => Makes::Image,
                "video" => Makes::Video,
                _ => Makes::Text,
            },
            ready: data::yes(fields, "ready"),
            why: data::label(words(fields, "why"), 500, ""),
            goes_to: match words(fields, "goes_to") {
                "" if place == Place::Here => "This Home".into(),
                "" => name.clone(),
                told => data::label(told, 160, "another place"),
            },
            facts: facts.take(12).collect(),
            window,
            getting: match fields.get("getting") {
                Some(Value::Object(of)) => Some((number(of, "done"), number(of, "of"))),
                _ => None,
            },
            waits_for: optional("waits_for"),
            cid: optional("cid"),
            name,
            id,
        })
    }

    pub fn is_here(&self) -> bool {
        self.place == Place::Here
    }

    /// Why it is not there yet, while it comes by itself.
    pub fn on_its_way(&self) -> String {
        match self.why.strip_prefix("It ") {
            Some(reason) => format!("{} {reason}.", self.name),
            None if self.why.is_empty() => format!("{} is on its way to this Home.", self.name),
            None => self.why.clone(),
        }
    }

    /// Where the messages of a conversation go.
    pub fn privacy(&self) -> String {
        match self.place {
            Place::Here => "Private on this Home".into(),
            _ => format!("Your messages go to {}", self.goes_to),
        }
    }

    /// Who pays for it, when that is somebody.
    pub fn payer(&self) -> Option<&str> {
        let fact = self.facts.iter().find(|(term, _)| term == "Who pays");
        fact.map(|(_, payer)| payer.as_str())
    }

    pub fn is(&self, choice: &Choice) -> bool {
        match (&choice.selected_model_cid, &self.cid) {
            (Some(wanted), Some(own)) => wanted == own,
            _ => choice.live_offer_id.as_deref() == Some(&self.id),
        }
    }

    pub fn choice(&self) -> Choice {
        Choice {
            live_offer_id: Some(self.id.clone()),
            selected_model_cid: self.cid.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Models {
    pub all: Vec<Model>,
    /// Home answered at least once.
    pub known: bool,
    pub asking: bool,
    /// Why there is no list, in Home's words.
    pub error: Option<String>,
    /// Home could not read which models are its own. The list has a gap.
    pub unread: bool,
    pub other_away: bool,
    /// Home has a model that it cannot name or offer yet.
    looking: bool,
    /// How often this app looked for it since the person asked.
    looks: usize,
    /// No model runs on this Home; a person can add one that runs elsewhere.
    pub only_outside: bool,
}

/// Looks for a model that should be there any moment.
const LOOKS: usize = 10;

impl Models {
    pub fn take(&mut self, answer: &Value) {
        let rows = answer.get("models").and_then(Value::as_array);
        let all: Vec<Model> = rows
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|row| Model::of(row.as_object()?))
            .take(200)
            .collect();
        let says = |key: &str| answer.get(key) == Some(&Value::Bool(true));
        self.unread = says("unread");
        self.other_away = says("other_away");
        let old = std::mem::replace(&mut self.all, all);
        if self.unread {
            // What Home could not read is not gone. The names of its own models
            // stay as they were.
            let own = |model: &Model| model.is_here() && model.cid.is_some();
            let gap = old.into_iter().filter(|old| own(old));
            let gap: Vec<Model> = gap.filter(|old| self.get(&old.id).is_none()).collect();
            self.all.extend(gap);
        }
        self.looking = says("looking");
        self.looks = if self.looking { self.looks + 1 } else { 0 };
        self.only_outside = says("only_outside");
        self.known = true;
        self.error = None;
    }

    /// Something comes any moment, and the app looks again by itself.
    pub fn is_looking(&self) -> bool {
        self.looking && self.looks < LOOKS
    }

    /// The person asks for a look, so the app looks again a while.
    pub fn look_anew(&mut self) {
        self.looks = 0;
    }

    /// What stands between this Home and a model of its own that should be
    /// there. Not known is not the same as not there. `chosen`: the person
    /// chose one of this Home, so it was there. Without that and without one
    /// that somebody offers, a Home that has no list has no model either.
    pub fn gap(&self, chosen: bool) -> Option<&'static str> {
        match (self.unread && (chosen || self.looking), self.looking) {
            (true, _) => Some("Home could not read its own models. Look again."),
            (_, true) if self.is_looking() => Some("Checking the models of this Home…"),
            (_, true) => Some("The model is not ready yet. Look again."),
            _ => None,
        }
    }

    /// There is no model, and Home knows it.
    pub fn is_empty(&self, chosen: bool) -> bool {
        self.known
            && !self.other_away
            && self.error.is_none()
            && self.gap(chosen).is_none()
            && self.writers().next().is_none()
    }

    pub fn writers(&self) -> impl Iterator<Item = &Model> {
        self.all.iter().filter(|model| model.makes == Makes::Text)
    }

    pub fn painters(&self) -> impl Iterator<Item = &Model> {
        self.all.iter().filter(|model| model.makes != Makes::Text)
    }

    /// The person's choice as it is, also when Home does not offer it now. For
    /// somebody who never chose, the first of this Home. Every other model
    /// sends the messages away, so only the person chooses one.
    pub fn chosen(&self, choice: &Choice) -> Option<&Model> {
        if choice.is_none() {
            return self.writers().find(|model| model.is_here() && model.ready);
        }
        self.writers().find(|model| model.is(choice))
    }

    pub fn get(&self, id: &str) -> Option<&Model> {
        self.all.iter().find(|model| model.id == id)
    }

    /// A model that is on its way to this Home.
    pub fn getting(&self) -> Option<&Model> {
        self.writers().find(|model| model.getting.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn models(rows: Value) -> Models {
        let mut models = Models::default();
        models.take(&json!({ "models": rows, "at": 5 }));
        models
    }

    #[test]
    fn a_model_says_where_the_messages_go() {
        let models = models(json!([
            { "id": "a", "name": "Qwen", "where": "this-computer", "ready": true, "cid": "bafy" },
            { "id": "b", "name": "Mia's model", "where": "someone", "ready": true, "goes_to": "Mia" },
            { "id": "c", "name": "GPT\n5", "where": "outside", "ready": false, "why": "It needs your yes.",
              "waits_for": "i1", "context": { "window": 128000, "answer": 16000 }, "most_bytes": 70000,
              "facts": [{ "term": "Who pays", "value": "You" }, { "term": "", "value": "x" }, 5] },
            { "name": "no id" }, 7,
        ]));
        let told: Vec<String> = models.all.iter().map(Model::privacy).collect();
        assert_eq!(
            told,
            [
                "Private on this Home",
                "Your messages go to Mia",
                "Your messages go to GPT 5"
            ]
        );
        let last = &models.all[2];
        assert_eq!(
            last.window,
            Window {
                holds: 128_000,
                answers: 16_000,
                bytes: 70_000,
            }
        );
        assert_eq!(last.facts, [("Who pays".to_string(), "You".to_string())]);
        assert_eq!(last.waits_for.as_deref(), Some("i1"));
    }

    #[test]
    fn a_choice_stays_and_is_never_swapped_for_another_model() {
        let models = models(json!([
            { "id": "p", "name": "Painter", "makes": "image", "ready": true },
            { "id": "new-id", "name": "Qwen", "ready": false, "cid": "bafy1" },
            { "id": "b", "name": "B", "ready": true },
        ]));
        let choice = |id: &str, cid: Option<&str>| Choice {
            live_offer_id: Some(id.into()),
            selected_model_cid: cid.map(str::to_string),
        };
        let name = |choice: &Choice| models.chosen(choice).map(|model| model.name.as_str());
        assert_eq!(name(&Choice::default()), Some("B"));
        assert_eq!(name(&choice("old-id", Some("bafy1"))), Some("Qwen"));
        assert_eq!(name(&choice("b", None)), Some("B"));
        assert_eq!(name(&choice("gone", None)), None);
        assert_eq!(name(&choice("b", Some("bafy9"))), Some("B"));
        assert_eq!(models.painters().count(), 1);
    }

    #[test]
    fn a_list_with_a_gap_is_no_short_list() {
        let own = json!({ "id": "model:q", "cid": "bafy1", "name": "Qwen", "ready": true });
        let other = json!({ "id": "h", "name": "H", "where": "outside", "ready": true });
        let mut models = models(json!([own, other]));
        models.take(&json!({ "models": [other], "unread": true }));
        let names: Vec<&str> = models.all.iter().map(|model| model.name.as_str()).collect();
        assert_eq!(names, ["H", "Qwen"]);
        assert!(models.gap(true).unwrap().contains("could not read"));
        assert_eq!(models.gap(false), None, "nobody misses one");
        models.take(&json!({ "models": [other], "unread": true, "looking": true }));
        assert!(models.gap(false).unwrap().contains("could not read"));
        models.take(&json!({ "models": [other] }));
        assert_eq!((models.all.len(), models.gap(true)), (1, None));
        for _ in 0..9 {
            models.take(&json!({ "models": [], "looking": true }));
            assert!(models.is_looking() && !models.is_empty(true));
        }
        models.take(&json!({ "models": [], "looking": true }));
        assert_eq!(
            models.gap(true),
            Some("The model is not ready yet. Look again.")
        );
        assert!(!models.is_looking() && !models.is_empty(true));
        models.look_anew();
        assert!(models.is_looking());
        models.take(&json!({ "models": [] }));
        assert!(models.is_empty(true));
    }

    #[test]
    fn an_answer_of_another_kind_is_an_empty_list() {
        for answer in [json!(null), json!({ "models": 5 }), json!([])] {
            let mut models = Models::default();
            models.take(&answer);
            assert!(models.known && models.all.is_empty());
        }
    }
}
