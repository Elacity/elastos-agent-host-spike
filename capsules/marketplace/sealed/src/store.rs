//! The apps and models of this Home, as Home's service `catalog` tells them.
//! A field that this app does not know is left alone; one it needs and cannot
//! read leaves out that row and nothing else.

use serde_json::Value;

use crate::words::{bytes, cut, outside};

const NAME: usize = 200;
const ABOUT: usize = 2_000;

pub fn text(value: &Value, name: &str, max: usize) -> String {
    cut(
        &outside(value[name].as_str().unwrap_or_default().trim()),
        max,
    )
}

pub fn list(value: &Value, name: &str) -> Vec<String> {
    let rows = value[name].as_array().into_iter().flatten();
    let rows = rows.filter_map(Value::as_str);
    rows.map(|row| cut(&outside(row), 900)).take(64).collect()
}

/// An id that Home gave. It is the key of a row as well.
fn id(value: &Value) -> Option<String> {
    let id = value["id"].as_str()?;
    let ok = !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control);
    ok.then(|| id.into())
}

/// The four shelves of Home's catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    App,
    Viewer,
    Content,
}

/// Another app with a start value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opens {
    pub app: String,
    pub start: Value,
}

/// Who made an app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Maker {
    /// Home checked that it belongs to its own release.
    Home,
    /// Another publisher, by the key that the owner compared.
    Other {
        key: String,
        approved: bool,
    },
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub about: String,
    pub withdrawal_reason: String,
    pub version: String,
    /// The version offered in the catalog and its card in Inbox.
    pub available_version: Option<(String, String)>,
    pub kind: Kind,
    pub picture: Option<String>,
    pub installed: bool,
    pub removable: bool,
    pub opens: Option<Opens>,
    pub waiting_for_service: bool,
    pub maker: Maker,
    pub trust: String,
    pub signed: String,
    /// What this app may ask for, in Home's sentences. None: Home did not say.
    pub asks: Option<Vec<String>>,
    /// A version that asks for more and waits for the owner.
    pub next: Option<(String, Vec<String>)>,
    pub can: Vec<String>,
    pub takes: Vec<String>,
    pub needs: Vec<String>,
    pub viewer: Option<String>,
    pub pays: bool,
    pub protected: bool,
    pub shared_content: bool,
    pub form: String,
    /// What Home says of its maker, when nobody answers there.
    pub note: String,
}

impl App {
    pub fn read(row: &Value) -> Option<Self> {
        let opens = &row["opens"];
        let opens = opens["app"].as_str().map(|app| Opens {
            app: app.into(),
            start: opens["start"].clone(),
        });
        let maker = &row["maker"];
        let next = &row["next"];
        let maker = match maker["key"].as_str() {
            Some(key) => Maker::Other {
                key: outside(key),
                approved: maker["approved"] == true,
            },
            None if maker["home"] == true => Maker::Home,
            None => Maker::Unknown,
        };
        let service_step = match row["service_state"].as_str() {
            Some("service_waiting") => Some("Review the service in Inbox."),
            Some("service_missing") => Some("Install the missing service in Marketplace."),
            Some("service_withdrawn") => Some("Service withdrawn. Wait for a new version."),
            Some("service_not_running") => Some("Wait for the service to start. Then refresh."),
            _ => None,
        };
        Some(Self {
            id: id(row)?,
            name: Some(text(row, "name", NAME)).filter(|name| !name.is_empty())?,
            about: service_step.map_or_else(|| text(row, "about", ABOUT), str::to_owned),
            withdrawal_reason: text(row, "withdrawal_reason", ABOUT),
            version: text(row, "version", 64),
            available_version: row["available_version"]
                .as_str()
                .zip(row["notification_id"].as_str())
                .map(|(version, card)| (outside(version), card.to_owned())),
            kind: match row["kind"].as_str()? {
                "viewer" => Kind::Viewer,
                "content" => Kind::Content,
                _ => Kind::App,
            },
            picture: row["picture"].as_str().map(str::to_owned),
            installed: row["installed"] == true,
            removable: row["removable"] == true,
            opens: opens.filter(|_| service_step.is_none()),
            waiting_for_service: service_step.is_some(),
            maker,
            trust: text(row, "trust", 64),
            signed: text(row, "signed", 64),
            asks: row["asks"].is_array().then(|| list(row, "asks")),
            next: next["version"]
                .as_str()
                .map(|version| (outside(version), list(next, "asks"))),
            can: list(row, "can"),
            takes: list(row, "takes"),
            needs: list(row, "needs"),
            viewer: Some(text(row, "viewer", NAME)).filter(|viewer| !viewer.is_empty()),
            pays: row["pays"] == true,
            protected: row["protected"] == true,
            shared_content: row["shared_content"] == true,
            form: text(row, "type", 64),
            note: text(row, "note", 500),
        })
    }

