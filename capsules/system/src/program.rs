//! Joins [`System`] to Home: brings it what the person did, makes the calls it
//! names, one at a time, and hands back the answers.
//!
//! The calls wait in a line. Between two of them the screen is shown anew and
//! the person's next step is heard, so a slow answer keeps nobody waiting.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use elastos_capsule_os::v3::{self, App, Event, Home, Refused, Row, Screen, Service, Why};
use serde_json::{json, Value};

use crate::app::{Call, Step, System, Then};
use crate::data::{self, Answer, No};

const SYSTEM: &str = "localhost://system/home";
const OFFERS: &str = "localhost://services/offers";
const SETTINGS: &str = "elastos://home/settings";
/// As Home takes it: a picture under 5 MB, in parts that fit one call.
const MOST_PICTURE: u64 = 5 * 1024 * 1024;
const PICTURE_PART: usize = 160 * 1024;

pub struct Program {
    system: RefCell<System>,
    /// The calls to make, each with the press of the person behind it.
    line: RefCell<VecDeque<(Step, Option<u64>)>>,
    grants: BTreeMap<(&'static str, &'static str), String>,
    has_seed: bool,
    draw_views: bool,
    /// Home does not let this run hear of changes. It is not asked again.
    unheard: bool,
    /// How long the app runs, and when something last happened here: a word of
    /// the person or an answer. In milliseconds since its start, so nobody can
    /// put this clock back.
    now: u64,
    quiet_since: u64,
}

impl Default for Program {
    fn default() -> Self {
        let mut system = System::new("");
        let first = system.start().into_iter().map(|step| (step, None));
        Self {
            line: RefCell::new(first.collect()),
            system: RefCell::new(system),
            grants: BTreeMap::new(),
            has_seed: false,
            draw_views: false,
            unheard: false,
            now: 0,
            quiet_since: 0,
        }
    }
}

