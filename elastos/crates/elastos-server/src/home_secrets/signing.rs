//! The keys that sign a maker's apps and shared links. Commands use them too,
//! in a program that does not hold Home's keys. So a command asks the running
//! Home to open or to seal one key, or asks for the passphrase in its terminal.
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{
    home_of, is_sealed, open_copy, Keyring, APP_SIGNING_KEY, LINK_SIGNING_KEY, OTHER_HOME,
};
use crate::auth::{b64_url, b64_url_decode};
use crate::home_key_custody::{has_passphrase, HomeLockedError, HomePassphrase};

/// Asks the person at this terminal. The words say why, and which passphrase.
type Ask = fn(&str, &str) -> Result<HomePassphrase>;
static ASK: OnceLock<Ask> = OnceLock::new();
/// One command asks for the passphrase once.
static TYPED: Mutex<Option<(PathBuf, std::sync::Arc<Keyring>)>> = Mutex::new(None);

/// This program is a command of a person, and not Home itself.
pub fn ask_in_this_terminal(ask: Ask) {
    let _ = ASK.set(ask);
}

/// Why a command asks for a passphrase.
const LOCKED: &str = say!("server.this_home_is_locked_and_so_are_the_keys_that");
const FROM_ELSEWHERE: &str = say!("server.this_signing_key_comes_from_another_home_type");
/// Which one it asks for.
const OF_THIS_HOME: &str = say!("cli.home_passphrase_2");
const OF_THE_OTHER: &str = say!("server.passphrase_of_the_other_home");
const ASK_IN_TERMINAL: &str = say!("server.the_key_that_signs_your_apps_came_from");

/// Where a command asks the running Home.
pub(crate) const PATH: &str = "/api/signing-key";

/// Who opens and seals a signing key: this program, or the Home that runs.
enum Hands {
    Own(std::sync::Arc<Keyring>),
    RunningHome(PathBuf),
}

impl Hands {
    /// None while this Home has no passphrase.
    fn of(dir: &Path) -> Result<Option<Self>> {
        let home = home_of(dir);
        if !has_passphrase(&home) {
            return Ok(None);
        }
        let locked = match Keyring::of(&home) {
            Ok(own) => return Ok(own.map(|own| Self::Own(own.into()))),
            Err(error) if error.is::<HomeLockedError>() => error,
            Err(error) => return Err(error),
        };
        // Home itself waits for its owner. It asks neither itself nor a terminal.
        let Some(ask) = ASK.get() else {
            return Err(locked);
        };
        let mut typed = TYPED.lock().unwrap_or_else(|error| error.into_inner());
        if let Some((_, own)) = typed.as_ref().filter(|(of, _)| *of == home) {
            return Ok(Some(Self::Own(own.clone())));
        }
        if ask_running_home(&home, &Request::default())?.is_some() {
            return Ok(Some(Self::RunningHome(home)));
        }
        let own = std::sync::Arc::new(Keyring::with_passphrase(&home, ask(LOCKED, OF_THIS_HOME)?)?);
        *typed = Some((home, own.clone()));
        Ok(Some(Self::Own(own)))
    }

    fn open(&self, purpose: &str, name: &str, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        match self {
            Self::Own(keys) => keys.open(purpose, name, bytes),
            Self::RunningHome(home) => remote(home, purpose, name, Some(bytes), None),
        }
    }

    fn seal(&self, purpose: &str, name: &str, secret: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::Own(keys) => keys.seal(purpose, name, secret),
            Self::RunningHome(home) => {
                Ok(remote(home, purpose, name, None, Some(secret))?.to_vec())
            }
        }
    }
}

/// What a signing key file has to hold for this secret.
pub(crate) fn signing_key_content(
    dir: &Path,
    purpose: &str,
    name: &str,
    secret: &[u8],
) -> Result<Vec<u8>> {
    match Hands::of(dir)? {
        Some(hands) => hands.seal(purpose, name, secret),
        None => Ok(secret.to_vec()),
    }
}

/// The key in a signing key file. `true` when the file has to be written again
/// for this Home, because it is a copy from another one.
pub(crate) fn open_signing_key(
    dir: &Path,
    purpose: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<(Zeroizing<Vec<u8>>, bool)> {
    if !is_sealed(&bytes) {
        return Ok((Zeroizing::new(bytes), false));
    }
    if let Some(hands) = Hands::of(dir)? {
        match hands.open(purpose, name, &bytes) {
            Err(error) if error.to_string() == OTHER_HOME => {}
            opened => return Ok((opened?, false)),
        }
    }
    let ask = ASK.get().context(ASK_IN_TERMINAL)?;
    Ok((
        open_copy(purpose, name, &bytes, ask(FROM_ELSEWHERE, OF_THE_OTHER)?)?,
        true,
    ))
}

/// At an unlock: the new content for a key file that is readable, or whose copy
/// would still open with an earlier passphrase. None when it is as it should be.
pub(crate) fn seal_signing_key(
    dir: &Path,
    purpose: &str,
    name: &str,
    bytes: &[u8],
) -> Result<Option<Vec<u8>>> {
    let Some(keys) = Keyring::of(dir)? else {
        return Ok(None);
    };
    if !is_sealed(bytes) {
        return keys.seal(purpose, name, bytes).map(Some);
    }
    if keys.is_current(purpose, name, bytes) {
        return Ok(None);
    }
    match keys.open(purpose, name, bytes) {
        Ok(secret) => keys.seal(purpose, name, &secret).map(Some),
        // A copy that its owner put here. A command asks for its passphrase.
        Err(error) if error.to_string() == OTHER_HOME => Ok(None),
        Err(error) => Err(error),
    }
}

/// What a command asks of the Home that runs. Without `open` and `seal` it asks
/// only whether that Home is open.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    name: String,
    #[serde(default, with = "wiped")]
    open: Option<Zeroizing<String>>,
    #[serde(default, with = "wiped")]
    seal: Option<Zeroizing<String>>,
}

