//! What Home gives a viewer of games: the game it was opened with, the list of
//! installed ones, and the person's saved games.
//!
//! A game comes from an installed content package, after the same check that
//! every read of one passes, or from the person's Library. The app reads it as
//! `localhost://launch/opened`. Its saved games are where Home always kept them,
//! in the person's own folder, encrypted as everything there; the app names
//! them by the checksum of the game below `localhost://launch/saved/`. It
//! learns no folder and no path, and it cannot name anything else there.
//!
//! These names belong to one start of the app. They end with it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use elastos_common::localhost::{canonicalize_resource_uri, rooted_localhost_fs_path};
use elastos_common::{CapsuleManifest, CapsuleRole};
use elastos_runtime::capability::Action;
use elastos_runtime::provider::ProviderRegistry;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::{PrincipalRootObjectPrecondition, ResolvedPrincipalRoot};
use crate::resource_bridge::{
    provider_ok_result, read_content_value, resource_error_response, LAUNCH_OPENED, LAUNCH_SAVED,
    LAUNCH_SAVED_PATTERN,
};

/// The largest game or file that is taken, as on the page before. Home holds it
/// for as long as the window is open.
const MOST_OPENED: u64 = 64 * 1024 * 1024;
/// The largest saved game or state. The ones of this console are far smaller.
const MOST_SAVED: usize = 4 * 1024 * 1024;
/// Installed games that the app hears about. Home itself lists all of them.
const MOST_LISTED: usize = 1_000;
/// The longest name and description in that list.
const MOST_WORDS: usize = 200;

/// What the person opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Opened {
    /// An installed game, by the name of its package.
    Installed(String),
    /// A file of their Library.
    Library(String),
}

/// The game or the file that a window was opened with.
struct OpenedFile {
    bytes: Vec<u8>,
    sha256: String,
}

impl OpenedFile {
    fn of(bytes: Vec<u8>) -> Self {
        let sha256 = hex::encode(Sha256::digest(&bytes));
        Self { bytes, sha256 }
    }
}

struct SavedGames {
    dir: PathBuf,
    person: ResolvedPrincipalRoot,
    /// Where the games of a package are kept, by the name of the package.
    places: BTreeMap<String, String>,
}

/// The part of a start that `localhost://launch/` names lead to.
pub(crate) struct ViewerLaunch {
    opened: Option<OpenedFile>,
    saved: Option<SavedGames>,
}

/// Whether Home gives this app games: a viewer with the larger screen. Another
/// viewer gets its document in its own way.
pub(crate) fn is_game_viewer(manifest: &CapsuleManifest) -> bool {
    manifest.role == CapsuleRole::Viewer
        && manifest.wit_interfaces.contains_key("elastos:ui@0.3")
        && manifest
            .asks
            .iter()
            .any(|ask| canonicalize_resource_uri(&ask.resource) == LAUNCH_SAVED_PATTERN)
}

/// A saved game: the package its game belongs to, and the file. The file is the
/// checksum of the game with one of the four endings.
pub(crate) fn saved_name(name: &str) -> Option<(&str, &str)> {
    let (place, file) = name.strip_prefix(LAUNCH_SAVED)?.split_once('/')?;
    let (checksum, ending) = file.split_once('.')?;
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    let is_place = !place.is_empty() && !place.starts_with('.') && place.bytes().all(plain);
    let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    let is_game = checksum.len() == 64 && checksum.bytes().all(hex);
    let known = matches!(ending, "sav" | "ss1" | "ss2" | "ss3");
    (is_place && is_game && known).then_some((place, file))
}

fn invalid(message: &str) -> Value {
    resource_error_response("invalid", message)
}

fn not_there(message: &str) -> Value {
    resource_error_response("not_found", message)
}

fn failed(code: &str, message: &str) -> Value {
    let result = json!({ "status": "error", "code": code, "message": message });
    json!({ "type": "resource_result", "result": result })
}

