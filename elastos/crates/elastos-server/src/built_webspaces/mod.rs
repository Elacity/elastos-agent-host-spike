//! WebSpaces that people build.
//!
//! They are on. With `elastos config set webspaces_people_build false` nothing
//! in here runs: Home answers `localhost://WebSpaces/…` as it always did. Home
//! reads the switch when it starts. See `docs/WEBSPACES_PEOPLE_BUILD.md`.
//!
//! - `by_did`: `did://`, what people share with each other.
//! - [`sealed`]: a WebSpace as one signed file.
//! - [`key`]: a member's key, signed by the operator.
//! - [`files`]: what the owner let in, on disk.
//! - [`host`]: the guests that are here now, each with one sealed space.
//! - `offer`: a WebSpace on its way to other people, through Marketplace.
//! - `space`: what one of them holds, and every rule about it.
//! - `program`: the closed process that a guest's program runs in.
//! - `persons`: a member's identity and their own copies.
//! - `provider`: where Library's and apps' requests come in.
//! - [`kit`]: a new project for a maker, and [`walk`]: a stay to look at.

pub(crate) mod by_did;
pub mod files;
pub mod host;
pub mod key;
pub mod kit;
mod moments;
pub mod offer;
pub mod persons;
mod program;
mod provider;
pub mod sealed;
mod space;
#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
pub(crate) mod tests;
pub mod walk;

use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use elastos_runtime::provider::{Provider, ProviderRegistry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The one switch, in `config.toml`.
pub const SWITCH: &str = "webspaces_people_build";
/// Home tells the Runtime of its apps with this that it answers for them.
pub const FOR_APPS: &str = "ELASTOS_BUILT_WEBSPACES";

/// Whether this Home has them: unless its owner turned them off. A file that
/// cannot be read, or a value that is no yes, could be such a no.
pub fn is_on(home: &Path) -> bool {
    // Their programs run in the closed process of the apps, and only there.
    cfg!(unix)
        && crate::config_file::read(home).is_ok_and(|config| match config.get(SWITCH) {
            None => true,
            Some(value) => value.as_bool() == Some(true),
        })
}

/// How long the start of Home waits for the WebSpaces that are let in.
const OPEN_AT_START: std::time::Duration = std::time::Duration::from_secs(5);

/// Set where this process answers for them, and never when they are off.
static ANSWERED: AtomicBool = AtomicBool::new(false);

// The tests of all of Home share one process, and only some have the switch on.
#[cfg(test)]
tokio::task_local! { static ANSWERED_IN_TEST: (); }

/// Whether an app's read below `localhost://WebSpaces` goes on to the place that
/// knows which names people built. It refuses all others as before.
pub(crate) fn takes_reads() -> bool {
    #[cfg(test)]
    if ANSWERED_IN_TEST.try_with(|()| ()).is_ok() {
        return true;
    }
    ANSWERED.load(Ordering::Acquire)
}

/// Who a request is for. Only a place that has checked it says so.
#[derive(Clone, Debug)]
struct Asking {
    person: String,
    /// The running app, when one asks.
    launch: Option<String>,
}

tokio::task_local! { static ASKING: Asking; }

/// Run `work` as a request of this verified person.
pub(crate) async fn asked_by<T>(
    person: Option<&str>,
    launch: Option<&str>,
    work: impl Future<Output = T>,
) -> T {
    match person {
        Some(person) => {
            let asking = Asking {
                person: person.to_string(),
                launch: launch.map(str::to_string),
            };
            ASKING.scope(asking, work).await
        }
        None => work.await,
    }
}

/// A refusal in words for a person. Library shows them as they are.
fn refused(code: &str, words: impl Into<String>) -> Value {
    json!({"status": "error", "code": code, "message": words.into(), "for_person": true})
}

/// The words of such a refusal, and `None` for any other answer.
pub(crate) fn words_for_person(answer: &Value) -> Option<&str> {
    let is_one = answer["status"] == "error" && answer["for_person"] == true;
    answer["message"].as_str().filter(|_| is_one)
}

fn asking() -> Option<Asking> {
    ASKING.try_with(Clone::clone).ok()
}

/// Put the WebSpaces that the owner let in before Home's own, if the owner has
/// turned them on. The result keeps them; dropping it lets go of them.
pub async fn open_in_home(
    home: &Path,
    registry: &ProviderRegistry,
    enclaves: Option<&crate::enclave::HostEnclaves>,
) -> Option<Arc<host::Host>> {
    if !is_on(home) {
        return None;
    }
    let Some(enclaves) = enclaves else {
        tracing::warn!("WebSpaces that people build need sealed spaces, and there are none here");
        return None;
    };
    let persons = Arc::new(persons::HomePersons(home.to_path_buf()));
    let own = registry.get("webspace").await;
    let workers = program::answering_workers(home, false);
    let host = host::Host::new(home, enclaves.manager.clone(), persons, workers, own);
    install(registry, Arc::new(provider::InHome(host.clone()))).await?;
    // Each guest's program needs a process. Home does not wait long for them: the
    // look goes on by itself, and nothing that it has begun is lost.
    let first = tokio::spawn(host.clone().look());
    let _ = tokio::time::timeout(OPEN_AT_START, first).await;
    host::watch(&host);
    Some(host)
}

/// Put `did://` before all of them. It is there with every Home that knows
/// people, whether the owner has WebSpaces that people build or not.
pub(crate) async fn open_by_did(
    registry: &ProviderRegistry,
    shelf: Arc<by_did::Shelf>,
    built: bool,
) {
    let others = registry.get("webspace").await;
    let with_did = by_did::WithDid {
        shelf,
        others,
        built,
    };
    let _ = install(registry, Arc::new(with_did)).await;
}

/// The same in the Runtime of Home's apps, which passes the question on to Home.
#[cfg(unix)]
pub async fn open_for_apps(registry: &ProviderRegistry) {
    if std::env::var(FOR_APPS).as_deref() != Ok("1") || !crate::api::home_door::home_is_elsewhere()
    {
        return;
    }
    let own = registry.get("webspace").await;
    let _ = install(registry, Arc::new(provider::AskHome(own))).await;
}

async fn install(registry: &ProviderRegistry, provider: Arc<dyn Provider>) -> Option<()> {
    match crate::provider_claims::replace_builtin(registry, "webspace", provider).await {
        Ok(()) => {
            #[cfg(not(test))]
            ANSWERED.store(true, Ordering::Release);
            Some(())
        }
        Err(error) => {
            tracing::warn!("WebSpaces that people build are not available: {error}");
            None
        }
    }
}

/// One request of an app, on its way from the Runtime of the apps to Home. The
/// person is not in it: Home knows for whom it opened the app.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppCall {
    op: String,
    path: String,
    #[serde(default)]
    body: serde_json::Map<String, Value>,
}