impl App for Program {
    fn screen(&self, _window: u32, page: &mut Screen) {
        page.title("System");
        for element in self.system.borrow().screen() {
            let put = page.put(&element.id, element.body);
            (put.parent, put.shown_on) = (element.parent, element.shown_on);
        }
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> v3::Answer<()> {
        self.set_seed(home);
        let system = self.system.get_mut();
        let changing = system.view_changes > 0;
        let waiting = system.views.busy && !system.view_known;
        let steps = match &event {
            Event::Started(start) => system.opened_with(start),
            Event::GrantEnded(ended) => {
                self.grants.retain(|_, held| held != ended);
                Vec::new()
            }
            Event::Did(did) => system.happened(&did.what),
        };
        self.happens(home);
        // A timed wake can call beat before the first draw after an event.
        // Yield once for the waiting screen, even with other calls in line.
        self.draw_views |= !changing
            && steps.iter().any(|step| match step.then {
                Then::ViewSet => true,
                Then::Views => !waiting,
                _ => false,
            });
        self.soon(steps, event.press());
        Ok(())
    }

    fn rows(&self, _window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        let (rows, steps) = self.system.borrow_mut().rows(list, first, count);
        self.wait_for(steps, None);
        rows
    }

    fn is_live(&self) -> bool {
        !self.line.borrow().is_empty()
    }

    fn wakes_in(&self) -> Option<u64> {
        let every = self.system.borrow().wakes_in()?;
        Some(every.saturating_sub(self.now.saturating_sub(self.quiet_since)))
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> v3::Answer<()> {
        if std::mem::take(&mut self.draw_views) {
            return Ok(());
        }
        self.set_seed(home);
        self.now = home.now();
        // Home also wakes the app for rows of a list. That is no time to look.
        if self.line.get_mut().is_empty() && self.wakes_in() == Some(0) {
            self.quiet_since = self.now;
            let looks = self.system.get_mut().wakes();
            self.wait_for(looks, None);
        }
        let Some((step, press)) = self.line.get_mut().pop_front() else {
            return Ok(());
        };
        // Home tells of a change only an app that may read its settings now.
        if !self.unheard {
            self.unheard = self.right(home, SETTINGS, "read").await.is_err();
        }
        let answer = self.make(step.call, press, home).await;
        self.happens(home);
        let more = self.system.get_mut().answered(&step.then, answer);
        self.wait_for(more, None);
        Ok(())
    }
}

impl Program {
    fn set_seed(&mut self, home: &impl Home) {
        if !std::mem::replace(&mut self.has_seed, true) {
            let seed: String = home
                .random(8)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            self.system.get_mut().set_seed(seed);
        }
    }

    /// Puts calls into the line. A look that already waits there is not made
    /// twice, and a press goes first: it is good for a few seconds only.
    fn wait_for(&self, steps: Vec<Step>, press: Option<u64>) {
        let mut line = self.line.borrow_mut();
        for step in steps {
            let look = matches!(
                step.call,
                Call::System { change: false, .. } | Call::Sharing { change: false, .. }
            );
            if look && line.iter().any(|(waits, _)| *waits == step) {
                continue;
            }
            match step.call {
                Call::OpenApp { .. } => line.push_front((step, press)),
                _ => line.push_back((step, press)),
            }
        }
    }

    fn happens(&mut self, home: &impl Home) {
        self.now = home.now();
        self.quiet_since = self.now;
    }

    /// What a person just did does not wait for a pause that the app makes.
    fn soon(&self, steps: Vec<Step>, press: Option<u64>) {
        let pauses = |step: &Step| matches!(step.call, Call::Wait(_));
        let mut line = self.line.borrow_mut();
        let at = line.iter().position(|(step, _)| pauses(step));
        let at = at.unwrap_or(line.len());
        let later = line.split_off(at);
        drop(line);
        self.wait_for(steps, press);
        self.line.borrow_mut().extend(later);
    }

    async fn make<H: Home>(&mut self, call: Call, press: Option<u64>, home: &H) -> Answer {
        let nothing = |answer: v3::Answer| answer.map(|()| json!({})).map_err(no);
        match call {
            Call::System { change, params } => {
                let operation = if change { "change" } else { "look" };
                self.ask(home, SYSTEM, operation, &params).await
            }
            Call::Sharing { change, params } => {
                let operation = if change { "change" } else { "list" };
                self.ask(home, OFFERS, operation, &params).await
            }
            Call::Settings { operation, params } => {
                self.right(home, SETTINGS, "write").await?;
                let params = params.to_string();
                let answer = home.ask(Service::Settings, operation, &params).await;
                let answer = answer.map_err(no)?;
                serde_json::from_str(&answer).map_err(|_| No::odd())
            }
            Call::Picture { grant, kind, size } => self.picture(home, &grant, &kind, size).await,
            Call::OpenApp { app, start } => {
                nothing(home.open_app(press, app, &start.to_string()).await)
            }
            Call::Rows(part) => {
                let put = home.put_rows(0, &part.id, part.version, part.first, part.rows);
                match put.await {
                    // The list left the screen in the meantime.
                    Err(why) if why.why == Why::NotFound => Ok(json!({})),
                    answer => nothing(answer),
                }
            }
            Call::Wait(milliseconds) => {
                home.sleep(milliseconds).await;
                Ok(json!({}))
            }
        }
    }

    /// The right to one of the names of this app, asked for once in a run.
    async fn right<H: Home>(
        &mut self,
        home: &H,
        name: &'static str,
        action: &'static str,
    ) -> Result<String, No> {
        if let Some(held) = self.grants.get(&(name, action)) {
            return Ok(held.clone());
        }
        let why = "show and change how your Home is set up";
        let grant = home.allow(name, action, why).await.map_err(no)?;
        self.grants.insert((name, action), grant.id.clone());
        Ok(grant.id)
    }

    /// A call to Home under one of the names that only this app has.
    async fn ask<H: Home>(
        &mut self,
        home: &H,
        name: &'static str,
        operation: &'static str,
        params: &Value,
    ) -> Answer {
        let action = if operation == "change" {
            "write"
        } else {
            "read"
        };
        let grant = self.right(home, name, action).await?;
        let params = params.to_string().into_bytes();
        let bytes = home.invoke(name, operation, &grant, params).await;
        let bytes = bytes.map_err(|refused| match refused.why {
            Why::Timeout => No::new("timeout", "Home gave no answer in time. Try again."),
            _ => No::new(
                "failed",
                "Home did not answer. Close System and open it again.",
            ),
        })?;
        data::answer(&bytes)
    }

    async fn picture<H: Home>(&mut self, home: &H, grant: &str, kind: &str, size: u64) -> Answer {
        if size == 0 || size > MOST_PICTURE {
            return Err(No::new("picture", "Choose a picture under 5 MB."));
        }
        let (mut from, mut last) = (0, json!({}));
        while from < size {
            let part = home.read_part(grant, from, PICTURE_PART as u32).await;
            let part = part.map_err(no)?;
            if part.is_empty() {
                return Err(No::new("picture", "This picture is shorter than it says."));
            }
            let data = base64(&part);
            let params =
                json!({"picture": {"kind": kind, "total": size, "from": from, "data": data}});
            last = self.ask(home, SYSTEM, "change", &params).await?;
            from += part.len() as u64;
        }
        Ok(last)
    }
}

/// A refusal of Home, in its own words. They are written for a person.
fn no(refused: Refused) -> No {
    let code = match refused.why {
        Why::Denied => "denied",
        Why::NotFound => "not_found",
        Why::Timeout => "timeout",
        _ => "failed",
    };
    No::new(code, refused.said)
}

fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let at = |place: usize| u32::from(three.get(place).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for sign in 0..4 {
            let shown = sign <= three.len();
            let index = (bits >> (18 - 6 * sign)) as usize & 63;
            out.push(if shown { SIGNS[index] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
#[path = "program_tests.rs"]
mod tests;