impl ViewerLaunch {
    /// Whether this start gives the right to `resource` for `action`.
    pub(crate) fn gives(&self, resource: &str, action: Action) -> bool {
        match resource {
            LAUNCH_OPENED => action == Action::Read && self.opened.is_some(),
            LAUNCH_SAVED_PATTERN => {
                matches!(action, Action::Read | Action::Write) && self.saved.is_some()
            }
            _ => false,
        }
    }

    /// The answer to a call on one of the two names. The caller has checked the
    /// right.
    pub(crate) fn answer(&self, operation: &str, name: &str, request: &Value) -> Value {
        if name == LAUNCH_OPENED {
            return match (operation, &self.opened) {
                ("read", Some(file)) => file.part(request),
                _ => not_there("this app was not opened with a file"),
            };
        }
        let (Some(saved), Some((place, file))) = (&self.saved, saved_name(name)) else {
            return not_there("there is no such saved game");
        };
        let answer = match operation {
            "load" => saved.load(place, file),
            "keep" => saved.keep(place, file, request),
            _ => return invalid("a saved game is loaded or kept"),
        };
        answer.unwrap_or_else(|error| {
            // The words of an error can name a place on the disk.
            tracing::warn!(%error, operation, "a saved game was not reached");
            failed("unavailable", say!("server.saved_data_is_unavailable"))
        })
    }
}

impl OpenedFile {
    fn part(&self, request: &Value) -> Value {
        let number = |key: &str| request.get(key).and_then(Value::as_u64);
        let (Some(from), Some(length)) = (number("offset"), number("length")) else {
            return invalid("a file is read in parts, with offset and length");
        };
        let revision = request.get("if_revision").filter(|it| !it.is_null());
        if revision.is_some_and(|it| it.as_str() != Some(&self.sha256)) {
            return failed("revision_conflict", "this is another file");
        }
        let whole = self.bytes.len();
        let from = usize::try_from(from).unwrap_or(usize::MAX).min(whole);
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let part = &self.bytes[from..from.saturating_add(length).min(whole)];
        provider_ok_result(json!({
            "content": read_content_value(part, true),
            "size": part.len(),
            "revision": self.sha256,
        }))
    }
}

impl SavedGames {
    /// The address and the place on the disk, as Home has always built them.
    fn find(&self, place: &str, file: &str) -> Option<(String, PathBuf)> {
        let root = self.places.get(place)?;
        let folder = match file.ends_with(".sav") {
            true => root.clone(),
            false => format!("{root}/states"),
        };
        let path = rooted_localhost_fs_path(&self.dir, &folder)?.join(file);
        Some((format!("{folder}/{file}"), path))
    }

    fn load(&self, place: &str, file: &str) -> Result<Value> {
        let Some((uri, path)) = self.find(place, file) else {
            return Ok(not_there("this app keeps no games there"));
        };
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(provider_ok_result(json!({ "content": null })));
            }
            Ok(metadata) if metadata.is_file() => {}
            _ => bail!("it is no file"),
        }
        let bytes =
            crate::auth::read_principal_root_object_resolved(&self.dir, &self.person, &uri, &path)?;
        anyhow::ensure!(bytes.len() <= MOST_SAVED, "it is too large");
        Ok(provider_ok_result(json!({
            "content": STANDARD.encode(&bytes),
            "revision": self.revision(&uri, &bytes),
        })))
    }

    fn revision(&self, uri: &str, bytes: &[u8]) -> String {
        let person = self.person.principal_id();
        crate::auth::principal_root_object_revision(person, uri, bytes)
    }

    fn keep(&self, place: &str, file: &str, request: &Value) -> Result<Value> {
        let Some((uri, path)) = self.find(place, file) else {
            return Ok(not_there("this app keeps no games there"));
        };
        let content = request["content"].as_str();
        let bytes = content.and_then(|content| STANDARD.decode(content).ok());
        let Some(bytes) = bytes.filter(|bytes| (1..=MOST_SAVED).contains(&bytes.len())) else {
            return Ok(invalid("a saved game has 1 byte to 4 MiB, as base64"));
        };
        let over = match request.get("revision") {
            Some(Value::Null) => PrincipalRootObjectPrecondition::Absent,
            Some(Value::String(revision)) if is_revision(revision) => {
                PrincipalRootObjectPrecondition::Revision(revision)
            }
            _ => {
                return Ok(invalid(
                    "a save names the version it goes over, or null for a new one",
                ))
            }
        };
        match crate::auth::write_principal_root_object_if_revision_resolved(
            &self.dir,
            &self.person,
            &uri,
            &path,
            &bytes,
            over,
        ) {
            Ok(()) => {
                let revision = self.revision(&uri, &bytes);
                Ok(provider_ok_result(json!({ "revision": revision })))
            }
            Err(error) if error.is::<crate::auth::PrincipalRootObjectWriteConflict>() => Ok(
                failed("revision_conflict", "saved data changed in another window"),
            ),
            Err(error) => Err(error),
        }
    }
}

