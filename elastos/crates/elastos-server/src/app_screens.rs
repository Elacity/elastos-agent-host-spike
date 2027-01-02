//! What the Runtime does for the larger screen of an app, `elastos:ui@0.3`:
//! files that wait for a moment, and the way to Home's own services.
//!
//! The Runtime answers for no service itself. Each question goes to the
//! process that owns the Home, by the closed list in `api/home_door.rs`, and is
//! checked there against what Home recorded when it opened the app.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use elastos_compute::providers::screen::words::{
    FileRef, NewFile, Refused, Service, Why, MAX_PART, MAX_START,
};
use elastos_compute::providers::screen::{
    Answered, Destination, Later, Question, Said, ScreenHome, Spool, Who,
};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::runtime::Runtime;

/// A file on its way in or out of an app, on the disk and unreadable there.
/// The key is new for each file and stays in memory. The file has no name, so
/// it is gone with this value, and also when Home ends without a goodbye.
pub(crate) struct SealedFile {
    file: std::fs::File,
    cipher: Aes256Gcm,
    /// Where each part begins in the file it holds, and where it lies.
    parts: Vec<Part>,
    length: u64,
    end: u64,
}

struct Part {
    from: u64,
    length: usize,
    at: u64,
}

/// The folders that every person's Library has, by the names Library shows.
pub(crate) const FIRST_FOLDERS: [&str; 6] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Music",
    "Pictures",
    "Videos",
];

const TAG: usize = 16;

fn broken(error: impl std::fmt::Display) -> Refused {
    tracing::warn!(%error, "a file of an app could not be kept for a moment");
    Refused::unavailable(say!("server.home_could_not_keep_this_file_for_a_moment_is"))
}

impl SealedFile {
    pub(crate) fn new(folder: &Path) -> Answered<Self> {
        std::fs::create_dir_all(folder).map_err(broken)?;
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(&mut *key).map_err(broken)?;
        Ok(Self {
            file: tempfile::tempfile_in(folder).map_err(broken)?,
            cipher: Aes256Gcm::new_from_slice(&*key).map_err(broken)?,
            parts: Vec::new(),
            length: 0,
            end: 0,
        })
    }

    /// Each part has a number of its own under this one key.
    fn nonce(number: usize) -> [u8; 12] {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&(number as u64).to_be_bytes());
        nonce
    }

    fn open_part(&mut self, number: usize) -> Answered<Vec<u8>> {
        let (at, length) = (self.parts[number].at, self.parts[number].length);
        let mut sealed = vec![0; length + TAG];
        self.file.seek(SeekFrom::Start(at)).map_err(broken)?;
        self.file.read_exact(&mut sealed).map_err(broken)?;
        let nonce = Self::nonce(number);
        self.cipher
            .decrypt(Nonce::from_slice(&nonce), sealed.as_slice())
            .map_err(|_| broken("a part of it was changed"))
    }
}

impl Spool for SealedFile {
    fn write(&mut self, from: u64, part: &[u8]) -> Answered {
        if from != self.length || part.is_empty() || part.len() > MAX_PART {
            return Err(Refused::invalid("the parts of a file come in order"));
        }
        let nonce = Self::nonce(self.parts.len());
        let sealed = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), part)
            .map_err(|_| broken("it could not be sealed"))?;
        self.file.seek(SeekFrom::Start(self.end)).map_err(broken)?;
        self.file.write_all(&sealed).map_err(broken)?;
        self.parts.push(Part {
            from,
            length: part.len(),
            at: self.end,
        });
        self.end += sealed.len() as u64;
        self.length += part.len() as u64;
        Ok(())
    }

    fn read(&mut self, from: u64, max: usize) -> Answered<Vec<u8>> {
        let mut found = Vec::new();
        let end = from.saturating_add(max as u64).min(self.length);
        let first = self.parts.partition_point(|part| part.from <= from);
        for number in first.saturating_sub(1)..self.parts.len() {
            let start = self.parts[number].from;
            if start >= end {
                break;
            }
            let part = self.open_part(number)?;
            let skip = from.saturating_sub(start).min(part.len() as u64) as usize;
            let take = (end - start).min(part.len() as u64) as usize;
            found.extend_from_slice(&part[skip..take.max(skip)]);
        }
        Ok(found)
    }
}