    pub fn withdrawn(&self) -> bool {
        self.trust == "revoked"
    }

    /// The line under the name.
    pub fn line(&self) -> String {
        match &self.maker {
            _ if self.withdrawn() => "Withdrawn by its publisher".into(),
            Maker::Home => "Verified publisher".into(),
            Maker::Other {
                key,
                approved: true,
            } => format!("Publisher you approved · {key}"),
            Maker::Other { key, .. } => format!("Publisher no longer approved · {key}"),
            Maker::Unknown => "Publisher verification unavailable".into(),
        }
    }

    /// Another publisher's app that does not open until the owner approves its
    /// publisher again.
    pub fn needs_publisher(&self) -> bool {
        let refused = matches!(
            self.maker,
            Maker::Other {
                approved: false,
                ..
            }
        );
        refused && self.removable && !self.withdrawn()
    }

    pub fn has(&self, search: &str) -> bool {
        let kind = match self.kind {
            Kind::App => "app apps",
            Kind::Viewer => "viewer viewers",
            Kind::Content => "content",
        };
        let own = |is: bool, word: &'static str| if is { word } else { "" };
        found(
            search,
            &[
                &self.name,
                &self.about,
                &self.withdrawal_reason,
                &self.line(),
                kind,
                own(self.installed, "installed"),
                own(self.pays, "wallet supports payments"),
                own(self.protected, "ddrm uses protected content"),
            ],
        )
    }
}

/// `search` is in lower case.
pub fn found(search: &str, words: &[&str]) -> bool {
    search.is_empty() || words.join(" ").to_lowercase().contains(search)
}

/// An app that somebody published and this Home found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    pub name: String,
    pub about: String,
    pub version: String,
    pub key: String,
    pub approved: bool,
    pub asks: Vec<String>,
    pub state: OfferState,
    pub service: bool,
    /// Library shows what is in it. It has no window.
    pub webspace: bool,
    pub paid: bool,
    pub screenshots: Vec<String>,
    /// Its copies have numbers, and a test register keeps them instead of a
    /// chain.
    pub numbered: bool,
    pub needs: Vec<Need>,
    /// Why it does not run on this computer.
    pub cannot: String,
    /// What it costs, in Home's words. None: Home named no price.
    pub price: Option<String>,
    pub picture: Option<String>,
}

/// A service that an offered app uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub word: String,
    pub key: String,
    pub here: bool,
    /// Somebody offers it, so Home can bring it with the app.
    pub offered: bool,
    /// Why the one on offer does not run on this computer.
    pub cannot: String,
}

impl Need {
    fn read(row: &Value) -> Option<Self> {
        Some(Self {
            word: Some(text(row, "word", 100)).filter(|word| !word.is_empty())?,
            key: text(row, "key", 128),
            here: row["here"] == true,
            offered: row["offered"] == true,
            cannot: text(row, "incompatible", 500),
        })
    }

