//! People: your contacts, your Profile, and whether people can find you.
//!
//! This app holds no contact and no key. It asks Home for what it shows, and
//! Home makes every change, for the person who opened the app. Two buttons are
//! Home's own to do: `open.inbox`, and `open.chat-room.` with a contact.

#[macro_use]
mod words_en;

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
const ONLY_LOOK: &str = say!("people.you_can_look_at_people_here_and_not_change");
const SILENT: &str = say!("people.home_did_not_answer_try_again");
const OLD: &str = say!("people.home_did_not_answer_what_you_see_may_be_old");
/// Whoever opened this app has signed out, perhaps on another device.
const OVER: &str = say!("people.close_people_and_open_it_again");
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

/// The question for the picture of now: the contacts, or whoever is blocked.
fn wish((find, blocked): (&str, bool)) -> Value {
    let mut wish = json!({ "find": find });
    if blocked {
        wish["blocked"] = json!(true);
    }
    wish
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
    // Somebody who exchanged their key has a second part after a `#`.
    let mut parts = digits.splitn(2, '#');
    let plain = |part: &str| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_alphanumeric());
    (parts.all(plain) && id.len() <= 512).then(|| id.into())
}

/// Whom a typed text means: the ID in an invite, or the text itself. An invite
/// is a message with the ID in it. Anything else goes to Home as it is, and Home
/// says what is wrong with it.
fn meant(text: &str) -> &str {
    invited(text).unwrap_or(text)
}