/// A file of Library is one sealed object, and an app reads files in parts.
/// Home says at once when it could not read this one, before the app has it.
pub(crate) fn can_be_read_in_parts(size: u64) -> Answered {
    if size <= crate::resource_bridge::WHOLE_OBJECT_RANGED_MAX_BYTES {
        return Ok(());
    }
    Err(Refused::invalid(say!(
        "server.home_can_hand_an_app_files_of_your_library_up"
    )))
}

/// The Runtime as the Home of an app's screen.
pub(crate) struct RuntimeScreens {
    runtime: Weak<Runtime>,
    data_dir: PathBuf,
}

/// The answer of the door, as the app hears it.
fn answered(answer: Value) -> Answered<Value> {
    if answer["status"] == "ok" {
        return Ok(answer.get("data").cloned().unwrap_or_else(|| json!({})));
    }
    let why = match answer["code"].as_str().unwrap_or_default() {
        "denied" | "stopped" => Why::Denied,
        "not_found" => Why::NotFound,
        "invalid" => Why::Invalid,
        "conflict" => Why::Conflict,
        "timeout" => Why::Timeout,
        "busy" | "unavailable" => Why::Unavailable,
        _ => Why::Internal,
    };
    let said = answer["message"].as_str().filter(|said| !said.is_empty());
    Err(Refused::new(why, said.unwrap_or("Home could not do this")))
}

impl RuntimeScreens {
    pub(crate) fn new(runtime: Weak<Runtime>, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self { runtime, data_dir })
    }

    /// Where the process that owns this Home keeps its data.
    fn home_dir(&self) -> PathBuf {
        crate::api::gateway::home_launch_auth_data_dir(&self.data_dir)
    }

    #[cfg(unix)]
    async fn door(&self, who: &Who, call: crate::api::home_door::HomeCall) -> Answered<Value> {
        let runtime = self.runtime.clone();
        let run = who.run.clone();
        let stopped = move || {
            let runtime = runtime.upgrade();
            runtime.is_none_or(|runtime| runtime.activation_is_stopping(&run))
        };
        let home = self.home_dir();
        let answer = crate::api::home_door::ask_home_or_own(&home, &who.run, call, stopped);
        answered(answer.await)
    }

    #[cfg(unix)]
    async fn service(
        &self,
        who: &Who,
        step: crate::api::home_door::ServiceStep,
        (service, operation): (Service, &str),
        params: Value,
        consent: Option<Value>,
    ) -> Answered<Value> {
        let call = crate::api::home_door::ServiceCall {
            step,
            service,
            operation: operation.to_owned(),
            params,
            consent,
            sign_in: who.sign_in.clone(),
        };
        self.door(who, crate::api::home_door::HomeCall::Service(call))
            .await
    }

    /// A model answers for as long as it takes. What it has said goes on to the
    /// app each time Home asks for more. The answer to `ask` ends with the task;
    /// the one that an app follows goes on when nobody looks.
    #[cfg(unix)]
    async fn ask_model(
        &self,
        who: &Who,
        operation: &'static str,
        params: Value,
        said: Said,
    ) -> Answered<Vec<u8>> {
        use crate::api::home_door::ServiceStep;
        let named = (Service::Assistant, operation);
        let begun = self
            .service(who, ServiceStep::Do, named, params, None)
            .await?;
        let run = begun["run"].clone();
        let mut left = StopModel {
            screens: self,
            who,
            run: (operation == "ask").then(|| run.clone()),
        };
        let mut after = begun["after"].clone();
        loop {
            let params = json!({ "run": run, "after": after });
            let more = self.service(who, ServiceStep::More, named, params, None);
            let more = more.await?;
            let text = more["text"].as_str().unwrap_or_default();
            if !text.is_empty() && !said(text.as_bytes()) {
                return Err(Refused::denied("nobody waits for this answer"));
            }
            if more["ended"] == true {
                left.run = None;
                return Ok(Vec::new());
            }
            after = more["after"].clone();
            if text.is_empty() {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }

    /// The person's file, handed to this run of the app alone.
    async fn hand_over(&self, who: &Who, found: Value) -> Answered<Vec<u8>> {
        let field = |name: &str| found[name].as_str().unwrap_or_default().to_owned();
        let runtime = self.runtime.upgrade();
        let runtime = runtime.ok_or_else(|| Refused::denied("the app has stopped"))?;
        let may_change = found["may_change"] == true;
        let handed = runtime
            .hand_over_library_file(who, &field("session"), &field("id"))
            .await?;
        let file = FileRef {
            grant: handed,
            name: field("name"),
            size: found["size"].as_u64().unwrap_or_default(),
            media_type: field("media_type"),
            may_change,
        };
        Ok(json!({ "file": file, "resource": field("id") })
            .to_string()
            .into_bytes())
    }
}

/// Tells Home that nobody waits for a model any more, when the app cancelled
/// its task or ended.
#[cfg(unix)]
struct StopModel<'a> {
    screens: &'a RuntimeScreens,
    who: &'a Who,
    run: Option<Value>,
}