    pub fn says(&self) -> String {
        let how = match (self.here, self.offered) {
            (true, _) => "It is on this Home.",
            _ if !self.cannot.is_empty() => &self.cannot,
            (_, true) => "Home gets it with this app, and asks you in Inbox if you want to use it.",
            _ => "Nobody offers it now, so this app cannot be installed yet.",
        };
        format!(
            "{}, from the publisher with the key {}. {how}",
            self.word, self.key
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferState {
    New,
    Waiting,
    Update,
    Here,
}

impl Offer {
    pub fn read(row: &Value) -> Option<Self> {
        let maker = &row["maker"];
        Some(Self {
            id: id(row)?,
            name: Some(text(row, "name", NAME)).filter(|name| !name.is_empty())?,
            about: text(row, "about", ABOUT),
            version: text(row, "version", 64),
            key: text(maker, "key", 128),
            approved: maker["approved"] == true,
            asks: list(row, "asks"),
            service: row["service"] == true,
            webspace: row["webspace"] == true,
            paid: row["paid"] == true,
            screenshots: list(row, "screenshots")
                .into_iter()
                .filter(|id| id.starts_with("catalog/screenshot/"))
                .take(3)
                .collect(),
            numbered: row["numbered"] == true,
            needs: rows(row, "needs", Need::read).0,
            cannot: text(row, "incompatible", 500),
            state: match row["state"].as_str()? {
                "waiting" => OfferState::Waiting,
                "update" => OfferState::Update,
                "installed" => OfferState::Here,
                _ => OfferState::New,
            },
            price: Some(text(row, "price", 64)).filter(|price| !price.is_empty()),
            picture: row["picture"].as_str().map(str::to_owned),
        })
    }

    /// Whether Home can bring every service that it uses.
    pub fn brings(&self) -> bool {
        self.needs.iter().all(|need| need.here || need.offered)
    }

    /// Why it cannot be on this computer: its own reason, or that of a service
    /// that it needs.
    pub fn stops(&self) -> Option<&str> {
        let needs = self.needs.iter().filter(|need| !need.here && !need.offered);
        let reasons = std::iter::once(&self.cannot).chain(needs.map(|need| &need.cannot));
        reasons.map(String::as_str).find(|why| !why.is_empty())
    }

    /// Whether this Home could install it, if the owner says yes.
    pub fn can_come(&self) -> bool {
        self.brings() && self.stops().is_none()
    }

    /// Home handles a pending installation in Inbox.
    pub fn verb(&self) -> Option<&'static str> {
        if self.stops().is_some() {
            return None;
        }
        match self.state {
            OfferState::New => Some("Install"),
            OfferState::Update => Some("Update"),
            OfferState::Waiting | OfferState::Here => None,
        }
    }

    /// A paid update can be the first version that needs a pass.
    pub fn sells(&self) -> bool {
        self.paid && matches!(self.state, OfferState::New | OfferState::Update)
    }

    /// Distinguish versions before the person chooses Install or Update.
    pub fn line(&self, offers: &[Offer]) -> String {
        let same_name =
            |other: &Offer| other.id != self.id && other.name.eq_ignore_ascii_case(&self.name);
        let about = self.stops().unwrap_or(&self.about);
        if !self.version.is_empty()
            && (self.state == OfferState::Update || offers.iter().any(same_name))
        {
            cut(&format!("Version {} · {about}", self.version), 300)
        } else {
            cut(about, 300)
        }
    }

    pub fn has(&self, search: &str) -> bool {
        found(search, &[&self.name, &self.about, &self.key, &self.version])
    }
}

/// A service of another publisher that is on this Home. It has no window, so
/// this app is where its owner sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub id: String,
    pub word: String,
    pub version: String,
    pub key: String,
    pub about: String,
    state: String,
    note: String,
    update: String,
    pub can: Vec<String>,
    pub saved: Option<u64>,
    pub used_by: Vec<String>,
}

impl Service {
    pub fn read(row: &Value) -> Option<Self> {
        Some(Self {
            id: id(row)?,
            word: Some(text(row, "word", 100)).filter(|word| !word.is_empty())?,
            version: text(row, "version", 64),
            key: text(row, "key", 128),
            about: text(row, "about", ABOUT),
            state: text(row, "state", 32),
            note: text(row, "note", 500),
            update: text(row, "update", 64),
            can: list(row, "can"),
            saved: row["saved"].as_u64(),
            used_by: list(row, "used_by"),
        })
    }

    pub fn says(&self) -> String {
        let runs = match self.state.as_str() {
            "waiting" => return "It waits for your yes in Inbox.".into(),
            "withdrawn" => {
                return "Its publisher withdrew it. Home does not run it any more.".into()
            }
            "running" => "It runs.".into(),
            _ if self.note.is_empty() => "It does not run now. Home starts it again soon.".into(),
            _ => format!("It does not run now. {}", self.note),
        };
        match self.update.is_empty() {
            true => runs,
            false => format!(
                "{runs} Version {} waits for your yes in Inbox.",
                self.update
            ),
        }
    }

    pub fn has(&self, search: &str) -> bool {
        found(search, &[&self.word, &self.about, "service"])
    }
}

/// A WebSpace of somebody else that is a guest on this Home. Library shows what
/// is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Webspace {
    pub id: String,
    pub title: String,
    pub version: String,
    pub key: String,
    pub about: String,
    pub state: String,
    pub says: Vec<String>,
}

impl Webspace {
    pub fn read(row: &Value) -> Option<Self> {
        Some(Self {
            id: id(row)?,
            title: Some(text(row, "title", NAME)).filter(|title| !title.is_empty())?,
            version: text(row, "version", 64),
            key: text(row, "key", 128),
            about: text(row, "about", ABOUT),
            state: text(row, "state", 500),
            says: list(row, "says"),
        })
    }