/// A text that is overwritten when nobody needs it any more.
mod wiped {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use zeroize::Zeroizing;
    type Text = Option<Zeroizing<String>>;

    pub(super) fn serialize<S: Serializer>(text: &Text, to: S) -> Result<S::Ok, S::Error> {
        text.as_ref().map(|text| text.as_str()).serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Text, D::Error> {
        Ok(Option::<String>::deserialize(from)?.map(Zeroizing::new))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Answer {
    /// The opened key or the sealed file.
    #[serde(default, with = "wiped")]
    content: Option<Zeroizing<String>>,
    /// The file is whole, and another Home made it.
    #[serde(default)]
    other_home: bool,
}

/// Home's side. Only programs of the account that runs Home get here, with the
/// secret from Home's own folder. They could read these keys before too; now
/// they can only while Home is open.
pub(crate) fn answer_command(dir: &Path, request: &Request) -> Result<Answer> {
    if let Some(keeper) = super::keeper_of(dir) {
        let asked = Zeroizing::new(serde_json::to_vec(request)?);
        return Ok(serde_json::from_slice(
            &keeper.signing_key_for_command(&asked)?,
        )?);
    }
    let keys = Keyring::of(dir)?.ok_or(HomeLockedError)?;
    let known = [APP_SIGNING_KEY, LINK_SIGNING_KEY].contains(&request.purpose.as_str());
    let bytes = |text: &str| {
        let decoded = b64_url_decode(text).map(Zeroizing::new);
        decoded.map_err(|_| anyhow!("the request is damaged"))
    };
    let (purpose, name) = (request.purpose.as_str(), request.name.as_str());
    let content = match (&request.open, &request.seal) {
        (None, None) => return Ok(Answer::default()),
        (Some(sealed), None) if known => match keys.open(purpose, name, &bytes(sealed)?) {
            Err(error) if error.to_string() == OTHER_HOME => {
                return Ok(Answer {
                    other_home: true,
                    ..Default::default()
                })
            }
            opened => opened?,
        },
        (None, Some(secret)) if known => {
            Zeroizing::new(keys.seal(purpose, name, &bytes(secret)?)?)
        }
        _ => anyhow::bail!("Home does not open this for a command"),
    };
    Ok(Answer {
        content: Some(Zeroizing::new(b64_url(&content))),
        other_home: false,
    })
}

fn remote(
    home: &Path,
    purpose: &str,
    name: &str,
    open: Option<&[u8]>,
    seal: Option<&[u8]>,
) -> Result<Zeroizing<Vec<u8>>> {
    let text = |bytes: &[u8]| Zeroizing::new(b64_url(bytes));
    let request = Request {
        purpose: purpose.into(),
        name: name.into(),
        open: open.map(text),
        seal: seal.map(text),
    };
    let answer = ask_running_home(home, &request)?
        .context(say!("server.home_was_locked_just_now_unlock_it_and_run"))?;
    anyhow::ensure!(!answer.other_home, OTHER_HOME);
    let content = answer
        .content
        .context("Home gave no answer about the signing key")?;
    Ok(Zeroizing::new(b64_url_decode(&content)?))
}

/// None when no Home of this folder runs, or when it is locked. The question
/// has a thread of its own, because commands ask with and without a Tokio loop.
pub(crate) fn ask_running_home(home: &Path, request: &Request) -> Result<Option<Answer>> {
    let ask = || -> Result<Option<Answer>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(ask_home(home, request))
    };
    std::thread::scope(|scope| scope.spawn(ask).join())
        .map_err(|_| anyhow!("Home could not be asked for the signing key"))?
}

async fn ask_home(home: &Path, request: &Request) -> Result<Option<Answer>> {
    use crate::runtime_control as control;
    let Some(coords) = control::running_home(home).await else {
        return Ok(None);
    };
    let base = crate::local_http::LoopbackHttpBaseUrl::parse(&coords.api_url)?;
    let client = crate::tls_provider::reqwest_loopback_client_builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    let token = control::attach_shell_to_runtime(&coords).await?;
    let body = Zeroizing::new(serde_json::to_vec(request)?);
    let answered = client
        .post(base.join(PATH)?)
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body(axum::body::Bytes::from_owner(body))
        .send()
        .await;
    // Home keeps every session it opens, so this one ends here.
    if let Err(error) = control::end_session(&coords, &token).await {
        tracing::warn!("the running Home did not end the session of this command: {error:#}");
    }
    let answer = answered?;
    // A locked Home, or one from before it had this answer.
    if [404, 423].contains(&answer.status().as_u16()) {
        return Ok(None);
    }
    let body = Zeroizing::new(answer.error_for_status()?.bytes().await?.to_vec());
    Ok(Some(serde_json::from_slice(&body)?))
}