/// `"` and 64 digits and `"`, as Home writes them.
fn is_revision(text: &str) -> bool {
    let digits = text.strip_prefix('"').and_then(|it| it.strip_suffix('"'));
    let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    digits.is_some_and(|it| it.len() == 64 && it.bytes().all(hex))
}

/// Everything one start of a viewer of games needs.
pub(crate) struct Prepared {
    pub launch: ViewerLaunch,
    /// The first message of the app.
    pub start: Vec<u8>,
}

/// Who opens which app, and where Home keeps its things.
pub(crate) struct Opening<'a> {
    /// The folder of this Home: its installed packages, its people and what
    /// they keep. The Runtime of an installed Home has another one of its own.
    pub home_dir: &'a Path,
    pub registry: Arc<ProviderRegistry>,
    pub person: &'a str,
    /// Somebody who only looks around. Nothing is kept for them.
    pub visitor: bool,
    pub viewer: &'a CapsuleManifest,
}

impl Opening<'_> {
    /// A game that cannot be opened is said in the app, beside the other games.
    /// Only a person without a folder of their own ends the start.
    pub(crate) async fn with_games(&self, opened: Option<Opened>) -> Result<Prepared> {
        let mut start = json!({ "now": now() });
        let listed = self.installed();
        start["more"] = listed.len().saturating_sub(MOST_LISTED).into();
        let games = listed.iter().take(MOST_LISTED);
        start["games"] = games.map(|(_, game)| game.clone()).collect();
        let person = ResolvedPrincipalRoot::resolve(self.home_dir, self.home_dir, self.person)?;
        let mut places = BTreeMap::new();
        let viewer = self.viewer.name.as_str();
        places.insert(viewer.to_string(), self.place(&person, viewer)?);
        let mut held = None;
        if let Some(opened) = opened {
            let found = match &opened {
                Opened::Installed(name) => self.installed_game(name).await,
                Opened::Library(uri) => self.library_file(uri).await,
            };
            match found {
                Ok((bytes, mut about)) => {
                    let place = about["saves"].as_str().unwrap_or(viewer).to_owned();
                    let root = self.place(&person, &place)?;
                    places.insert(place, root);
                    let file = OpenedFile::of(bytes);
                    about["file"]["sha256"] = file.sha256.clone().into();
                    about["file"]["size"] = file.bytes.len().into();
                    about["file"]["resource"] = LAUNCH_OPENED.into();
                    if self.visitor {
                        about["saves"] = Value::Null;
                    }
                    start["game"] = about;
                    held = Some(file);
                }
                Err(error) => {
                    tracing::warn!(%error, ?opened, "a game was not opened");
                    start["problem"] = problem(&opened).into();
                }
            }
        }
        let saved = (!self.visitor).then(|| SavedGames {
            dir: self.home_dir.to_path_buf(),
            person,
            places,
        });
        Ok(Prepared {
            launch: ViewerLaunch {
                opened: held,
                saved,
            },
            start: start.to_string().into_bytes(),
        })
    }

    /// The same for a viewer of ordinary files and one file of Library. Nothing
    /// is kept for it.
    pub(crate) async fn with_file(&self, uri: &str) -> Prepared {
        let library = self.library();
        let found = async {
            let found = library.find(uri, &self.viewer.name).await?;
            if found.size > MOST_OPENED {
                return Ok(Err(crate::file_launch::TOO_LARGE));
            }
            let file = OpenedFile::of(library.bytes(&found).await?);
            anyhow::Ok(Ok((found.name, file)))
        };
        let (start, opened) = match found.await {
            Ok(Ok((name, file))) => {
                let size = file.bytes.len();
                let about = json!({ "name": name, "size": size, "resource": LAUNCH_OPENED });
                (json!({ "file": about }), Some(file))
            }
            Ok(Err(problem)) => (json!({ "problem": problem }), None),
            Err(error) => {
                tracing::warn!(%error, "a file was not opened");
                (json!({ "problem": crate::file_launch::NOT_OPENED }), None)
            }
        };
        let saved = None;
        Prepared {
            launch: ViewerLaunch { opened, saved },
            start: start.to_string().into_bytes(),
        }
    }

    fn library(&self) -> crate::file_launch::Library<'_> {
        crate::file_launch::Library {
            home_dir: self.home_dir,
            registry: &self.registry,
            person: self.person,
        }
    }

    fn place(&self, person: &ResolvedPrincipalRoot, package: &str) -> Result<String> {
        let viewer = &self.viewer.name;
        crate::api::viewer_gateway::saved_games_root(self.home_dir, person, viewer, package)
    }

    /// The installed games for this app, by their titles.
    fn installed(&self) -> Vec<(String, Value)> {
        use crate::api::gateway::{viewer_object_shell_description, viewer_object_shell_title};
        let viewer = &self.viewer.name;
        let bound = crate::api::browser_capsules::list_viewer_bound_capsules(self.home_dir, viewer);
        let mut games: Vec<_> = bound
            .into_iter()
            .map(|game| {
                let about = game.description.as_deref();
                let name = short(&viewer_object_shell_title(&game.name, about));
                let about = short(&viewer_object_shell_description(viewer, about));
                let offer = json!({ "id": game.name, "name": name, "about": about });
                (name, offer)
            })
            .collect();
        games.sort_by(|left, right| left.0.cmp(&right.0));
        games
    }

    async fn installed_game(&self, name: &str) -> Result<(Vec<u8>, Value)> {
        use crate::api::gateway::viewer_object_shell_title;
        let viewer = &self.viewer.name;
        let game =
            crate::api::browser_capsules::resolve_viewer_bound_capsule(self.home_dir, name, viewer)
                .with_context(|| format!("{name} is no game of {viewer}"))?;
        // The same check as for every other read of an installed package.
        let bytes = crate::api::viewer_gateway::read_bound_content(self.home_dir, &game).await;
        let bytes = bytes.map_err(|why| anyhow!("Home refused its files {why}"))?;
        anyhow::ensure!(bytes.len() as u64 <= MOST_OPENED, "it is too large");
        let title = short(&viewer_object_shell_title(
            name,
            game.description.as_deref(),
        ));
        let file = game.entrypoint.rsplit('/').next().unwrap_or_default();
        let about = json!({ "id": name, "name": title, "saves": name, "file": { "name": file } });
        Ok((bytes, about))
    }

    /// A file that Library itself would open with this app.
    async fn library_file(&self, uri: &str) -> Result<(Vec<u8>, Value)> {
        let viewer = self.viewer.name.as_str();
        let library = self.library();
        let found = library.find(uri, viewer).await?;
        anyhow::ensure!(found.size <= MOST_OPENED, "it is too large");
        let bytes = library.bytes(&found).await?;
        anyhow::ensure!(!bytes.is_empty(), "the file is empty");
        let name = found.name.as_str();
        let title = name.strip_suffix(".gba").unwrap_or(name).trim();
        let title = if title.is_empty() { "Game" } else { title };
        let about = json!({ "name": short(title), "saves": viewer, "file": { "name": name } });
        Ok((bytes, about))
    }
}