#[cfg(unix)]
impl Drop for StopModel<'_> {
    fn drop(&mut self) {
        let Some(run) = self.run.take() else { return };
        let screens = RuntimeScreens {
            runtime: self.screens.runtime.clone(),
            data_dir: self.screens.data_dir.clone(),
        };
        let who = self.who.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let step = crate::api::home_door::ServiceStep::Stop;
                let ask = (Service::Assistant, "ask");
                let stopped = screens.service(&who, step, ask, json!({ "run": run }), None);
                let _ = stopped.await;
            });
        }
    }
}

fn params_of(bytes: &[u8]) -> Answered<Value> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).map_err(|_| Refused::invalid("this is no JSON object"))
}

impl ScreenHome for RuntimeScreens {
    fn spool<'a>(&'a self, _: &'a Who, _: u64) -> Later<'a, Box<dyn Spool>> {
        let folder = self.data_dir.join("app-files");
        Box::pin(async move {
            let file = tokio::task::spawn_blocking(move || SealedFile::new(&folder));
            let file = file.await.map_err(broken)??;
            Ok(Box::new(file) as Box<dyn Spool>)
        })
    }

    #[cfg(unix)]
    fn question<'a>(
        &'a self,
        who: &'a Who,
        service: Service,
        operation: &'a str,
        params: &'a [u8],
    ) -> Later<'a, Question> {
        use crate::api::home_door::ServiceStep;
        Box::pin(async move {
            let named = (service, operation);
            let asked = self.service(who, ServiceStep::Question, named, params_of(params)?, None);
            let asked = asked.await?;
            let field = |name: &str| asked[name].as_str().unwrap_or_default().to_owned();
            Ok(Question {
                title: field("title"),
                text: field("text"),
                yes: field("yes"),
                danger: asked["danger"] == true,
                passkey: asked
                    .get("passkey")
                    .filter(|step| step.is_object())
                    .cloned(),
                request: asked.get("request").filter(|it| it.is_object()).cloned(),
                noted: asked["noted"].as_object().cloned(),
                sign_in: asked["sign_in"].as_str().map(str::to_owned),
            })
        })
    }

    fn used_in(&self, who: &Who, sign_in: &str) {
        #[cfg(unix)]
        crate::api::home_door::run_is_used(&who.run, sign_in);
        #[cfg(not(unix))]
        let _ = (who, sign_in);
    }

    fn sign_in_ended<'a>(&'a self, sign_in: &'a str) -> Later<'a, bool> {
        let auth = crate::api::gateway::home_launch_auth_data_dir(&self.data_dir);
        let sign_in = sign_in.to_owned();
        Box::pin(async move {
            let now = crate::auth::now_ts();
            let look = move || crate::auth::is_auth_session_active(&auth, &sign_in, now);
            let stands = tokio::task::spawn_blocking(look).await;
            let stands = stands
                .map_err(anyhow::Error::from)
                .and_then(|stands| stands);
            let unknown = |_| Refused::unavailable("Home cannot read who is signed in");
            stands.map(|stands| !stands).map_err(unknown)
        })
    }

    #[cfg(unix)]
    fn ask<'a>(
        &'a self,
        who: &'a Who,
        service: Service,
        operation: &'a str,
        params: Vec<u8>,
        consent: Option<Value>,
        said: Said,
    ) -> Later<'a, Vec<u8>> {
        use crate::api::home_door::ServiceStep;
        Box::pin(async move {
            let params = params_of(&params)?;
            match (service, operation) {
                (Service::Assistant, "ask") => {
                    return self.ask_model(who, "ask", params, said).await;
                }
                (Service::Assistant, "follow") => {
                    return self.ask_model(who, "follow", params, said).await;
                }
                _ => {}
            }
            let named = (service, operation);
            let answer = self.service(who, ServiceStep::Do, named, params, consent);
            let answer = answer.await?;
            // A file that is in no folder comes in parts, by `packed`.
            let in_library = answer["pack"].is_null();
            if (service, operation) == (Service::Library, "open") && in_library {
                return self.hand_over(who, answer).await;
            }
            Ok(answer.to_string().into_bytes())
        })
    }

    #[cfg(unix)]
    fn keep<'a>(
        &'a self,
        who: &'a Who,
        file: &'a NewFile,
        destination: &'a Destination,
        spool: &'a mut dyn Spool,
    ) -> Later<'a, Option<String>> {
        use crate::api::home_door::{HomeCall, KeepPart, KeepPlace};
        Box::pin(async move {
            let place = match destination {
                Destination::New(place) => KeepPlace::New(place.clone()),
                Destination::Over { resource, revision } => KeepPlace::Over {
                    resource: resource.clone(),
                    revision: revision.clone(),
                },
            };
            let name = hex::encode(rand::random::<[u8; 16]>());
            let mut from = 0;
            loop {
                let part = spool.read(from, MAX_PART)?;
                let next = from + part.len() as u64;
                if part.is_empty() && from < file.size {
                    return Err(Refused::unavailable("the file is not whole"));
                }
                let call = HomeCall::Keep(KeepPart {
                    file: name.clone(),
                    from,
                    total: file.size,
                    media_type: file.media_type.clone(),
                    place: place.clone(),
                    part: base64::engine::general_purpose::STANDARD.encode(&part),
                });
                let kept = self.door(who, call).await?;
                from = next;
                if from >= file.size {
                    return Ok(kept["revision"].as_str().map(str::to_owned));
                }
            }
        })
    }

    #[cfg(unix)]
    fn packed<'a>(&'a self, who: &'a Who, pack: &'a str, from: u64) -> Later<'a, Vec<u8>> {
        use crate::api::home_door::ServiceStep;
        Box::pin(async move {
            let params = json!({ "pack": pack, "from": from });
            let named = (Service::Library, "pack");
            let more = self.service(who, ServiceStep::More, named, params, None);
            let part = more.await?;
            let part = part["part"].as_str().unwrap_or_default();
            let part = base64::engine::general_purpose::STANDARD.decode(part);
            part.map_err(|_| Refused::unavailable("the packed file did not come whole"))
        })
    }

    #[cfg(not(unix))]
    fn packed<'a>(&'a self, _: &'a Who, _: &'a str, _: u64) -> Later<'a, Vec<u8>> {
        Box::pin(async { Err(Refused::unavailable(NOT_HERE)) })
    }

    #[cfg(not(unix))]
    fn question<'a>(
        &'a self,
        _: &'a Who,
        _: Service,
        _: &'a str,
        _: &'a [u8],
    ) -> Later<'a, Question> {
        Box::pin(async { Err(Refused::unavailable(NOT_HERE)) })
    }

    #[cfg(not(unix))]
    fn ask<'a>(
        &'a self,
        _: &'a Who,
        _: Service,
        _: &'a str,
        _: Vec<u8>,
        _: Option<Value>,
        _: Said,
    ) -> Later<'a, Vec<u8>> {
        Box::pin(async { Err(Refused::unavailable(NOT_HERE)) })
    }

    #[cfg(not(unix))]
    fn keep<'a>(
        &'a self,
        _: &'a Who,
        _: &'a NewFile,
        _: &'a Destination,
        _: &'a mut dyn Spool,
    ) -> Later<'a, Option<String>> {
        Box::pin(async { Err(Refused::unavailable(NOT_HERE)) })
    }
}

