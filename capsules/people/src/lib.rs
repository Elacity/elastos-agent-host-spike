//! People: your contacts, your Profile, and whether people can find you.
//!
//! This app holds no contact and no key. It asks Home for what it shows, and
//! Home makes every change, for the person who opened the app. Two buttons are
//! Home's own to do: `open.inbox`, and `open.chat-room.` with a contact.

mod summary;
mod view;

use elastos_capsule_os::{App, Bus, Call, Document, Event, HostError, News};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use summary::{key, Answer, Done, Summary};
use view::{contact, invited, State, View};

/// Home's own People app, and nobody else, gets this right without a question.
const EVERYTHING: &str = "localhost://people/app/*";
/// Said to a visitor of this Home.
const ONLY_LOOK: &str = "You can look at People here, and not change anything.";
const SILENT: &str = "Home did not answer. Try again.";
const OLD: &str = "Home did not answer. What you see may be old.";
/// Whoever opened this app has signed out, perhaps on another device.
const OVER: &str = "Close People and open it again.";
/// After so many answers in a row that say nothing, the person is told.
const FAILURES: u8 = 3;
/// The longest pause before the app asks again.
const PAUSE_MS: u64 = 10_000;

#[derive(Default)]
pub struct People {
    state: State,
    read: String,
    write: String,
    failures: u8,
    /// The person has chosen where to look.
    moved: bool,
}

fn call(grant: &str, operation: &str, params: Value) -> Call {
    Call {
        grant: grant.into(),
        resource: format!("localhost://people/app/{operation}"),
        operation: operation.into(),
        params: params.to_string().into_bytes(),
    }
}

/// What was asked for, or why not, in words for a person.
fn read<T: DeserializeOwned>(answer: Result<Vec<u8>, HostError>) -> Result<T, String> {
    let bytes = answer.map_err(|_| SILENT.to_string())?;
    let answer: Answer<T> = serde_json::from_slice(&bytes).map_err(|_| SILENT.to_string())?;
    match answer.data {
        Some(data) if answer.status == "ok" => Ok(data),
        _ if answer.code == "denied" => Err(OVER.into()),
        _ if answer.message.is_empty() => Err(SILENT.into()),
        _ => Err(answer.message),
    }
}

/// The ID in a start value, such as `{"did":"did:key:z6Mk…"}`.
fn wanted(message: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(message).ok()?;
    let id = value.get("did")?.as_str()?;
    let digits = id.strip_prefix("did:key:z")?;
    let plain = digits.bytes().all(|ch| ch.is_ascii_alphanumeric());
    (plain && !digits.is_empty() && id.len() <= 512).then(|| id.into())
}

impl People {
    fn find(&self) -> &str {
        let summary = self.state.summary.as_ref();
        summary.map_or("", |summary| summary.find.as_str())
    }

    async fn open<B: Bus>(&mut self, bus: &mut B) {
        self.state.trouble.clear();
        match bus
            .request_grant(EVERYTHING, &["read"], "show your contacts")
            .await
        {
            Ok(grant) => self.read = grant.id,
            Err(_) => {
                self.state.trouble =
                    "Home did not let People show your contacts. Close it and open it again."
                        .into();
                return;
            }
        }
        // A visitor of this Home may look and not change.
        let write = bus.request_grant(EVERYTHING, &["write"], "change your contacts");
        self.write = write.await.map(|grant| grant.id).unwrap_or_default();
        self.load(bus, "").await;
        self.look(bus).await;
    }

    /// Ask Home for the picture of now.
    async fn load<B: Bus>(&mut self, bus: &mut B, find: &str) {
        let answer = bus
            .call(call(&self.read, "summary", json!({ "find": find })))
            .await;
        match read::<Summary>(answer) {
            Ok(summary) => self.take(summary),
            Err(why) if self.state.summary.is_none() => self.state.trouble = why,
            Err(why) => self.state.told = why,
        }
    }