/// What an app may ask, with the right it needs.
#[cfg(unix)]
const APP_CALLS: [(&str, &str); 7] = [
    ("list", "read"),
    ("stat", "read"),
    ("exists", "read"),
    ("read", "read"),
    ("write", "write"),
    ("mkdir", "write"),
    ("delete", "delete"),
];

#[cfg(unix)]
impl AppCall {
    /// The resource and the action that the person must have allowed. `None` for
    /// a call that no app may make.
    pub(crate) fn right(&self) -> Option<(&str, &'static str)> {
        let (_, action) = APP_CALLS.iter().find(|(op, _)| *op == self.op)?;
        elastos_common::localhost::is_webspace_object(&self.path)
            .then_some((self.path.as_str(), *action))
    }

    pub(crate) fn changes(&self) -> bool {
        self.right().is_some_and(|(_, action)| action != "read")
    }

    /// Home's answer. A name that nobody built is none of its business.
    pub(crate) async fn answer(&self, registry: &ProviderRegistry, person: &str) -> Value {
        if !takes_reads() {
            return provider::not_built();
        }
        let request = json!({"op": provider::ONLY_BUILT, "call": self});
        let answer = asked_by(Some(person), None, registry.send_raw("webspace", &request));
        match answer.await {
            Ok(answer) if answer.to_string().len() > provider::MOST_FOR_AN_APP => refused(
                "invalid",
                say!("server.this_is_too_large_for_an_app_open_it_in"),
            ),
            Ok(answer) => answer,
            Err(error) => {
                tracing::warn!("an app's request for a WebSpace failed: {error}");
                refused(
                    "unavailable",
                    say!("server.home_could_not_open_this_webspace"),
                )
            }
        }
    }
}