fn problem(opened: &Opened) -> &'static str {
    match opened {
        Opened::Installed(_) => say!("server.this_game_could_not_be_opened_get_it_again_in"),
        Opened::Library(_) => crate::file_launch::NOT_OPENED,
    }
}

fn short(words: &str) -> String {
    let mut end = words.len().min(MOST_WORDS);
    while !words.is_char_boundary(end) {
        end -= 1;
    }
    words[..end].to_string()
}

/// The time for a game that has a clock, and how far this computer's own clock
/// is ahead of the one in Greenwich.
fn now() -> Value {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let since = since.unwrap_or_default();
    json!({
        "unix_ms": since.as_millis() as u64,
        "minutes_east": minutes_east(since.as_secs()),
    })
}

#[cfg(unix)]
fn minutes_east(seconds: u64) -> i64 {
    let seconds = i64::try_from(seconds).unwrap_or_default();
    // SAFETY: `localtime_r` writes only the one value it is given.
    unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        match libc::localtime_r(&seconds, &mut parts).is_null() {
            true => 0,
            false => parts.tm_gmtoff / 60,
        }
    }
}

#[cfg(not(unix))]
fn minutes_east(_: u64) -> i64 {
    0
}

// Where the worker runs.
#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod play_tests;

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::auth::r4_fixture::{store, HUMAN_ROOT, ID};
    use crate::auth::PrincipalKind;

    pub(crate) const GAME: &str =
        "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn saved(ending: &str, place: &str) -> String {
        format!("{LAUNCH_SAVED}{place}/{GAME}.{ending}")
    }

    fn code(answer: &Value) -> &str {
        let result = answer["result"]["code"].as_str();
        result.or(answer["code"].as_str()).unwrap_or("ok")
    }

    pub(crate) fn launch(dir: &Path, game: Option<&[u8]>) -> ViewerLaunch {
        store(dir, PrincipalKind::Human);
        let person = ResolvedPrincipalRoot::resolve(dir, dir, ID).unwrap();
        let root = |folder: &str| format!("{HUMAN_ROOT}/.AppData/LocalHost/GBA{folder}");
        let places = [("gba-emulator", root("")), ("gba-ucity", root("/ucity"))];
        ViewerLaunch {
            opened: game.map(|bytes| OpenedFile::of(bytes.to_vec())),
            saved: Some(SavedGames {
                dir: dir.to_path_buf(),
                person,
                places: places.map(|(name, root)| (name.to_string(), root)).into(),
            }),
        }
    }

    #[test]
    fn a_saved_game_has_the_checksum_of_its_game_and_one_of_four_endings() {
        for ending in ["sav", "ss1", "ss2", "ss3"] {
            let name = saved(ending, "gba-ucity");
            let file = format!("{GAME}.{ending}");
            assert_eq!(saved_name(&name), Some(("gba-ucity", file.as_str())));
        }
        for name in [
            saved("ss4", "gba-ucity"),
            saved("sav.bak", "gba-ucity"),
            saved("sav", ""),
            saved("sav", ".."),
            saved("sav", ".hidden"),
            saved("sav", "a/b"),
            saved("sav", "a%2Fb"),
            format!("{LAUNCH_SAVED}gba-ucity/{}.sav", &GAME[1..]),
            format!("{LAUNCH_SAVED}gba-ucity/{}.sav", GAME.to_uppercase()),
            format!("{LAUNCH_SAVED}gba-ucity/../x/{GAME}.sav"),
            format!("{LAUNCH_SAVED}{GAME}.sav"),
            "localhost://launch/saved".to_string(),
            LAUNCH_SAVED_PATTERN.to_string(),
        ] {
            assert_eq!(saved_name(&name), None, "{name}");
        }
    }

    #[test]
    fn a_start_gives_its_two_names_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let with = launch(dir.path(), Some(b"rom"));
        assert!(with.gives(LAUNCH_OPENED, Action::Read));
        assert!(with.gives(LAUNCH_SAVED_PATTERN, Action::Read));
        assert!(with.gives(LAUNCH_SAVED_PATTERN, Action::Write));
        for (resource, action) in [
            (LAUNCH_OPENED, Action::Write),
            (LAUNCH_SAVED_PATTERN, Action::Delete),
            (LAUNCH_SAVED_PATTERN, Action::Execute),
            ("localhost://launch/*", Action::Read),
            (LAUNCH_SAVED, Action::Read),
            (saved("sav", "gba-ucity").as_str(), Action::Read),
            ("localhost://launch/content/*", Action::Read),
        ] {
            assert!(!with.gives(resource, action), "{resource} {action}");
        }
        let without = ViewerLaunch {
            opened: None,
            saved: None,
        };
        assert!(!without.gives(LAUNCH_OPENED, Action::Read));
        assert!(!without.gives(LAUNCH_SAVED_PATTERN, Action::Read));
        let load = without.answer("load", &saved("sav", "gba-ucity"), &json!({}));
        assert_eq!(code(&load), "not_found");
        assert_eq!(
            code(&without.answer("read", LAUNCH_OPENED, &json!({}))),
            "not_found"
        );
    }

    #[test]
    fn a_game_is_read_in_parts_of_one_version() {
        let dir = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (0..=255).cycle().take(5_000).collect();
        let games = launch(dir.path(), Some(&bytes));
        let mut whole = Vec::new();
        loop {
            let asked = json!({ "offset": whole.len(), "length": 1_999 });
            let answer = games.answer("read", LAUNCH_OPENED, &asked);
            let data = &answer["result"]["data"];
            assert_eq!(data["revision"], hex::encode(Sha256::digest(&bytes)));
            let part = data["content"]["b64"].as_str().unwrap();
            let part = STANDARD.decode(part).unwrap();
            assert_eq!(data["size"], part.len());
            if part.is_empty() {
                break;
            }
            whole.extend(part);
        }
        assert_eq!(whole, bytes);
        for (asked, expected) in [
            (json!({ "offset": 0 }), "invalid"),
            (json!({ "max_bytes": 9 }), "invalid"),
            (
                json!({ "offset": 0, "length": 1, "if_revision": "old" }),
                "revision_conflict",
            ),
            (json!({ "offset": u64::MAX, "length": u64::MAX }), "ok"),
        ] {
            let answer = games.answer("read", LAUNCH_OPENED, &asked);
            assert_eq!(code(&answer), expected, "{asked}");
        }
        assert_eq!(
            code(&games.answer("keep", LAUNCH_OPENED, &json!({}))),
            "not_found"
        );
    }

    #[test]
    fn a_saved_game_goes_over_the_version_it_names_and_over_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let games = launch(dir.path(), None);
        for ending in ["sav", "ss2"] {
            let name = saved(ending, "gba-ucity");
            let keep = |bytes: &[u8], over: Value| {
                let content = STANDARD.encode(bytes);
                games.answer(
                    "keep",
                    &name,
                    &json!({ "content": content, "revision": over }),
                )
            };
            let load = || games.answer("load", &name, &json!({}))["result"]["data"].clone();
            assert_eq!(load(), json!({ "content": null }));
            let first = keep(b"one", Value::Null);
            let first = first["result"]["data"]["revision"].clone();
            assert_eq!(
                load(),
                json!({ "content": STANDARD.encode(b"one"), "revision": first })
            );
            // Another window saved meanwhile, as new or over an old version.
            assert_eq!(code(&keep(b"two", Value::Null)), "revision_conflict");
            let other = format!("\"{GAME}\"");
            assert_eq!(code(&keep(b"two", other.into())), "revision_conflict");
            assert_eq!(load()["content"], STANDARD.encode(b"one"));
            assert_eq!(code(&keep(b"two", first)), "ok");
            assert_eq!(load()["content"], STANDARD.encode(b"two"));
        }
    }

    #[test]
    fn what_the_page_kept_is_what_the_sealed_app_finds() {
        let dir = tempfile::tempdir().unwrap();
        let games = launch(dir.path(), None);
        let person = ResolvedPrincipalRoot::resolve(dir.path(), dir.path(), ID).unwrap();
        for (place, folder, ending) in [
            ("gba-ucity", "/ucity", "sav"),
            ("gba-ucity", "/ucity/states", "ss1"),
            ("gba-emulator", "", "sav"),
            ("gba-emulator", "/states", "ss3"),
        ] {
            // The address of the page's storage route.
            let uri = format!("{HUMAN_ROOT}/.AppData/LocalHost/GBA{folder}/{GAME}.{ending}");
            let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
            crate::auth::write_principal_root_object_if_revision_resolved(
                dir.path(),
                &person,
                &uri,
                &path,
                ending.as_bytes(),
                PrincipalRootObjectPrecondition::Absent,
            )
            .unwrap();
            let answer = games.answer("load", &saved(ending, place), &json!({}));
            let expected = crate::auth::principal_root_object_revision(ID, &uri, ending.as_bytes());
            let data = &answer["result"]["data"];
            assert_eq!(data["content"], STANDARD.encode(ending));
            assert_eq!(data["revision"], expected);
        }
    }

    #[test]
    fn a_save_that_says_too_little_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let games = launch(dir.path(), None);
        let name = saved("sav", "gba-emulator");
        let good = STANDARD.encode(b"one");
        for asked in [
            json!({}),
            json!({ "content": good }),
            json!({ "content": good, "revision": "" }),
            json!({ "content": good, "revision": "\"ab\"" }),
            json!({ "content": good, "revision": 4 }),
            json!({ "content": "%%%", "revision": null }),
            json!({ "content": "", "revision": null }),
            json!({ "content": [1, 2], "revision": null }),
            json!({ "content": STANDARD.encode(vec![0; MOST_SAVED + 1]), "revision": null }),
        ] {
            let answer = games.answer("keep", &name, &asked);
            assert_eq!(code(&answer), "invalid", "{}", asked["revision"]);
        }
        let there = games.answer("load", &name, &json!({}));
        assert_eq!(there["result"]["data"]["content"], Value::Null);
        // Games of a package that this start does not know are nowhere.
        for operation in ["load", "keep"] {
            let asked = json!({ "content": good, "revision": null });
            let answer = games.answer(operation, &saved("sav", "gba-nonogram"), &asked);
            assert_eq!(code(&answer), "not_found");
            assert_eq!(
                code(&games.answer(operation, "localhost://launch/saved/x", &asked)),
                "not_found"
            );
        }
        assert_eq!(code(&games.answer("read", &name, &json!({}))), "invalid");
    }

    #[test]
    fn a_link_in_the_folder_of_the_saved_games_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let games = launch(dir.path(), None);
        let uri = format!("{HUMAN_ROOT}/.AppData/LocalHost/GBA/{GAME}.sav");
        let path = rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(dir.path().join("secret"), b"secret").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), &path).unwrap();
        let answer = games.answer("load", &saved("sav", "gba-emulator"), &json!({}));
        assert_eq!(code(&answer), "unavailable");
        assert!(!answer.to_string().contains("secret"));
    }

    fn viewer() -> CapsuleManifest {
        let manifest = include_str!("../../../../capsules/gba-emulator/capsule.json");
        serde_json::from_str(manifest).unwrap()
    }

    #[test]
    fn the_app_that_ships_is_a_viewer_of_games_and_documents_is_none() {
        let manifest = viewer();
        manifest.validate().unwrap();
        assert!(is_game_viewer(&manifest));
        let documents = include_str!("../../../../capsules/documents/capsule.json");
        assert!(!is_game_viewer(&serde_json::from_str(documents).unwrap()));
        let mut other = manifest.clone();
        other.role = CapsuleRole::App;
        assert!(!is_game_viewer(&other));
        let mut other = manifest;
        other
            .asks
            .retain(|ask| ask.resource != LAUNCH_SAVED_PATTERN);
        assert!(!is_game_viewer(&other));
    }

    async fn prepared(data: &Path, opened: Option<Opened>, visitor: bool) -> (ViewerLaunch, Value) {
        let manifest = viewer();
        let opening = Opening {
            home_dir: data,
            registry: Arc::new(ProviderRegistry::new()),
            person: ID,
            visitor,
            viewer: &manifest,
        };
        let prepared = opening.with_games(opened).await.unwrap();
        (
            prepared.launch,
            serde_json::from_slice(&prepared.start).unwrap(),
        )
    }

    #[tokio::test]
    async fn an_installed_game_comes_with_its_name_its_checksum_and_its_place() {
        let home = crate::setup::release_closure_tests::signed_sealed_gba_home().await;
        store(&home.data, PrincipalKind::Human);
        let opened = Some(Opened::Installed("gba-nonogram".into()));
        let (launch, start) = prepared(&home.data, opened, false).await;
        assert_eq!(start["game"]["id"], "gba-nonogram");
        assert_eq!(start["game"]["name"], "Nonogram Advance");
        assert_eq!(start["game"]["saves"], "gba-nonogram");
        let expected = json!({"name": "nonogram.gba", "size": 3, "resource": LAUNCH_OPENED,
            "sha256": hex::encode(Sha256::digest(b"rom"))});
        assert_eq!(start["game"]["file"], expected);
        assert_eq!(start["games"].as_array().unwrap().len(), 1);
        assert_eq!(start["more"], 0);
        assert!(start["now"]["unix_ms"].as_u64().unwrap() > 1_700_000_000_000);
        assert!(start["now"]["minutes_east"].as_i64().unwrap().abs() <= 14 * 60);
        assert!(!start.to_string().contains(home.data.to_str().unwrap()));
        let saved = launch.saved.as_ref().unwrap();
        let games = format!("{HUMAN_ROOT}/.AppData/LocalHost/GBA");
        let nonogram = format!("{games}/nonogram");
        let places: Vec<_> = saved
            .places
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert_eq!(
            places,
            [
                ("gba-emulator", games.as_str()),
                ("gba-nonogram", &nonogram)
            ]
        );

        // Somebody who only looks around plays, and nothing is kept.
        let opened = Some(Opened::Installed("gba-nonogram".into()));
        let (launch, start) = prepared(&home.data, opened, true).await;
        assert_eq!(start["game"]["saves"], Value::Null);
        assert!(launch.gives(LAUNCH_OPENED, Action::Read));
        assert!(!launch.gives(LAUNCH_SAVED_PATTERN, Action::Read));
    }

    #[tokio::test]
    async fn a_changed_or_unknown_game_is_said_in_the_app() {
        let home = crate::setup::release_closure_tests::signed_sealed_gba_home().await;
        store(&home.data, PrincipalKind::Human);
        let game = home.data.join("capsules/gba-nonogram/nonogram.gba");
        std::fs::write(game, b"mor").unwrap();
        for name in ["gba-nonogram", "gba-emulator", "nowhere"] {
            let opened = Some(Opened::Installed(name.into()));
            let (launch, start) = prepared(&home.data, opened, false).await;
            assert_eq!(start["game"], Value::Null, "{name}");
            assert_eq!(
                start["problem"],
                "This game could not be opened. Get it again in Marketplace."
            );
            assert!(!launch.gives(LAUNCH_OPENED, Action::Read));
            assert!(launch.gives(LAUNCH_SAVED_PATTERN, Action::Write));
        }
        let opened = Some(Opened::Library(format!("{HUMAN_ROOT}/Documents/a.gba")));
        let (_, start) = prepared(&home.data, opened, false).await;
        assert!(start["problem"]
            .as_str()
            .unwrap()
            .contains("still in Library"));
    }

    #[tokio::test]
    async fn an_empty_home_opens_the_app_without_a_game() {
        let home = crate::setup::release_closure_tests::signed_sealed_gba_home().await;
        store(&home.data, PrincipalKind::Human);
        std::fs::remove_dir_all(home.data.join("capsules/gba-nonogram")).unwrap();
        let (launch, start) = prepared(&home.data, None, false).await;
        assert_eq!(
            (&start["games"], &start["game"]),
            (&json!([]), &Value::Null)
        );
        assert_eq!(start["problem"], Value::Null);
        assert!(launch.gives(LAUNCH_SAVED_PATTERN, Action::Write));
    }
}