    fn take(&mut self, summary: Summary) {
        self.failures = 0;
        if self.state.told == OLD || self.state.told == OVER {
            self.state.told.clear();
        }
        // Home waited, and nothing changed.
        let Some(profile) = &summary.profile else {
            return;
        };
        // Without a Profile there is nothing to do with contacts yet. Whoever
        // opens People without a contact sees the invite, until there is one.
        // A Home that reaches no other Home has no invite.
        let invite = summary.public.configured;
        let first = self.state.summary.is_none();
        let somebody = summary.contacts.all > 0;
        if !self.moved {
            match self.state.view {
                View::Contacts if profile.state != "ready" => self.state.view = View::Profile,
                View::Contacts if invite && first && !somebody && summary.requests == 0 => {
                    self.state.view = View::Add;
                }
                View::Add if somebody => self.state.view = View::Contacts,
                _ => {}
            }
        }
        self.state.summary = Some(summary);
    }

    /// Have Home make one change, tell the person, and look again.
    async fn change<B: Bus>(&mut self, bus: &mut B, operation: &str, params: Value) -> bool {
        if self.write.is_empty() {
            self.state.told = ONLY_LOOK.into();
            return false;
        }
        let answer = bus.call(call(&self.write, operation, params)).await;
        let (told, changed) = match read::<Done>(answer) {
            Ok(done) => (done.message, true),
            Err(why) => (why, false),
        };
        self.state.told = told;
        let find = self.find().to_string();
        self.load(bus, &find).await;
        changed
    }

    /// Have Home say who the wanted ID belongs to, before a request goes out.
    /// Nothing is sent here. An ID that nobody can be asked by is not wanted
    /// any more, and what Home says about it stays on the screen.
    async fn look<B: Bus>(&mut self, bus: &mut B) {
        self.state.who.clear();
        let summary = self.state.summary.as_ref();
        // Nobody is added before Home has answered and there is a Profile.
        if summary.is_none_or(|summary| summary.id.is_empty()) {
            return;
        }
        let Some(id) = self.state.wanted.take() else {
            return;
        };
        if self.write.is_empty() {
            self.state.told = ONLY_LOOK.into();
            return;
        }
        let answer = bus
            .call(call(&self.write, "look", json!({ "id": id })))
            .await;
        match read::<Done>(answer) {
            Ok(done) if done.new => {
                self.state.who = done.message;
                self.state.wanted = Some(id);
            }
            Ok(done) => self.state.told = done.message,
            Err(why) => {
                // Home may still know. The person can go on or choose another.
                if why == SILENT {
                    self.state.wanted = Some(id);
                }
                self.state.told = why;
            }
        }
    }

    fn go(&mut self, view: View) {
        self.moved = true;
        self.state.view = view;
        self.state.page = 0;
        self.state.told.clear();
    }

    async fn pressed<B: Bus>(&mut self, bus: &mut B, action: &str) {
        let (what, which) = action.split_once('.').unwrap_or((action, ""));
        match (what, which) {
            ("again", _) => self.open(bus).await,
            ("view", "contacts") => {
                self.state.wanted = None;
                self.go(View::Contacts);
            }
            ("view", "add") => {
                self.go(View::Add);
                self.look(bus).await;
            }
            ("view", "profile") => self.go(View::Profile),
            ("view", "public") => self.go(View::Public),
            ("more", _) => self.state.page += 1,
            ("find", _) => {
                self.go(View::Contacts);
                self.load(bus, "").await;
            }
            ("person", key) => self.go(View::Contact(key.into())),
            ("name", _) => {
                let profile = self
                    .state
                    .summary
                    .as_ref()
                    .and_then(|it| it.profile.as_ref());
                let name = profile.map(|profile| profile.suggested.clone());
                self.rename(bus, &name.unwrap_or_default()).await;
            }
            ("add", "wanted") => {
                if let Some(id) = self.state.wanted.take() {
                    self.change(bus, "add", json!({ "id": id })).await;
                }
            }
            ("add", _) => self.state.wanted = None,
            ("refresh", _) => {
                self.change(bus, "refresh", json!({})).await;
            }
            ("visible", wanted) => self.request(bus, wanted).await,
            _ => {}
        }
    }

