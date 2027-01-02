//! Pictures and films from a model that makes them, today's Studio. Each
//! conversation has its own words, its last result and all that was made
//! before, in the record as today's page keeps them.

use serde_json::{json, Value};

use crate::app::{Assistant, Step, View};
use crate::data::{self, words, Fields};
use crate::home::{Home, Tone};
use crate::models::{Makes, Model};
use crate::workspace;

const CONTENT: &str = "elastos.model.output.content/v1";
const OBJECT: &str = "elastos.model.output.object/v1";

/// One picture that was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// The words of the person, whole, and as much of them as a row shows.
    pub prompt: String,
    pub words: String,
    pub told: String,
    pub video: bool,
    /// The name under which Home shows it, and the one under which it is kept.
    pub picture: Option<String>,
    pub resource: Option<String>,
}

fn studio(fields: &Fields) -> Option<&Fields> {
    fields.get("studio").and_then(Value::as_object)
}

fn studio_mut(fields: &mut Fields) -> &mut Fields {
    let studio = fields.entry("studio").or_insert_with(|| json!({}));
    if !studio.is_object() {
        *studio = json!({});
    }
    studio.as_object_mut().expect("an object stands here now")
}

fn text(fields: Option<&Fields>, key: &str) -> Option<String> {
    let text = words(fields?, key);
    (!text.is_empty()).then(|| text.to_string())
}

/// What a person reads about a run, in the words of the record.
fn outcome(run: &Fields) -> String {
    let said = run.get("error").and_then(Value::as_object);
    let said = said
        .map(|error| words(error, "message"))
        .unwrap_or_default();
    match words(run, "status") {
        "completed" => "Finished".into(),
        "submitting" | "running" | "prepared" => "Being made".into(),
        "cancelled" | "stopped" if data::yes(run, "unconfirmed") => {
            "Stopped here. The model may still finish it.".into()
        }
        "cancelled" | "stopped" => "Stopped".into(),
        "settlement_unknown" => "How it ended is not known".into(),
        "not_sent" if said.is_empty() => "Not sent".into(),
        _ if said.is_empty() => "It did not work".into(),
        _ => said.into(),
    }
}

impl Assistant {
    fn studio(&self) -> Option<&Fields> {
        studio(&self.open.as_ref()?.fields)
    }

    /// Whether the open conversation has anything to do with pictures. Without
    /// a model for them there is no way to them, but what is there stays.
    pub fn shows_pictures(&self) -> bool {
        self.models.painters().next().is_some() || self.studio().is_some()
    }

    pub fn picture_words(&self) -> String {
        let Some(open) = &self.open else {
            return String::new();
        };
        let draft = open.fields.get("composerDraft").and_then(Value::as_object);
        let studio = open.fields.get("mode") == Some(&json!("studio"));
        text(self.studio(), "studioDraft")
            .or_else(|| text(draft.filter(|_| studio), "text"))
            .map(|text| data::plain(&text))
            .unwrap_or_default()
    }