    pub fn has(&self, search: &str) -> bool {
        found(search, &[&self.title, &self.about, "webspace"])
    }
}

/// What Home does with a model now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Work {
    pub state: String,
    pub done: u64,
    pub of: u64,
    pub stopping: bool,
    pub finishing: bool,
    pub failed: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runtime {
    pub here: bool,
    pub kept: bool,
    pub ready: bool,
    pub why: Option<String>,
    pub offer: Option<String>,
    pub work: Option<Work>,
}

/// Where a model stands, as one word for the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Absent,
    Space,
    Getting,
    Checking,
    Stopping,
    Settling,
    Finishing,
    Ready,
    NoService,
    Failed,
    Cancelled,
    Expired,
    Removed,
}

impl Runtime {
    pub fn read(value: &Value) -> Option<Self> {
        let is = |of: &Value, name: &str| of[name].as_bool();
        let work = &value["work"];
        let work = match work.is_object() {
            false => None,
            true => Some(Work {
                state: work["state"].as_str()?.into(),
                done: work["done"].as_u64()?,
                of: work["of"].as_u64()?,
                stopping: is(work, "stopping")?,
                finishing: is(work, "finishing")?,
                failed: work["failed"].as_str().map(str::to_owned),
            }),
        };
        let runtime = Self {
            here: is(value, "here")?,
            kept: is(value, "kept")?,
            ready: is(value, "ready")?,
            why: value["why"].as_str().map(str::to_owned),
            offer: value["offer"].as_str().map(str::to_owned),
            work,
        };
        let whole = runtime
            .work
            .as_ref()
            .is_none_or(|work| work.done <= work.of);
        (whole && (!runtime.ready || runtime.here && runtime.offer.is_some())).then_some(runtime)
    }

    /// Work that goes on: its bytes move, or Home waits for something.
    pub fn at_work(&self) -> bool {
        let states = [
            "capacity_pending",
            "reserved",
            "preparing",
            "verifying",
            "admission_pending",
            "uncertain",
        ];
        let work = self.work.as_ref();
        work.is_some_and(|work| states.contains(&work.state.as_str()))
    }

    /// The screen has something to look at again soon.
    pub fn moves(&self) -> bool {
        self.at_work() || self.work.is_some() && self.here && !self.ready
    }

    fn finishing(&self) -> bool {
        let work = self.work.as_ref();
        self.here
            && self.why.is_none()
            && work.is_some_and(|work| work.finishing && work.failed.is_none())
    }

    /// `late`: finishing has taken so long that a person may try again.
    pub fn phase(&self, late: bool) -> Phase {
        if self.ready {
            return Phase::Ready;
        }
        if self.here {
            let finishing = self.finishing() && !late;
            return if finishing {
                Phase::Finishing
            } else {
                Phase::NoService
            };
        }
        let Some(work) = &self.work else {
            return Phase::Absent;
        };
        match work.state.as_str() {
            _ if self.at_work() && work.stopping => Phase::Stopping,
            "capacity_pending" => Phase::Space,
            "uncertain" => Phase::Settling,
            "verifying" => Phase::Checking,
            _ if self.at_work() => Phase::Getting,
            "reclaimed" => Phase::Removed,
            "cancelled" => Phase::Cancelled,
            "expired" => Phase::Expired,
            _ => Phase::Failed,
        }
    }

    /// Where it stands, in a sentence.
    pub fn says(&self, late: bool) -> String {
        let work = self.work.as_ref();
        let failed = work.and_then(|work| work.failed.as_deref());
        let left = work.map_or(0, |work| work.of - work.done);
        match self.phase(late) {
            Phase::Absent => "Not on this Home yet".into(),
            Phase::Space if failed == Some("cache_budget_unavailable") => "Waiting for room in the local cache budget. Remove an unneeded model or increase the budget and it continues.".into(),
            Phase::Space => format!("Waiting for free space. This model needs {} on this Home, plus 2 GB kept free. Free some space and it continues.", bytes(left)),
            Phase::Getting => "Getting the model…".into(),
            Phase::Checking => "Checking model files…".into(),
            Phase::Stopping => "Stopping…".into(),
            Phase::Settling if failed == Some("storage_service_unavailable") => "The storage service is unavailable. Waiting for the work to settle.".into(),
            Phase::Settling => "Waiting for the work to settle…".into(),
            Phase::Finishing => "Finishing setup…".into(),
            Phase::Ready => "Available on this Home".into(),
            Phase::NoService => match (self.why.as_deref(), failed) {
                (Some(why), _) => no_service(why).into(),
                (None, Some(class)) => failure(class).into(),
                (None, None) => "On this Home. The model service is not available.".into(),
            },
            Phase::Failed => failure(failed.unwrap_or_default()).into(),
            Phase::Cancelled | Phase::Expired if failed.is_some() => failure(failed.unwrap_or_default()).into(),
            Phase::Cancelled => "Stopped before finishing".into(),
            Phase::Expired => "Not finished in time".into(),
            Phase::Removed => "Removed from this Home".into(),
        }
    }
}