    async fn rename<B: Bus>(&mut self, bus: &mut B, name: &str) {
        self.change(bus, "profile", json!({ "name": name.trim() }))
            .await;
    }

    async fn request<B: Bus>(&mut self, bus: &mut B, wanted: &str) {
        let rows = self
            .state
            .summary
            .iter()
            .flat_map(|summary| &summary.public.rows);
        let id = rows
            .filter(|row| key(&row.id) == wanted)
            .map(|row| row.id.clone())
            .next();
        match id {
            Some(id) => {
                self.change(bus, "request", json!({ "visible": id })).await;
            }
            None => self.state.told = "This person is no longer public.".into(),
        }
    }

    async fn remove<B: Bus>(&mut self, bus: &mut B, wanted: &str) {
        let summary = self.state.summary.as_ref();
        let Some(id) = summary
            .and_then(|it| contact(it, wanted))
            .map(|it| it.id.clone())
        else {
            self.state.told = "This person is no longer in your contacts.".into();
            return;
        };
        if self.change(bus, "remove", json!({ "contact": id })).await {
            let told = std::mem::take(&mut self.state.told);
            self.go(View::Contacts);
            self.state.told = told;
        }
    }

    async fn text<B: Bus>(&mut self, bus: &mut B, action: &str, text: &str) {
        let text = text.trim();
        match action {
            "name" => self.rename(bus, text).await,
            // An invite is a message with the ID in it. Anything else goes to
            // Home as it is, and Home says what is wrong with it.
            "add" => {
                self.state.told.clear();
                self.state.wanted = Some(invited(text).unwrap_or(text).into());
                self.look(bus).await;
            }
            "find" => {
                self.go(View::Contacts);
                self.load(bus, text).await;
            }
            _ => {}
        }
    }
}

impl App for People {
    fn screen(&self) -> Result<Document, String> {
        self.state.screen()
    }

    /// Home answers when its picture is another one than this app shows. After
    /// an answer that said nothing, the app names no picture and Home answers at
    /// once: what the person was told about it must not stay on the screen.
    fn news(&self) -> Option<News> {
        if self.read.is_empty() {
            return None;
        }
        let shown = self.state.summary.as_ref().filter(|_| self.failures == 0);
        let known = json!({ "seen": shown.map(|it| &it.seen), "find": self.find() });
        let after_ms = match self.failures {
            0 => 0,
            failures => PAUSE_MS.min(500 << failures.min(8)),
        };
        let call = call(&self.read, "summary", known);
        Some(News { after_ms, call })
    }

    async fn on_event<B: Bus>(&mut self, event: Event, bus: &mut B) -> Result<(), HostError> {
        match event {
            Event::Opened => self.open(bus).await,
            Event::Message(bytes) => {
                if let Some(id) = wanted(&bytes) {
                    self.go(View::Add);
                    self.state.wanted = Some(id);
                    self.look(bus).await;
                }
            }
            Event::News(answer) => match read::<Summary>(answer) {
                // It was asked for before the person typed another name.
                Ok(summary) if summary.profile.is_some() && summary.find != self.find() => {}
                Ok(summary) => self.take(summary),
                // Home is there. The person may open the app again any moment,
                // and a running app is not told so: it keeps asking soon.
                Err(why) if why == OVER => {
                    self.failures = 1;
                    self.state.told = why;
                }
                Err(_) => {
                    self.failures = self.failures.saturating_add(1);
                    if self.failures == FAILURES {
                        self.state.told = OLD.into();
                    }
                }
            },
            Event::Pressed(action) => self.pressed(bus, &action).await,
            Event::Confirmed(action) => {
                if let Some(wanted) = action.strip_prefix("remove.") {
                    self.remove(bus, wanted).await;
                }
            }
            Event::TextSubmitted { action, text } => self.text(bus, &action, &text).await,
            Event::ToggleChanged { action, on } if action == "public" => {
                self.change(bus, "public", json!({ "enabled": on })).await;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_app!(People, "../../elastos/wit-bus-v2");

#[cfg(test)]
mod tests;