    pub fn picture_typed(&mut self, typed: &str) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        studio_mut(&mut open.fields).insert("studioDraft".into(), typed.into());
        open.changed = true;
        self.draft_touched();
    }

    pub fn painter(&self) -> Option<&Model> {
        let wanted = text(self.studio(), "selectedStudioOfferId");
        match wanted.and_then(|id| self.models.painters().find(|model| model.id == id)) {
            Some(model) => Some(model),
            // Any other gets the words of the person, so the person chooses it.
            None => self
                .models
                .painters()
                .find(|model| model.ready && model.is_here()),
        }
    }

    pub fn choose_painter(&mut self, id: &str) {
        let chat = self.open_id().to_string();
        self.change_chat(&chat, |fields| {
            studio_mut(fields).insert("selectedStudioOfferId".into(), id.into());
        });
    }

    /// Everything that was made here, the newest first.
    pub fn made(&self) -> Vec<Made> {
        let history = self.studio().and_then(|studio| studio.get("studioHistory"));
        let history = history
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let runs = history.iter().rev().filter_map(Value::as_object);
        runs.map(|run| {
            let output = run.get("output").and_then(Value::as_object);
            Made {
                prompt: data::plain(words(run, "prompt")),
                words: data::label(words(run, "prompt"), 400, "An earlier picture"),
                told: data::cut_bytes(&data::plain(&outcome(run)), 600).to_string(),
                video: words(run, "mediaLabel") == "Video",
                picture: text(output, "picture"),
                resource: text(output, "resource_id"),
            }
        })
        .collect()
    }

    /// The run of the open conversation that nobody saw end.
    pub fn picture_is_open(&self) -> bool {
        let run = self.studio().and_then(|studio| studio.get("activeRun"));
        let Some(run) = run.and_then(Value::as_object) else {
            return false;
        };
        !self.busy()
            && !data::yes(run, "terminal")
            && !words(run, "runId").is_empty()
            && matches!(words(run, "actorCapsule"), "" | "assistant")
            && run.get("attachmentAllowed") != Some(&Value::Bool(false))
    }

    pub fn make_picture(&mut self, home: &impl Home) {
        let asked = self.picture_words().trim().to_string();
        if asked.is_empty() {
            return self.say("Describe the picture first.", Tone::Neutral);
        }
        if self.busy() {
            return self.say(
                "Wait until this conversation has its answer.",
                Tone::Neutral,
            );
        }
        let Some(model) = self.painter().filter(|model| model.ready).cloned() else {
            return self.say("No model for pictures is ready.", Tone::Warning);
        };
        let chat = self.open_id().to_string();
        let request = self.new_id(home, "ask");
        let video = model.makes == Makes::Video;
        let run = json!({
            "runId": "", "createRequestId": request, "sessionId": chat,
            "actorCapsule": "assistant", "mode": "studio", "prompt": asked, "draft": asked,
            "offerId": model.id, "operation": if video { "video.generate" } else { "image.generate" },
            "mediaLabel": if video { "Video" } else { "Image" }, "afterSequence": 0,
            "outputText": "", "terminal": false, "cancelRequested": false,
            "status": "submitting", "output": null, "error": null,
        });
        let time = self.time();
        self.change_chat(&chat, |fields| {
            if workspace::messages(fields).is_empty()
                && words(fields, "title") == workspace::NEW_CHAT
            {
                fields.insert("title".into(), crate::markdown::title(&asked).into());
            }
            fields.insert("mode".into(), "studio".into());
            time.stamp(fields, "updatedAt");
            let studio = studio_mut(fields);
            studio.insert("activeRun".into(), run.clone());
            studio.insert("studioResult".into(), Value::Null);
            let history = studio.entry("studioHistory").or_insert_with(|| json!([]));
            match history.as_array_mut() {
                Some(history) => history.push(run),
                None => *history = json!([run]),
            }
        });
        let live = self.new_live(&chat, false);
        self.lives.push(live);
        self.view = View::Pictures;
        self.later(Step::Save);
        self.later(Step::Paint(chat));
    }

    pub async fn send_picture(&mut self, home: &impl Home, chat: &str) {
        self.capture();
        let run = self.work.now.chat(chat).and_then(|chat| {
            let fields = chat.fields().ok()?;
            studio(&fields)?.get("activeRun")?.as_object().cloned()
        });
        let Some(run) = run else {
            return self.lives.retain(|live| live.chat != chat);
        };
        let Some(model) = self.models.get(words(&run, "offerId")).cloned() else {
            let said = "This model is not offered any more.".to_string();
            return self.picture_over(chat, "not_sent", said, None);
        };
        let params = json!({
            "request": words(&run, "createRequestId"), "model": model.id,
            "prompt": words(&run, "prompt"),
        });
        self.begin_run(home, chat, params, &model).await;
    }

    /// Changes the run of now, and the same one in the history.
    pub fn change_run(&mut self, chat: &str, change: impl Fn(&mut Fields)) {
        self.change_chat(chat, |fields| {
            let studio = studio_mut(fields);
            let run = studio.get_mut("activeRun").and_then(Value::as_object_mut);
            let Some(run) = run else { return };
            change(run);
            let run = run.clone();
            let request = words(&run, "createRequestId");
            let history = studio
                .get_mut("studioHistory")
                .and_then(Value::as_array_mut);
            let same = history
                .into_iter()
                .flatten()
                .filter_map(Value::as_object_mut);
            for old in same.filter(|old| words(old, "createRequestId") == request) {
                *old = run.clone();
            }
        });
    }

    pub fn picture_began(&mut self, chat: &str, run: &str) {
        self.change_run(chat, |fields| {
            fields.insert("runId".into(), run.into());
            fields.insert("status".into(), "running".into());
        });
    }

    /// Home gives a local object its full name and published content a preview.
    pub fn picture_done(&mut self, chat: &str) {
        let live = self.lives.iter().find(|live| live.chat == chat);
        let result = live.and_then(|live| data::parse(&live.text).ok());
        let result = result.as_ref().and_then(Value::as_object);
        let picture = text(result, "picture");
        let schema = text(result, "schema");
        let schema = match schema.as_deref() {
            Some(OBJECT) => Some(OBJECT),
            Some(CONTENT) => Some(CONTENT),
            // Older Homes sent only the name and preview for published pictures.
            None if picture.is_some() => Some(CONTENT),
            _ => None,
        };
        match (schema, text(result, "resource")) {
            (Some(schema), Some(resource)) => {
                let output = json!({
                    "schema": schema, "resource_id": resource, "picture": picture,
                });
                self.picture_over(chat, "completed", String::new(), Some(output));
            }
            _ => {
                let said = "The model finished, but Home got no picture from it.".to_string();
                self.picture_over(chat, "failed", said, None);
            }
        }
    }

    pub fn picture_over(&mut self, chat: &str, status: &str, said: String, output: Option<Value>) {
        self.lives.retain(|live| live.chat != chat);
        let unknown = status == "settlement_unknown";
        let error = (!said.is_empty()).then(|| json!({ "message": data::cut_bytes(&said, 600) }));
        self.change_run(chat, |run| {
            run.insert("status".into(), status.into());
            run.insert("terminal".into(), (!unknown).into());
            run.insert("error".into(), error.clone().unwrap_or(Value::Null));
            run.insert("output".into(), output.clone().unwrap_or(Value::Null));
        });
        if let Some(output) = &output {
            self.change_chat(chat, |fields| {
                let studio = studio_mut(fields);
                let resource = output["resource_id"].clone();
                let run = studio.get("activeRun").and_then(Value::as_object);
                let label = run.map(|run| words(run, "mediaLabel").to_string());
                let result = json!({
                    "mediaLabel": label, "schema": output["schema"], "resourceId": resource,
                });
                let asked = run.map(|run| words(run, "prompt").to_string());
                studio.insert("studioResult".into(), result);
                // The words were used, unless the person wrote other ones since.
                if asked.as_deref() == Some(words(studio, "studioDraft").trim()) {
                    studio.insert("studioDraft".into(), "".into());
                }
            });
        }
        self.later(Step::Save);
        if self.open_id() == chat && !said.is_empty() {
            self.say(said, if unknown { Tone::Warning } else { Tone::Bad });
        }
    }

    /// Looks once more how it ended.
    pub fn picture_look(&mut self) {
        if !self.picture_is_open() {
            return;
        }
        let run = self.studio().and_then(|studio| studio.get("activeRun"));
        let run = run.and_then(Value::as_object);
        let run = run.map(|run| words(run, "runId").to_string());
        let chat = self.open_id().to_string();
        let mut live = self.new_live(&chat, false);
        live.run = run;
        self.lives.push(live);
        self.later(Step::Follow(chat));
    }
}