fn no_service(why: &str) -> &'static str {
    match why {
        "unsupported_host" => "The computer that runs Home cannot run local AI.",
        "source_engine_required" => "This Home needs its local model engine. Install the engine through its setup, then try again.",
        "catalog_updated" => "The model list was updated. Press Use to keep using this model.",
        why => failure(why),
    }
}

fn failure(class: &str) -> &'static str {
    match class {
        "authorization_unavailable" => "This stopped. Open the model again to check access.",
        "policy_unavailable" => "This stopped. The rules for models are not available.",
        "capacity_unavailable" => "Not enough free disk space for this model. Free some space, then try again.",
        "download_interrupted" => "The download stopped before it finished. Try again.",
        "storage_service_unavailable" => "The storage service is unavailable. Try again when it is running.",
        "cache_budget_unavailable" => "This model does not fit the local cache budget. Remove an unneeded model, choose a smaller model, or increase the budget, then try again.",
        "memory_budget_unavailable" => "This model exceeds the local model memory budget. Choose a smaller model or increase the budget, then try again.",
        "model_memory_insufficient" => "The computer that runs Home has less memory than this model requires. Choose a smaller model.",
        "model_memory_observation_unavailable" => "This Home could not check the memory of the computer that runs it. Ask an admin of this Home to check the memory limits, then try again.",
        "request_expired" => "This request is no longer valid. Check the clock of this device and of the computer that runs Home, then try again.",
        "content_unavailable" => "This did not work. The model could not be read.",
        "local_storage_unavailable" => "This did not work. The model could not be written to this Home.",
        "verification_failed" => "This did not work. The model is not what its publisher signed.",
        "activation_unavailable" => "Local AI could not start. The model stays on this Home. Try again.",
        _ => "This did not work. Try again.",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub about: String,
    pub version: String,
    pub size: u64,
    pub fits: String,
    /// This computer keeps a model from starting, until its admin allows it.
    pub blocked: bool,
    pub maker: String,
    pub runtime: Runtime,
}

pub const MODEL_BLOCKED: &str = "This Linux keeps a model from starting until an admin of this computer allows it once. The install guide shows how: github.com/elastos/elastos-runtime/blob/HEAD/docs/INSTALL.md#models-on-linux";

impl Model {
    pub fn read(row: &Value) -> Option<Self> {
        let size = row["size"].as_u64().filter(|size| *size > 0)?;
        Some(Self {
            id: id(row)?,
            name: Some(text(row, "name", NAME)).filter(|name| !name.is_empty())?,
            about: text(row, "about", ABOUT),
            version: text(row, "version", 64),
            size,
            fits: text(row, "fits", 32),
            blocked: row["blocked"] == true,
            maker: text(&row["maker"], "key", 128),
            runtime: Runtime::read(&row["runtime"])?,
        })
    }

    pub fn line(&self) -> String {
        let fits = match self.fits.as_str() {
            "fits" if self.blocked => "Does not start on this Home yet",
            "fits" => "Fits this Home",
            "insufficient" => "Needs more memory",
            _ => "Memory not checked",
        };
        format!("{} · {fits}", bytes(self.size))
    }

    pub fn memory(&self) -> &'static str {
        match self.fits.as_str() {
            "fits" => "Fits the memory of the computer that runs Home. It needs some free memory to reply.",
            "insufficient" => "Needs more memory than the computer that runs Home has. Choose a smaller model.",
            _ => "The memory of the computer that runs Home could not be checked. Ask an admin of this Home to check the memory limits.",
        }
    }

    pub fn has(&self, search: &str) -> bool {
        found(search, &[&self.name, &self.about, &self.line(), "model"])
    }
}

/// A model of another Home that this one may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shared {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub ends_at: u64,
    pub facts: Vec<(String, String)>,
}