#[cfg(not(unix))]
const NOT_HERE: &str = "this is not available on this system";

/// A start value for an app with the larger screen: one JSON object, small.
pub(crate) fn is_start_value(value: &Value) -> bool {
    value.is_object() && value.to_string().len() <= MAX_START
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_waits_sealed_and_comes_back_in_any_piece() {
        let home = tempfile::tempdir().unwrap();
        let mut file = SealedFile::new(home.path()).unwrap();
        let all: Vec<u8> = (0..3 * 70_000u32).map(|n| (n % 251) as u8).collect();
        for (number, part) in all.chunks(70_000).enumerate() {
            file.write(number as u64 * 70_000, part).unwrap();
        }
        assert!(file.write(5, b"x").is_err(), "a part out of its turn");
        assert!(file.write(210_000, &vec![0; MAX_PART + 1]).is_err());
        for (from, max) in [
            (0, 10),
            (69_990, 20),
            (0, 210_000),
            (100, 140_001),
            (209_999, 9),
        ] {
            let end = (from + max).min(all.len());
            let read = file.read(from as u64, max).unwrap();
            assert_eq!(read, all[from..end], "{from} {max}");
        }
        assert_eq!(file.read(210_000, 5).unwrap(), b"");
        assert_eq!(file.read(u64::MAX, 5).unwrap(), b"");
        // Nothing on the disk has a name, and what lies there is not the file.
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
        let mut raw = Vec::new();
        file.file.seek(SeekFrom::Start(0)).unwrap();
        file.file.read_to_end(&mut raw).unwrap();
        assert!(!raw.windows(32).any(|window| window == &all[..32]));
    }

    /// Home asks in the window of a sign-in. By passkey or by wallet: it stands
    /// until the person signs out. A record that cannot be read says neither.
    #[tokio::test]
    async fn a_question_hears_when_its_sign_in_is_over() {
        use crate::auth::wallet_signin::tests::{enabled, fixture, signin};
        let home = fixture();
        enabled(&home);
        let wallet = signin(&home);
        let data = home.data.path().to_owned();
        let screens = RuntimeScreens::new(Weak::new(), data.clone());
        let screens: Arc<dyn ScreenHome> = screens;
        let both = [&home.actor.session_id, &wallet.session_id];
        for id in both {
            assert_eq!(screens.sign_in_ended(id).await, Ok(false), "{id}");
        }
        assert_eq!(screens.sign_in_ended("auth:nobody").await, Ok(true));
        let now = crate::auth::now_ts();
        crate::auth::revoke_session_grant(&data, &wallet.session_id, now).unwrap();
        assert_eq!(screens.sign_in_ended(both[1]).await, Ok(true));
        assert_eq!(screens.sign_in_ended(both[0]).await, Ok(false));
        let record = data.join("ElastOS/System/Auth/auth-state.json");
        let kept = std::fs::read(&record).unwrap();
        std::fs::write(&record, b"{").unwrap();
        assert!(screens.sign_in_ended(both[0]).await.is_err());
        std::fs::write(&record, kept).unwrap();
        crate::auth::revoke_session_grant(&data, both[0], now).unwrap();
        assert_eq!(screens.sign_in_ended(both[0]).await, Ok(true));
    }

    #[test]
    fn a_changed_file_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let mut file = SealedFile::new(home.path()).unwrap();
        file.write(0, b"what the person chose").unwrap();
        file.file.seek(SeekFrom::Start(3)).unwrap();
        file.file.write_all(b"X").unwrap();
        assert_eq!(file.read(0, 5).unwrap_err().why, Why::Unavailable);
    }

    #[test]
    fn a_start_value_is_a_small_object() {
        assert!(is_start_value(&json!({ "to": "ada" })));
        assert!(!is_start_value(&json!(["ada"])));
        assert!(!is_start_value(&json!({ "to": "a".repeat(MAX_START) })));
    }

    #[test]
    fn the_door_says_why_in_the_words_of_the_interface() {
        assert_eq!(
            answered(json!({ "status": "ok", "data": { "a": 1 } })),
            Ok(json!({ "a": 1 }))
        );
        for (code, why) in [
            ("denied", Why::Denied),
            ("conflict", Why::Conflict),
            ("busy", Why::Unavailable),
            ("odd", Why::Internal),
        ] {
            let refusal = answered(json!({ "status": "error", "code": code, "message": "so" }));
            assert_eq!(refusal, Err(Refused::new(why, "so")));
        }
    }

    /// A file that no app could read is refused before the app hears of it.
    #[test]
    fn a_file_of_library_that_cannot_be_read_in_parts_is_refused_at_once() {
        let most = crate::resource_bridge::WHOLE_OBJECT_RANGED_MAX_BYTES;
        assert!(can_be_read_in_parts(0).is_ok() && can_be_read_in_parts(most).is_ok());
        let refused = can_be_read_in_parts(most + 1).unwrap_err();
        assert_eq!(refused.why, Why::Invalid);
        assert!(refused.said.contains("16 MB"), "{}", refused.said);
    }
}