impl People {
    fn asked(&self) -> (String, bool) {
        let summary = self.state.summary.as_ref();
        summary.map(Summary::asked).unwrap_or_default()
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
                    say!("people.home_did_not_let_people_show_your_contacts").into();
                return;
            }
        }
        // A visitor of this Home may look and not change.
        let write = bus.request_grant(EVERYTHING, &["write"], "change your contacts");
        self.write = write.await.map(|grant| grant.id).unwrap_or_default();
        self.load(bus, ("", false)).await;
        self.look(bus).await;
    }

    /// Ask Home for the picture of now.
    async fn load<B: Bus>(&mut self, bus: &mut B, asked: (&str, bool)) {
        let answer = bus.call(call(&self.read, "summary", wish(asked))).await;
        match read::<Summary>(answer) {
            Ok(summary) => self.take(summary),
            Err(why) if self.state.summary.is_none() => self.state.trouble = why,
            Err(why) => self.state.told = why,
        }
    }

    fn take(&mut self, summary: Summary) {
        self.failures = 0;
        self.state.stale = false;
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
                View::Add
                    if somebody && self.state.wanted.is_none() && self.state.typed.is_empty() =>
                {
                    self.state.view = View::Contacts
                }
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
        // Keep the whole paste through confirmation. Only a successful request
        // for that person can clear it before the contacts refresh.
        let uses_invite = operation == "add" && params["id"] == meant(&self.state.typed);
        let answer = bus.call(call(&self.write, operation, params)).await;
        let (told, changed) = match read::<Done>(answer) {
            Ok(done) => (done.message, true),
            Err(why) => (why, false),
        };
        if changed && uses_invite {
            self.state.typed.clear();
        }
        self.state.told = told.clone();
        self.state.stale = false;
        let (find, blocked) = self.asked();
        self.load(bus, (&find, blocked)).await;
        if changed && self.state.told != told && self.state.told != OVER {
            self.state.told = told;
            self.state.stale = true;
        }
        changed
    }

    /// Have Home say who the wanted ID belongs to, before a request goes out.
    /// Nothing is sent here. An ID that nobody can be asked by is not wanted
    /// any more, and what Home says about it stays on the screen. So does a typed
    /// text that Home could not use.
    async fn look<B: Bus>(&mut self, bus: &mut B) {
        self.state.who.clear();
        self.state.person.clear();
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
        let answer = read::<Done>(answer);
        if answer.as_ref().is_ok_and(|done| !done.new) && meant(&self.state.typed) == id {
            self.state.typed.clear();
        }
        match answer {
            Ok(done) if done.new => {
                self.state.who = done.message;
                self.state.person = done.person;
                self.state.wanted = Some(id);
            }
            Ok(done) => self.state.told = done.message,
            Err(why) => {
                // Home may still know. The person can go on or choose another.
                // Behind a number nobody is asked before Home said who it is.
                if why == SILENT && id.starts_with("did:") {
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
        // Opening a card still uses the same contacts until Home answers.
        self.state.stale |= self.state.told == OLD;
        self.state.told.clear();
    }

    /// The list of the contacts, or of whoever is blocked.
    async fn list<B: Bus>(&mut self, bus: &mut B, blocked: bool) {
        self.go(View::Contacts);
        if self.asked().1 != blocked {
            self.load(bus, ("", blocked)).await;
        }
    }

    fn dismiss_invite(&mut self) {
        if self.state.wanted.take().as_deref() == Some(meant(&self.state.typed)) {
            self.state.typed.clear();
        }
    }

    async fn pressed<B: Bus>(&mut self, bus: &mut B, action: &str) {
        let (what, which) = action.split_once('.').unwrap_or((action, ""));
        match (what, which) {
            ("again", _) => self.open(bus).await,
            ("view", "contacts") => {
                self.dismiss_invite();
                self.list(bus, false).await;
            }
            ("view", "blocked") => self.list(bus, true).await,
            ("view", "add") => {
                self.go(View::Add);
                self.look(bus).await;
            }
            ("view", "profile") => self.go(View::Profile),
            ("view", "public") => self.go(View::Public),
            ("more", _) => self.state.page += 1,
            ("find", _) => {
                self.go(View::Contacts);
                self.load(bus, ("", self.asked().1)).await;
            }
            ("person", key) => self.go(View::Contact(key.into())),
            ("unblock", wanted) => self.end(bus, "unblock", wanted).await,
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
                    let mut whom = json!({ "id": id });
                    let person = std::mem::take(&mut self.state.person);
                    if !person.is_empty() {
                        whom["person"] = json!(person);
                    }
                    if !self.change(bus, "add", whom).await && meant(&self.state.typed) != id {
                        self.state.typed = id;
                    }
                }
            }
            ("add", _) => self.dismiss_invite(),
            ("refresh", _) => {
                self.change(bus, "refresh", json!({})).await;
            }
            ("visible", wanted) => self.request(bus, wanted).await,
            _ => {}
        }
    }

    async fn rename<B: Bus>(&mut self, bus: &mut B, name: &str) {
        let params = json!({ "name": name.trim() });
        let kept = self.change(bus, "profile", params).await;
        self.state.name = if kept { "" } else { name }.into();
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
            None => self.state.told = say!("people.this_person_is_no_longer_public").into(),
        }
    }

    /// End a contact, or a block.
    async fn end<B: Bus>(&mut self, bus: &mut B, operation: &str, wanted: &str) {
        let summary = self.state.summary.as_ref();
        let Some(id) = summary
            .and_then(|it| contact(it, wanted))
            .map(|it| it.id.clone())
        else {
            self.state.told = match operation {
                "unblock" => say!("people.this_person_is_not_blocked").into(),
                _ => say!("people.this_person_is_no_longer_in_your_contacts").into(),
            };
            return;
        };
        if self.change(bus, operation, json!({ "contact": id })).await {
            let told = std::mem::take(&mut self.state.told);
            let stale = self.state.stale;
            self.go(View::Contacts);
            self.state.told = told;
            self.state.stale = stale;
        }
    }

    /// The digits of a contact with a new key, as that person read them out.
    async fn confirm<B: Bus>(&mut self, bus: &mut B, wanted: &str, digits: &str) {
        let summary = self.state.summary.as_ref();
        let Some(id) = summary
            .and_then(|it| contact(it, wanted))
            .map(|it| it.id.clone())
        else {
            self.state.told = say!("people.this_person_is_no_longer_in_your_contacts").into();
            return;
        };
        self.change(bus, "confirm", json!({ "contact": id, "digits": digits }))
            .await;
    }

    async fn text<B: Bus>(&mut self, bus: &mut B, action: &str, text: &str) {
        let text = text.trim();
        if let Some(wanted) = action.strip_prefix("digits.") {
            return self.confirm(bus, wanted, text).await;
        }
        match action {
            "name" => self.rename(bus, text).await,
            "add" => {
                self.state.told.clear();
                self.state.typed = text.into();
                self.state.wanted = Some(meant(text).into());
                self.look(bus).await;
            }
            "find" => {
                self.go(View::Contacts);
                self.load(bus, (text, self.asked().1)).await;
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
        let (find, blocked) = self.asked();
        let mut known = wish((&find, blocked));
        known["seen"] = json!(shown.map(|it| &it.seen));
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
                // It was asked for before the person typed another name, or went
                // to the other list.
                Ok(summary) if summary.profile.is_some() && summary.asked() != self.asked() => {}
                Ok(summary) => self.take(summary),
                // Home is there. The person may open the app again any moment,
                // and a running app is not told so: it keeps asking soon.
                Err(why) if why == OVER => {
                    self.failures = 1;
                    self.state.told = why;
                }
                Err(_) => {
                    self.failures = self.failures.saturating_add(1);
                    if self.failures == FAILURES && !self.state.stale {
                        self.state.told = OLD.into();
                    }
                }
            },
            Event::Pressed(action) => self.pressed(bus, &action).await,
            Event::Confirmed(action) => {
                if let Some(wanted) = action.strip_prefix("remove.") {
                    self.end(bus, "remove", wanted).await;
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
elastos_capsule_os::export_app!(
    People,
    "../../elastos/wit/packages/core-0.1",
    "../../elastos/wit/packages/ui-0.2",
    "../../elastos/wit/packages/modules-0.1"
);

#[cfg(test)]
mod tests;