impl Shared {
    pub fn read(row: &Value) -> Option<Self> {
        let facts = row["facts"].as_array().into_iter().flatten();
        let facts = facts.map(|fact| (text(fact, "term", 100), text(fact, "value", 800)));
        // The id of an offer can be longer than a key of a row may be, so the
        // row has its place in the list as its key.
        Some(Self {
            id: row["id"]
                .as_str()
                .filter(|id| id.starts_with("remote:"))?
                .into(),
            name: Some(text(row, "name", NAME)).filter(|name| !name.is_empty())?,
            owner: text(row, "owner", NAME),
            ends_at: row["ends_at"].as_u64()?,
            facts: facts.take(16).collect(),
        })
    }

    pub fn has(&self, search: &str) -> bool {
        found(search, &[&self.name, &self.owner, "model shared"])
    }
}

/// Reads each row of a list, and counts the ones it could not read.
pub fn rows<T>(answer: &Value, name: &str, read: impl Fn(&Value) -> Option<T>) -> (Vec<T>, usize) {
    let rows = answer[name].as_array().into_iter().flatten();
    let all: Vec<_> = rows.map(read).collect();
    let count = all.len();
    let read: Vec<_> = all.into_iter().flatten().collect();
    let left = count - read.len();
    (read, left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn work(state: &str) -> Value {
        json!({"state": state, "done": 1, "of": 4, "stopping": false, "finishing": false})
    }

    #[test]
    fn a_row_that_cannot_be_read_leaves_out_itself_alone() {
        let answer = json!({"apps": [
            {"id": "library", "name": "Library", "kind": "app", "installed": true, "new_field": 1},
            {"id": "", "name": "No id", "kind": "app"},
            {"id": "x", "name": " ", "kind": "app"},
            "nothing",
        ]});
        let (apps, left) = rows(&answer, "apps", App::read);
        assert_eq!((apps.len(), left), (1, 3));
        assert!(apps[0].opens.is_none() && apps[0].maker == Maker::Unknown);
    }

    #[test]
    fn each_state_of_a_model_has_its_words() {
        let read = |value: Value| Runtime::read(&value).unwrap();
        let state =
            |work: Value| read(json!({"here": false, "kept": false, "ready": false, "work": work}));
        assert_eq!(state(Value::Null).phase(false), Phase::Absent);
        for (name, phase) in [
            ("capacity_pending", Phase::Space),
            ("reserved", Phase::Getting),
            ("preparing", Phase::Getting),
            ("admission_pending", Phase::Getting),
            ("verifying", Phase::Checking),
            ("uncertain", Phase::Settling),
            ("failed", Phase::Failed),
            ("cancelled", Phase::Cancelled),
            ("expired", Phase::Expired),
            ("reclaimed", Phase::Removed),
            ("a state of tomorrow", Phase::Failed),
        ] {
            let runtime = state(work(name));
            assert_eq!(runtime.phase(false), phase, "{name}");
            assert!(!runtime.says(false).is_empty());
        }
        let mut stopping = work("preparing");
        stopping["stopping"] = json!(true);
        assert_eq!(state(stopping).phase(false), Phase::Stopping);

        let here = |ready: bool, why: Value, finishing: bool| {
            let mut work = work("admitted");
            work["finishing"] = json!(finishing);
            read(
                json!({"here": true, "kept": true, "ready": ready, "why": why, "offer": "model:1", "work": work}),
            )
        };
        assert_eq!(here(true, Value::Null, false).phase(false), Phase::Ready);
        assert_eq!(
            here(false, Value::Null, true).phase(false),
            Phase::Finishing
        );
        assert_eq!(here(false, Value::Null, true).phase(true), Phase::NoService);
        let updated = here(false, json!("catalog_updated"), true);
        assert_eq!(updated.phase(false), Phase::NoService);
        assert!(updated.says(false).contains("Press Use"));
    }

    #[test]
    fn a_state_that_contradicts_itself_is_no_state() {
        for wrong in [
            json!({"here": false, "kept": false, "ready": true, "offer": "model:1"}),
            json!({"here": true, "kept": false, "ready": true}),
            json!({"here": true, "kept": false}),
            json!({"here": false, "kept": false, "ready": false,
                "work": {"state": "preparing", "done": 5, "of": 4, "stopping": false, "finishing": false}}),
        ] {
            assert_eq!(Runtime::read(&wrong), None, "{wrong}");
        }
    }
}
