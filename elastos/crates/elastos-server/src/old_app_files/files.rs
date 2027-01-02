//! Where the old files are, whose they are, and how one gets to its new place.
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context as _, Result};
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_common::{AskAction, AuthorityBound};
use elastos_compute::providers::ComponentProvider;
use elastos_runtime::capability::{Action, RequestStatus, Settler};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::app_data::AppData;
use crate::resource_bridge::{handle_component_resource_request_with_launch, BridgeContext};

/// The folders of Home below which an app of 2.0.2 could write.
const HOME_PLACES: [&str; 6] = [
    "AppCapsules",
    "Local",
    "Local/SharedByLocalUsersAndBots",
    "Public",
    "MyWebSite",
    "ElastOS",
];
/// What Home itself keeps below them starts so, on a disk that may ignore capitals.
const HOMES_OWN: [&str; 3] = ["local/shared/", "elastos/system", "elastos/documents/"];
/// How often a request looks whether the one before it is done.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// The questions that are being asked, or whose files are on their way.
static TURNS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// One app asks once, also when it wants to read and to write at the same time.
struct Turn(String);

impl Drop for Turn {
    fn drop(&mut self) {
        turns().retain(|turn| *turn != self.0);
    }
}

fn turns() -> std::sync::MutexGuard<'static, Vec<String>> {
    TURNS.lock().unwrap_or_else(|broken| broken.into_inner())
}

/// What the person said to Home's question.
enum Said {
    Yes,
    No,
    /// Nobody said anything. That is no "no", so the app does not go on without its
    /// files. It hears this instead, and can ask again.
    Nothing(Value),
}

/// Whose files, and where they are and go.
#[derive(Clone)]
struct Homes {
    /// The Home, with its people and what 2.0.2 saved.
    home: PathBuf,
    /// The data folder of the Runtime that runs the installed apps.
    apps: PathBuf,
    principal_id: String,
    /// `localhost://Users/<person>`.
    root: String,
    app: AppData,
}

/// A file: a data folder, and the place in it.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    data: PathBuf,
    rel: PathBuf,
}

/// Both the old envelope and the Home's key were read, but the key did not open it.
#[derive(Debug)]
struct ClosedEnvelope;

impl std::fmt::Display for ClosedEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this file does not open")
    }
}

/// Answers one request of an installed app.
pub(crate) async fn answer(
    line: &str,
    ctx: BridgeContext,
    component: Option<&ComponentProvider>,
    app: Option<AppData>,
) -> Result<Value> {
    let bridge = handle_component_resource_request_with_launch;
    let Some((homes, asked)) = app.and_then(|app| Homes::of(&ctx, app, line)) else {
        return bridge(line, ctx, component).await;
    };
    let own = homes.app.own_place(&asked).is_some();
    let look = || {
        let (homes, asked) = (homes.clone(), asked.clone());
        let limits = ctx.manifest_capabilities.clone();
        blocking(move || match own {
            true => homes.that_open(homes.under_the_name(&limits)?),
            false => homes.at_the_address(&asked),
        })
    };
    // Not known is not the same as none: the app must not start anew.
    let unknown = |error: anyhow::Error| {
        let message = format!(
            say!("server.home_could_not_look_for_what_this_app_saved"),
            error = format!("{error:#}")
        );
        refusal(line, "unavailable", &message)
    };
    let updating = || {
        let message = say!("server.home_is_finishing_an_update_open_this_app");
        refusal(line, "unavailable", message)
    };
    let mut answer = None;
    if !own {
        match look().await? {
            Ok(files) if files.is_empty() => return bridge(line, ctx, component).await,
            Ok(_) if homes.may_still_go_back() => return Ok(updating()),
            Ok(_) => {}
            Err(error) => return Ok(unknown(error)),
        }
        // The app's own request names the address, so this is the question.
        let given = bridge(line, ctx.clone(), component).await?;
        if given["response"]["type"] != "capability_token" {
            return Ok(given);
        }
        answer = Some(given);
    }
    let Some(turn) = homes.turn(&ctx).await else {
        return Ok(refusal(line, "cancelled", "the activation was stopped"));
    };
    // The request before this one can have moved them.
    let mut files = match look().await? {
        Ok(files) => files,
        Err(error) => return Ok(unknown(error)),
    };
    if !files.is_empty() {
        if homes.may_still_go_back() {
            return Ok(updating());
        }
        if own {
            match homes.ask_the_person(&ctx, component).await? {
                Said::Yes => {}
                Said::No => files.clear(),
                Said::Nothing(mut heard) => {
                    heard["id"] = refusal(line, "", "")["id"].take();
                    return Ok(heard);
                }
            }
        }
        if let Err(error) = blocking(move || homes.take_for_app(files)).await? {
            return Ok(refusal(line, "unavailable", &error.to_string()));
        }
    }
    drop(turn);
    match answer {
        Some(answer) => Ok(answer),
        None => bridge(line, ctx, component).await,
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.context("the files of version 2.0.2 could not be looked at")
}

fn refusal(line: &str, code: &str, message: &str) -> Value {
    let sent: Value = serde_json::from_str(line.trim()).unwrap_or_default();
    json!({"id": sent["id"].as_u64().unwrap_or(0),
        "response": {"type": "error", "code": code, "message": message}})
}

impl Homes {
    /// Whose old files a request could be about. `None` when it is about none.
    fn of(ctx: &BridgeContext, app: AppData, line: &str) -> Option<(Self, String)> {
        // A visitor has nothing from before the visit.
        if ctx.stop.as_ref().is_some_and(|stop| stop.guest.is_some()) {
            return None;
        }
        let sent: Value = serde_json::from_str(line.trim()).ok()?;
        let request = &sent["request"];
        if request["type"] != "request_capability" {
            return None;
        }
        let apps = ctx.data_dir.clone()?;
        let home = crate::api::gateway::home_launch_auth_data_dir(&apps);
        let principal_id = ctx.principal_id.clone()?;
        let root = crate::auth::principal_stored_localhost_root(Some(&home), &principal_id).ok()?;
        if !root.starts_with("localhost://Users/") {
            return None;
        }
        let homes = Self {
            home,
            apps,
            principal_id,
            root,
            app,
        };
        Some((homes, request["resource"].as_str()?.to_owned()))
    }

    fn may_still_go_back(&self) -> bool {
        crate::update_controller::update_can_roll_back(&self.home)
            || crate::update_controller::claim_file_move_for_update(&self.home).is_err()
    }

    /// Waits until no other request asks about the same files. `None`: the app was
    /// stopped meanwhile.
    async fn turn(&self, ctx: &BridgeContext) -> Option<Turn> {
        let name = format!("{}\n{}", self.home.display(), self.question());
        loop {
            {
                let mut turns = turns();
                if !turns.contains(&name) {
                    turns.push(name.clone());
                    return Some(Turn(name));
                }
            }
            let stop = ctx.stop.as_ref();
            if let Some(stop) = stop.filter(|stop| stop.requested.load(Ordering::Acquire)) {
                stop.cancelled.store(true, Ordering::Release);
                return None;
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }

    /// Asks in Inbox, as an app's own request would.
    async fn ask_the_person(
        &self,
        ctx: &BridgeContext,
        component: Option<&ComponentProvider>,
    ) -> Result<Said> {
        // A no holds for this run of the app.
        if self.said_no(ctx).await {
            return Ok(Said::No);
        }
        let question = self.question();
        let mut asking = ctx.clone();
        asking.manifest_capabilities.push(AuthorityBound {
            resource: question.clone(),
            actions: Some(vec![AskAction::Read]),
        });
        let line = json!({"id": 0, "request": {"type": "request_capability",
            "resource": question, "action": "read", "reason": ""}})
        .to_string();
        let said = handle_component_resource_request_with_launch(&line, asking, component).await?;
        // The yes was for Home. The app gets no right to the old place.
        for request in ctx.pending_store.list_requests().await {
            let asked = request.session_id.as_str() == ctx.capsule_id
                && request.resource.as_str() == question
                && request.action == Action::Read;
            if let Some(token) = request.granted_token().filter(|_| asked) {
                let ended = ctx.capability_manager.revoke(*token.id(), "Home used it");
                let _ = ended.await;
            }
        }
        Ok(if said["response"]["type"] == "capability_token" {
            Said::Yes
        } else if self.said_no(ctx).await {
            Said::No
        } else {
            Said::Nothing(said)
        })
    }

    /// Whether the person, and not a rule or the end of a wait, said no in this run.
    async fn said_no(&self, ctx: &BridgeContext) -> bool {
        let question = self.question();
        let requests = ctx.pending_store.list_requests().await;
        requests.iter().any(|request| {
            let settled_by = match &request.status {
                RequestStatus::Denied { settled_by, .. } => settled_by,
                _ => return false,
            };
            request.session_id.as_str() == ctx.capsule_id
                && request.resource.as_str() == question
                && *settled_by == Settler::Shell
        })
    }

    /// The old folder, by an address that no app can ask for itself: Home leads each
    /// app's address to the folder of its publisher.
    fn question(&self) -> String {
        format!("{}/.AppData/{}/*", self.root, self.app.name)
    }

    /// The old files of an address that the owner may allow, and their new places.
    fn at_the_address(&self, asked: &str) -> Result<Vec<(Place, Place)>> {
        let address = asked.trim().trim_end_matches('*').trim_end_matches('/');
        let folder = rooted_localhost_fs_path(&self.home, address)
            .and_then(|path| Some(path.strip_prefix(&self.home).ok()?.to_path_buf()));
        let Some(folder) = folder.filter(|folder| {
            self.home != self.apps && HOME_PLACES.iter().any(|place| folder.starts_with(place))
        }) else {
            return Ok(Vec::new());
        };
        let place = |data: &Path, rel| Place {
            data: data.into(),
            rel,
        };
        let files = files_below(&self.home, &folder)?.into_iter();
        Ok(files
            .map(|rel| (place(&self.home, rel.clone()), place(&self.apps, rel)))
            .collect())
    }

    /// The old files of an app with this name, and their places in its folder now. A
    /// folder that this app still asks for by its address (`limits`) stays there.
    fn under_the_name(&self, limits: &[AuthorityBound]) -> Result<Vec<(Place, Place)>> {
        let name = self.app.name.as_str();
        let own = format!("{}/.AppData/{name}", self.root);
        let rel = |address: &str| PathBuf::from(address.trim_start_matches("localhost://"));
        let Ok(new) = self.app.own_address(&own).map(|address| rel(&address)) else {
            return Ok(Vec::new());
        };
        // The Runtime of the apps keeps the files of a person without protection.
        let keeps = match self.is_protected()? {
            true => &self.home,
            false => &self.apps,
        };
        // An app that Home itself opened kept its files with the Runtime of the apps.
        let mut folders = vec![(&self.home, rel(&own)), (&self.apps, rel(&own))];
        if self.home == self.apps {
            folders.pop();
        }
        // The others belong to the Home, so only its owner can give them away.
        if self.is_the_owner() {
            for place in HOME_PLACES {
                let address = format!("localhost://{place}/{name}/a");
                let still = |limit: &AuthorityBound| {
                    crate::principal_did::covers(&limit.resource, &address)
                };
                if !limits.iter().any(still) {
                    folders.push((&self.home, Path::new(place).join(name)));
                }
            }
        }
        let mut found = Vec::new();
        for (data, folder) in folders {
            if !has_this_name(data, &folder)? {
                continue;
            }
            for old in files_below(data, &folder)? {
                if let Ok(inside) = old.strip_prefix(&folder) {
                    if inside.as_os_str().is_empty() {
                        continue;
                    }
                    let place = Place {
                        data: keeps.clone(),
                        rel: new.join(inside),
                    };
                    let data = data.clone();
                    found.push((Place { data, rel: old }, place));
                }
            }
        }
        Ok(found)
    }

    /// All of them when one opens, and otherwise none: the person is not asked about
    /// files that nobody can read, again and again.
    fn that_open(&self, files: Vec<(Place, Place)>) -> Result<Vec<(Place, Place)>> {
        let mut unknown = None;
        for (old, _) in &files {
            match self.read(old) {
                Ok(_) => return Ok(files),
                Err(error) if is_unreadable(&error) => {
                    let named = error.context(format!("{} cannot be read", old.rel.display()));
                    unknown.get_or_insert(named);
                }
                Err(_) => {}
            }
        }
        match unknown {
            Some(error) => Err(error),
            None => Ok(Vec::new()),
        }
    }

    fn is_protected(&self) -> Result<bool> {
        let (home, person) = (&self.home, &self.principal_id);
        let protection = crate::auth::load_principal_root_protection(home, person, &self.root)?;
        Ok(protection.is_some())
    }

    fn is_the_owner(&self) -> bool {
        crate::auth::stored_principal_record(&self.home, &self.principal_id)
            .is_ok_and(|person| person.is_some_and(|it| it.role == ADMIN))
    }

    /// The app gets its folder only after a complete move. Tell it how to
    /// retry without revealing the names or contents of the remaining files.
    fn take_for_app(&self, files: Vec<(Place, Place)>) -> Result<()> {
        match self.take(files) {
            Ok(0) => Ok(()),
            Ok(_) => anyhow::bail!(say!("server.some_old_app_files_could_not_be_read")),
            Err(error) => anyhow::bail!(
                say!("server.home_could_not_take_over_what_this_app_saved"),
                error = format!("{error:#}")
            ),
        }
    }

    /// Moves each file. One that does not open stays, and so does what is left when
    /// the new place cannot be written: then the answer is an error.
    fn take(&self, files: Vec<(Place, Place)>) -> Result<usize> {
        let _still = crate::update_controller::claim_file_move_for_update(&self.home)?;
        remove_named_halves(&files)?;
        let mut cleaned = BTreeSet::new();
        let mut left = 0;
        for (old, new) in files {
            let bytes = match self.read(&old) {
                Ok(bytes) => bytes,
                // A shared address can also hold another Home's files. Leave
                // those untouched. Missing files and key reads still need a retry.
                Err(error) if old.rel == new.rel && error.is::<ClosedEnvelope>() => continue,
                Err(_) => {
                    left += 1;
                    continue;
                }
            };
            let mut place = new;
            let mut number = 1;
            loop {
                if let Err(error) = fs::symlink_metadata(place.path()) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        return Err(error.into());
                    }
                    place.remove_unnamed_halves(&mut cleaned)?;
                    self.write(&place, &bytes)?;
                    let again = self.read(&place)?;
                    anyhow::ensure!(again == bytes, "a file was not saved whole");
                    break;
                }
                // A stop after the write leaves both. Another file keeps its name.
                if self.read(&place).is_ok_and(|there| there == bytes) {
                    break;
                }
                place = place.beside(number);
                number += 1;
            }
            old.remove()?;
        }
        Ok(left)
    }

    /// A protected person's file in the Home is sealed for its address. Each other
    /// one is sealed for its data folder, by the key of 2.0.2 or of now, or plain.
    fn read(&self, place: &Place) -> Result<Zeroizing<Vec<u8>>> {
        let path = place.path();
        crate::auth::ensure_no_symlink_components(&place.data, &path)?;
        let raw = fs::read(&path)?;
        let device_key = || elastos_identity::load_existing_device_key(&place.data);
        if localhost_provider::header_is_file_key_envelope(&raw) {
            let key = crate::crypto::localhost_file_key(&*device_key()?)?;
            let bytes = match localhost_provider::read_sealed_localhost_file(&key, &path, "a file")
            {
                Err(error)
                    if error.raw_os_error().is_none()
                        && error.kind() == std::io::ErrorKind::InvalidData =>
                {
                    return Err(error).context(ClosedEnvelope);
                }
                result => result?,
            };
            return Ok(Zeroizing::new(bytes));
        }
        if localhost_provider::is_encrypted_envelope(&raw) {
            let bytes =
                localhost_provider::decrypt_bytes(&*device_key()?, &raw).context(ClosedEnvelope)?;
            return Ok(Zeroizing::new(bytes));
        }
        if place.data == self.home && place.rel.starts_with("Users") {
            let (home, person) = (&self.home, &self.principal_id);
            let address = place.address()?;
            let opened =
                crate::auth::read_principal_root_object(home, person, &self.root, &address, &path);
            if let Ok(bytes) = opened {
                return Ok(Zeroizing::new(bytes));
            }
        }
        // An object of a person that did not open is not a plain file.
        let object: Option<Value> = serde_json::from_slice(&raw).ok();
        let sealed = object.is_some_and(|it| it["schema"] == OBJECT_SCHEMA);
        anyhow::ensure!(!sealed, "this file does not open");
        Ok(Zeroizing::new(raw))
    }

    fn write(&self, place: &Place, bytes: &[u8]) -> Result<()> {
        let path = place.path();
        let folder = path.parent().context("no folder")?;
        crate::auth::ensure_no_symlink_components(&place.data, folder)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        if place.data == self.home && place.rel.starts_with("Users") {
            let (home, person) = (&self.home, &self.principal_id);
            let address = place.address()?;
            return crate::auth::write_principal_root_object(
                home, person, &self.root, &address, &path, bytes,
            );
        }
        let key = elastos_identity::load_existing_device_key(&place.data)?;
        let key = crate::crypto::localhost_file_key(&key)?;
        let sealed = localhost_provider::encrypt_file_key_bytes(&key, bytes)?;
        Ok(elastos_common::durable_file::replace(
            &path,
            &sealed,
            Some(0o600),
        )?)
    }
}

const ADMIN: crate::auth::RuntimePrincipalRole = crate::auth::RuntimePrincipalRole::Admin;
const OBJECT_SCHEMA: &str = crate::auth::PRINCIPAL_ROOT_OBJECT_SCHEMA;

impl Place {
    fn path(&self) -> PathBuf {
        self.data.join(&self.rel)
    }

    fn address(&self) -> Result<String> {
        let rel = self.rel.to_str().context("a name that no address has")?;
        Ok(format!("localhost://{rel}"))
    }

    /// `list` and `.txt`, also of `list (2.0.2) 2.txt`.
    fn stem_and_end(&self) -> (String, String) {
        let name = self.rel.file_name().unwrap_or_default().to_string_lossy();
        let (stem, end) = match name.rsplit_once('.') {
            Some((stem, end)) if !stem.is_empty() => (stem, format!(".{end}")),
            _ => (&*name, String::new()),
        };
        let stem = stem.rsplit_once(" (2.0.2)").map_or(stem, |(stem, _)| stem);
        (stem.to_owned(), end)
    }

    /// Whether a file of this name can be this one, or the one beside it.
    fn goes_to(&self, name: &str) -> bool {
        let (stem, end) = self.stem_and_end();
        let between = name
            .strip_prefix(&stem)
            .and_then(|it| it.strip_suffix(&end));
        between.is_some_and(|it| it.is_empty() || it.starts_with(" (2.0.2)"))
    }

    /// `list.txt` becomes `list (2.0.2).txt`, and then `list (2.0.2) 2.txt`.
    fn beside(&self, number: usize) -> Self {
        let (stem, end) = self.stem_and_end();
        let count = match number {
            1 => String::new(),
            number => format!(" {number}"),
        };
        Self {
            data: self.data.clone(),
            rel: self
                .rel
                .with_file_name(format!("{stem} (2.0.2){count}{end}")),
        }
    }

    /// Only the final, unused name tells us whether the temporary file omitted
    /// its target. A numbered copy can cross the limit even when the original fits.
    fn remove_unnamed_halves(&self, cleaned: &mut BTreeSet<PathBuf>) -> Result<()> {
        if self.rel.file_name().is_none_or(|name| name.len() <= 200) {
            return Ok(());
        }
        let path = self.path();
        let folder = path.parent().context("no folder")?;
        if cleaned.insert(folder.to_owned()) {
            crate::auth::ensure_no_symlink_components(&self.data, folder)?;
            if folder.is_dir() {
                elastos_common::durable_file::remove_leftovers_of(folder, str::is_empty)?;
            }
        }
        Ok(())
    }

    /// The file, and each folder above it that is empty then.
    fn remove(&self) -> Result<()> {
        fs::remove_file(self.path())?;
        let mut folder = self.rel.parent();
        while let Some(rel) = folder {
            let path = self.data.join(rel);
            fs::File::open(&path)?.sync_all()?;
            let stays =
                rel.ends_with(".AppData") || HOME_PLACES.iter().any(|it| rel == Path::new(it));
            if stays || fs::remove_dir(&path).is_err() {
                break;
            }
            folder = rel.parent();
        }
        Ok(())
    }
}

/// A move that was cut off can leave half a file, under a hidden name beside its new
/// place. An app that lists its folder would see it.
fn remove_named_halves(files: &[(Place, Place)]) -> Result<()> {
    let mut folders = std::collections::BTreeMap::<_, Vec<&Place>>::new();
    for (_, new) in files {
        if let Some(folder) = new.path().parent() {
            folders.entry(folder.to_owned()).or_default().push(new);
        }
    }
    for (folder, places) in folders {
        crate::auth::ensure_no_symlink_components(&places[0].data, &folder)?;
        if folder.is_dir() {
            elastos_common::durable_file::remove_leftovers_of(&folder, |name| {
                !name.is_empty()
                    && !folder.join(name).exists()
                    && places.iter().any(|place| place.goes_to(name))
            })?;
        }
    }
    Ok(())
}

/// The disk did not give the bytes. A file that is gone, or that no key here opens,
/// is something else.
fn is_unreadable(error: &anyhow::Error) -> bool {
    let from_disk = error.downcast_ref::<std::io::Error>();
    from_disk.is_some_and(|error| {
        error.raw_os_error().is_some() && error.kind() != std::io::ErrorKind::NotFound
    })
}

/// A disk can take "Notes" and "notes" for one name. Two apps do not.
fn has_this_name(data: &Path, folder: &Path) -> Result<bool> {
    let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
        return Ok(false);
    };
    let names = match fs::read_dir(data.join(parent)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        names => names.with_context(|| format!("{} cannot be read", parent.display()))?,
    };
    for it in names {
        let it = it?;
        if it.file_name() == *name {
            return Ok(it.file_type()?.is_dir());
        }
    }
    Ok(false)
}

/// The files at or below `rel`, without Home's own and without links. `Public` and
/// `MyWebSite` also hold the person's own plain files, which no app saved.
fn files_below(data: &Path, rel: &Path) -> Result<Vec<PathBuf>> {
    fn walk(data: &Path, rel: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
        let place = format!("{}/", rel.to_string_lossy().to_lowercase());
        if HOMES_OWN.iter().any(|own| place.starts_with(own)) {
            return Ok(());
        }
        let path = data.join(rel);
        let kind = fs::symlink_metadata(&path)?.file_type();
        if kind.is_dir() {
            let mut names = fs::read_dir(&path)?.collect::<std::io::Result<Vec<_>>>()?;
            names.sort_by_key(|entry| entry.file_name());
            for entry in names {
                walk(data, &rel.join(entry.file_name()), found)?;
            }
        } else if kind.is_file() {
            let shared = ["Public", "MyWebSite"].iter().any(|it| rel.starts_with(it));
            // Files that a save was cut off in have such a name, and nobody reads them.
            let name = rel.file_name().unwrap_or(OsStr::new("")).to_string_lossy();
            let half = name.starts_with('.') && name.ends_with(".tmp");
            if !half && (!shared || is_sealed(&path)?) {
                found.push(rel.to_path_buf());
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    if rel
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
        && crate::auth::ensure_no_symlink_components(data, &data.join(rel)).is_ok()
        && data.join(rel).try_exists()?
    {
        walk(data, rel, &mut found).with_context(|| format!("{} cannot be read", rel.display()))?;
    }
    Ok(found)
}

fn is_sealed(path: &Path) -> std::io::Result<bool> {
    let mut head = Vec::new();
    fs::File::open(path)?.take(64).read_to_end(&mut head)?;
    Ok(localhost_provider::header_is_file_key_envelope(&head)
        || localhost_provider::header_is_device_key_envelope(&head))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth;
    use elastos_common::localhost::parse_localhost_uri;

    const PERSON: &str = "did:key:z6MkOldAppFiles";
    const TEXT: &[u8] = b"milk, bread and a birthday cake";

    struct Two {
        _root: tempfile::TempDir,
        homes: Homes,
        limits: Vec<AuthorityBound>,
    }

    impl Two {
        /// The Home of a person who has (`kit`) saved a Recovery Kit, and the Runtime
        /// of its apps.
        fn new(kit: bool, owner: bool) -> Self {
            let root = tempfile::tempdir().unwrap();
            let top = fs::canonicalize(root.path()).unwrap();
            let (home, apps) = (top.join("home"), top.join("apps"));
            for data in [&home, &apps] {
                fs::create_dir(data).unwrap();
                elastos_common::localhost::ensure_file_backed_roots(data).unwrap();
                elastos_identity::load_or_create_device_key(data).unwrap();
            }
            auth::store_test_human_principal(&home, PERSON);
            if owner {
                let mut state = auth::load_auth_state(&home).unwrap();
                state.principals[0].role = ADMIN;
                auth::save_auth_state(&home, &state, None).unwrap();
            }
            if kit {
                auth::store_test_principal_root_protection(&home, PERSON);
            }
            let homes = Homes {
                home,
                apps,
                principal_id: PERSON.into(),
                root: auth::principal_localhost_root(PERSON),
                app: AppData::new("did:key:zMaker", "notes"),
            };
            let limits = Vec::new();
            Self {
                _root: root,
                homes,
                limits,
            }
        }

        /// As 2.0.2 saved a file of an address outside a protected folder.
        fn save_old(&self, data: &Path, rel: &str, bytes: &[u8]) {
            let key = elastos_identity::load_existing_device_key(data).unwrap();
            let path = data.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                path,
                localhost_provider::encrypt_bytes(&key, bytes).unwrap(),
            )
            .unwrap();
        }

        /// As 2.0.2 saved a file in the folder of a person with a Recovery Kit.
        fn save_protected(&self, rel: &str, bytes: &[u8]) {
            let homes = &self.homes;
            let uri = format!("{}/{rel}", homes.root);
            let path = rooted_localhost_fs_path(&homes.home, &uri).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let (home, root) = (&homes.home, &homes.root);
            auth::write_principal_root_object(home, PERSON, root, &uri, &path, bytes).unwrap();
        }

        /// Every file of the app's own folder, by its name in it.
        fn own_files(&self) -> Vec<(String, Vec<u8>)> {
            let homes = &self.homes;
            let own = format!("{}/.AppData/notes", homes.root);
            let own = homes.app.own_address(&own).unwrap();
            let own = PathBuf::from(own.trim_start_matches("localhost://"));
            let mut found = Vec::new();
            // The Home and the Runtime of its apps, which can be the same.
            for data in std::collections::BTreeSet::from([&homes.home, &homes.apps]) {
                for rel in files_below(data, &own).unwrap() {
                    let name = rel.strip_prefix(&own).unwrap().to_str().unwrap().to_owned();
                    let place = Place {
                        data: data.clone(),
                        rel,
                    };
                    found.push((name, homes.read(&place).unwrap().to_vec()));
                }
            }
            found
        }

        fn take_own(&self) {
            let files = self.homes.under_the_name(&self.limits).unwrap();
            self.homes.take(files).unwrap();
        }
    }

    fn named(files: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
        let owned = files.iter();
        owned
            .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec()))
            .collect()
    }

    /// Not known is not the same as none: the app would start anew.
    #[test]
    fn a_folder_that_cannot_be_read_is_an_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let two = Two::new(true, true);
        two.save_old(&two.homes.home, "AppCapsules/notes/list.txt", TEXT);
        let folder = two.homes.home.join("AppCapsules/notes");
        let rights = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        rights(0o000);
        let looked = two.homes.under_the_name(&[]);
        rights(0o700);
        let error = format!("{:#}", looked.unwrap_err());
        assert!(
            error.contains("AppCapsules/notes cannot be read"),
            "{error}"
        );
        assert_eq!(two.homes.under_the_name(&[]).unwrap().len(), 1);
    }

    /// Nobody is asked about files that no key opens, and one that the disk does not
    /// give is not one of them.
    #[test]
    fn only_files_that_open_are_asked_about() {
        use std::os::unix::fs::PermissionsExt as _;
        let two = Two::new(true, true);
        let folder = two.homes.home.join("AppCapsules/notes");
        two.save_old(&two.homes.apps, "AppCapsules/notes/x", TEXT);
        fs::create_dir_all(&folder).unwrap();
        fs::rename(
            two.homes.apps.join("AppCapsules/notes/x"),
            folder.join("a.txt"),
        )
        .unwrap();
        let look = || two.homes.that_open(two.homes.under_the_name(&[]).unwrap());
        assert_eq!(two.homes.under_the_name(&[]).unwrap().len(), 1);
        assert_eq!(look().unwrap(), []);

        two.save_old(&two.homes.home, "AppCapsules/notes/b.txt", TEXT);
        assert_eq!(look().unwrap().len(), 2);
        let good = folder.join("b.txt");
        fs::set_permissions(&good, fs::Permissions::from_mode(0o000)).unwrap();
        let error = format!("{:#}", look().unwrap_err());
        assert!(
            error.contains("AppCapsules/notes/b.txt cannot be read"),
            "{error}"
        );
    }

    /// Wherever 2.0.2 put the files of an app with this name, they open in the folder
    /// that the app has now, for a person with a Recovery Kit and for one without.
    #[test]
    fn the_files_of_every_old_place_open_in_the_apps_own_folder() {
        let picture: Vec<u8> = (0..70_000u32).map(|n| (n % 251) as u8).collect();
        for kit in [false, true] {
            for place in [
                "person",
                "person before the kit",
                "apps",
                "AppCapsules",
                "Local",
                "Local/SharedByLocalUsersAndBots",
                "Public",
                "MyWebSite",
                "ElastOS",
            ] {
                let two = Two::new(kit, true);
                let person = two.homes.root.trim_start_matches("localhost://").to_owned();
                for (name, bytes) in [("list.txt", TEXT), ("a/b/Zürich.bin", &picture)] {
                    let own = format!("{person}/.AppData/notes/{name}");
                    match place {
                        "person" if kit => {
                            two.save_protected(&format!(".AppData/notes/{name}"), bytes)
                        }
                        "person" | "person before the kit" => {
                            two.save_old(&two.homes.home, &own, bytes)
                        }
                        "apps" => two.save_old(&two.homes.apps, &own, bytes),
                        place => {
                            two.save_old(&two.homes.home, &format!("{place}/notes/{name}"), bytes)
                        }
                    }
                }
                two.take_own();
                let expected = named(&[("a/b/Zürich.bin", &picture), ("list.txt", TEXT)]);
                assert_eq!(two.own_files(), expected, "{place}, kit {kit}");
                assert!(
                    two.homes.under_the_name(&two.limits).unwrap().is_empty(),
                    "{place}"
                );
                // Nothing is left of the old folder, and Home's own ones are there.
                let old = [&two.homes.home, &two.homes.apps];
                let gone = |rel: &str| old.iter().all(|data| !data.join(rel).exists());
                assert!(gone(&format!("{person}/.AppData/notes")), "{place}");
                assert!(gone(&format!("{place}/notes")), "{place}");
                assert!(two.homes.home.join("AppCapsules").exists());
            }
        }
    }

    /// The files of the Home are its owner's to give. A guest's app gets the guest's.
    #[test]
    fn only_the_owner_gives_away_what_belongs_to_the_home() {
        let two = Two::new(true, false);
        two.save_old(&two.homes.home, "AppCapsules/notes/of-the-home.txt", TEXT);
        two.save_protected(".AppData/notes/of-the-guest.txt", TEXT);
        two.take_own();
        assert_eq!(two.own_files(), named(&[("of-the-guest.txt", TEXT)]));
        assert!(two
            .homes
            .home
            .join("AppCapsules/notes/of-the-home.txt")
            .exists());
    }

    /// A folder with the app's name that holds something else is not taken: Home's own,
    /// a page of the person's website, another app's, and one that the app still asks
    /// for by its address.
    #[test]
    fn what_no_app_of_this_name_saved_stays() {
        let mut two = Two::new(true, true);
        let home = two.homes.home.clone();
        fs::create_dir_all(home.join("MyWebSite/notes")).unwrap();
        fs::write(home.join("MyWebSite/notes/index.html"), "<h1>mine</h1>").unwrap();
        two.save_old(&home, "Local/notes/shared.txt", TEXT);
        two.save_old(&home, "AppCapsules/notes2/a.txt", TEXT);
        two.save_protected(".AppData/ElastOS/Home/a.json", TEXT);
        std::os::unix::fs::symlink(home.join("identity"), home.join("AppCapsules/notes")).unwrap();
        two.limits = vec![AuthorityBound {
            resource: "localhost://Local/notes/*".into(),
            actions: None,
        }];
        assert_eq!(two.homes.under_the_name(&two.limits).unwrap(), []);
        for app in ["System", "systemservices", "documents"] {
            two.homes.app = AppData::new("did:key:zMaker", app);
            let folder = format!("ElastOS/{app}/secret.txt");
            two.save_old(&home, &folder, TEXT);
            assert_eq!(two.homes.under_the_name(&[]).unwrap(), [], "{app}");
        }
        two.homes.app = AppData::new("did:key:zMaker", "Shared");
        two.save_old(&home, "Local/Shared/System/a.json", TEXT);
        assert_eq!(two.homes.under_the_name(&[]).unwrap(), []);
    }

    /// The same address: the files go to the Runtime of the apps, sealed for it.
    #[test]
    fn an_address_opens_the_files_that_were_saved_under_it() {
        for (asked, rel) in [
            (
                "localhost://AppCapsules/my-data/*",
                "AppCapsules/my-data/a/list.txt",
            ),
            (
                "localhost://AppCapsules/my-data/a/list.txt",
                "AppCapsules/my-data/a/list.txt",
            ),
            ("localhost://Local/*", "Local/list.txt"),
            ("localhost://Public/lists/*", "Public/lists/list.txt"),
        ] {
            let two = Two::new(true, true);
            let homes = &two.homes;
            two.save_old(&homes.home, rel, TEXT);
            two.save_old(
                &homes.home,
                "Local/Shared/System/Wallet/policy.json",
                b"Home's",
            );
            fs::write(homes.home.join("Public/page.html"), "the person's").unwrap();
            homes.take(homes.at_the_address(asked).unwrap()).unwrap();
            let bytes = fs::read(homes.apps.join(rel)).unwrap();
            assert!(
                localhost_provider::header_is_file_key_envelope(&bytes),
                "{asked}"
            );
            let place = Place {
                data: homes.apps.clone(),
                rel: rel.into(),
            };
            assert_eq!(&homes.read(&place).unwrap()[..], TEXT);
            assert!(!homes.home.join(rel).exists());
            assert!(homes
                .home
                .join("Local/Shared/System/Wallet/policy.json")
                .exists());
            assert!(homes.home.join("Public/page.html").exists());
        }
        let two = Two::new(true, true);
        two.save_old(&two.homes.home, "ElastOS/System/Auth/a.json", TEXT);
        for asked in [
            "localhost://ElastOS/*",
            "localhost://ElastOS/System/*",
            "localhost://Users/*",
            "localhost://Local/../ElastOS/*",
            "elastos://notes/*",
            "",
            "localhost://",
        ] {
            assert_eq!(two.homes.at_the_address(asked).unwrap(), [], "{asked}");
        }
    }

    /// The power goes after each step of the move. The next time finishes it, and no
    /// moment has the file nowhere.
    #[test]
    fn a_stop_at_any_step_loses_no_file_and_the_next_time_goes_on() {
        use elastos_common::durable_file::stop_after;
        for kit in [false, true] {
            for steps in 0.. {
                assert!(steps < 60, "the move has no place to stop it");
                let two = Two::new(kit, true);
                two.save_old(&two.homes.home, "AppCapsules/notes/one.txt", b"one");
                two.save_old(&two.homes.home, "AppCapsules/notes/two.txt", b"two");
                let files = two.homes.under_the_name(&[]).unwrap();
                let done = stop_after(steps, || two.homes.take(files));
                let whole = |two: &Two| {
                    let left = two.homes.under_the_name(&[]).unwrap();
                    let left = left
                        .iter()
                        .map(|(old, _)| two.homes.read(old).unwrap().to_vec());
                    let mut all: Vec<_> = two
                        .own_files()
                        .into_iter()
                        .map(|it| it.1)
                        .chain(left)
                        .collect();
                    all.sort();
                    all.dedup();
                    all
                };
                assert_eq!(
                    whole(&two),
                    [b"one".to_vec(), b"two".to_vec()],
                    "step {steps}"
                );
                // Half a file of the app itself is none of ours.
                let new = two
                    .homes
                    .app
                    .own_address(&format!("{}/.AppData/notes", two.homes.root));
                let new = PathBuf::from(new.unwrap().trim_start_matches("localhost://"));
                let new = [&two.homes.home, &two.homes.apps].map(|data| data.join(&new));
                let half = ".mine.txt.0123456789abcdef.tmp";
                for folder in new.iter().filter(|folder| folder.is_dir()) {
                    fs::write(folder.join(half), "").unwrap();
                }
                two.take_own();
                for item in new.iter().flat_map(fs::read_dir).flatten() {
                    let name = item.unwrap().file_name();
                    let name = name.to_str().unwrap();
                    assert!(!name.ends_with(".tmp") || name == half, "{steps}: {name}");
                }
                let expected = named(&[("one.txt", b"one"), ("two.txt", b"two")]);
                assert_eq!(two.own_files(), expected, "step {steps}, kit {kit}");
                if let Some(done) = done {
                    done.unwrap();
                    assert!(steps > 4);
                    break;
                }
            }
        }
    }

    /// The app already has files of these names. Both stay.
    #[test]
    fn an_old_file_never_replaces_another_one() {
        let two = Two::new(true, true);
        let homes = &two.homes;
        for (place, text) in [("AppCapsules", "a"), ("Local", "b"), ("Public", "c")] {
            two.save_old(
                &homes.home,
                &format!("{place}/notes/list.txt"),
                text.as_bytes(),
            );
            two.save_old(&homes.home, &format!("{place}/notes/README"), b"same");
        }
        let new = homes
            .app
            .own_address(&format!("{}/.AppData/notes/list.txt", homes.root))
            .unwrap();
        let inside = new.strip_prefix(&format!("{}/", homes.root)).unwrap();
        two.save_protected(inside, b"written now");
        two.take_own();
        let expected = named(&[
            ("README", b"same"),
            ("list (2.0.2) 2.txt", b"b"),
            ("list (2.0.2) 3.txt", b"c"),
            ("list (2.0.2).txt", b"a"),
            ("list.txt", b"written now"),
        ]);
        assert_eq!(two.own_files(), expected);
    }

    /// One file that does not open keeps its place, and the others go.
    #[test]
    fn a_file_that_does_not_open_stays_where_it_is() {
        let two = Two::new(true, true);
        let (homes, home) = (&two.homes, &two.homes.home);
        two.save_old(home, "AppCapsules/notes/good.txt", TEXT);
        two.save_old(&homes.apps, "AppCapsules/notes/x", TEXT);
        // Sealed with another key.
        fs::rename(
            homes.apps.join("AppCapsules/notes/x"),
            home.join("AppCapsules/notes/bad.txt"),
        )
        .unwrap();
        // Sealed for another address.
        two.save_protected(".AppData/other/moved.txt", TEXT);
        let person = home.join(homes.root.trim_start_matches("localhost://"));
        fs::create_dir_all(person.join(".AppData/notes")).unwrap();
        fs::rename(
            person.join(".AppData/other/moved.txt"),
            person.join(".AppData/notes/moved.txt"),
        )
        .unwrap();
        let (bad, moved) = (
            home.join("AppCapsules/notes/bad.txt"),
            person.join(".AppData/notes/moved.txt"),
        );
        let before = [fs::read(&bad).unwrap(), fs::read(&moved).unwrap()];
        let files = homes.under_the_name(&[]).unwrap();
        let error = homes.take_for_app(files).unwrap_err();
        assert!(error.to_string().contains("Open the app again"), "{error}");
        assert_eq!(two.own_files(), named(&[("good.txt", TEXT)]));
        assert_eq!([fs::read(bad).unwrap(), fs::read(moved).unwrap()], before);
    }

    #[test]
    fn a_foreign_file_at_an_address_stays_without_blocking_the_app() {
        let two = Two::new(false, true);
        let homes = &two.homes;
        let asked = "localhost://AppCapsules/my-data/*";
        let foreign = "AppCapsules/my-data/foreign.txt";
        let good = "AppCapsules/my-data/list.txt";
        two.save_old(&homes.home, good, TEXT);
        two.save_old(&homes.apps, foreign, b"another Home");
        let closed = homes.home.join(foreign);
        fs::rename(homes.apps.join(foreign), &closed).unwrap();
        let before = fs::read(&closed).unwrap();
        let foreign_v2 = Place {
            data: homes.apps.clone(),
            rel: "AppCapsules/my-data/foreign-v2.txt".into(),
        };
        homes.write(&foreign_v2, b"another Home").unwrap();
        let closed_v2 = homes.home.join(&foreign_v2.rel);
        fs::rename(foreign_v2.path(), &closed_v2).unwrap();
        let before_v2 = fs::read(&closed_v2).unwrap();
        assert!(localhost_provider::header_is_file_key_envelope(&before_v2));
        let look = || homes.at_the_address(asked).unwrap();
        let files = look();
        assert_eq!(files.len(), 3);
        let saved = Place {
            data: homes.apps.clone(),
            rel: good.into(),
        };
        let held = homes.home.join("held");
        fs::rename(homes.home.join(good), &held).unwrap();
        let error = homes.take_for_app(files.clone()).unwrap_err();
        assert!(error.to_string().contains("Open the app again"), "{error}");
        fs::rename(held, homes.home.join(good)).unwrap();
        homes.take_for_app(files).unwrap();
        assert_eq!(homes.read(&saved).unwrap().as_slice(), TEXT);
        assert!(!homes.home.join(good).exists());
        // A later request finds only the closed files.
        homes.take_for_app(look()).unwrap();
        assert_eq!(fs::read(closed).unwrap(), before);
        assert!(!homes.apps.join(foreign).exists());
        assert_eq!(fs::read(closed_v2).unwrap(), before_v2);
        assert!(!foreign_v2.path().exists());
    }

    #[test]
    fn an_incomplete_move_reports_a_retry_and_resumes_with_the_remaining_file() {
        let two = Two::new(false, true);
        let homes = &two.homes;
        let second = "AppCapsules/notes/second.txt";
        two.save_old(&homes.home, "AppCapsules/notes/first.txt", TEXT);
        two.save_old(&homes.home, second, b"second");
        let files = homes.under_the_name(&[]).unwrap();
        // The disk stops supplying one file after the list was made.
        let path = homes.home.join(second);
        let held = homes.home.join("held");
        fs::rename(&path, &held).unwrap();
        let error = homes.take_for_app(files).unwrap_err();
        assert!(error.to_string().contains("Open the app again"), "{error}");
        assert_eq!(two.own_files(), named(&[("first.txt", TEXT)]));
        // An emptied folder is gone with its last file, so the disk brings both back.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::rename(held, path).unwrap();
        homes
            .take_for_app(homes.under_the_name(&[]).unwrap())
            .unwrap();
        assert!(homes.under_the_name(&[]).unwrap().is_empty());
        assert_eq!(
            two.own_files(),
            named(&[("first.txt", TEXT), ("second.txt", b"second")])
        );
    }

    fn context(two: &Two) -> BridgeContext {
        let audit = std::sync::Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let own = format!("{}/.AppData/notes/*", two.homes.root);
        BridgeContext {
            provider_registry: Default::default(),
            capability_manager: std::sync::Arc::new(
                elastos_runtime::capability::CapabilityManager::new(
                    Default::default(),
                    audit.clone(),
                    Default::default(),
                ),
            ),
            pending_store: std::sync::Arc::new(
                elastos_runtime::capability::pending::PendingRequestStore::new(audit),
            ),
            capsule_id: "app-1".into(),
            session_id: "app-1".into(),
            principal_did: None,
            principal_id: Some(PERSON.into()),
            manifest_capabilities: vec![AuthorityBound {
                resource: two.homes.app.own_address(&own).unwrap(),
                actions: None,
            }],
            data_dir: Some(two.homes.home.clone()),
            launch: None,
            model_token_ceiling: None,
            model_budget: None,
            stop: None,
            host_state: None,
            plan_book: None,
        }
    }

    /// Home asks the person before the app's own request, in words of its own. A no
    /// leaves the files where they are, and a yes gives the app no right to them there.
    #[tokio::test]
    async fn the_person_is_asked_first_and_the_app_waits() {
        for yes in [false, true] {
            let mut two = Two::new(true, false);
            two.homes.apps = two.homes.home.clone();
            two.save_protected(".AppData/notes/list.txt", TEXT);
            let ctx = context(&two);
            let app = two.homes.app.clone();
            let own = app
                .own_address("localhost://Users/self/.AppData/notes/list.txt")
                .unwrap();
            let line = json!({"id": 7, "request": {"type": "request_capability",
                "resource": own, "action": "read", "reason": "my notes"}});
            let running = {
                let (ctx, app) = (ctx.clone(), app.clone());
                tokio::spawn(async move { answer(&line.to_string(), ctx, None, Some(app)).await })
            };
            let mut asked = Vec::new();
            while asked.len() < 2 {
                assert!(!running.is_finished(), "asked only {asked:?}");
                for request in ctx.pending_store.list_pending().await {
                    let id = request.id.to_string();
                    let resource = request.resource.to_string();
                    let old = app.place_of(&resource) == super::super::PLACE;
                    asked.push(old);
                    if old && !yes {
                        ctx.pending_store
                            .deny_request_by(&id, "no", elastos_runtime::capability::Settler::Shell)
                            .await
                            .unwrap();
                        continue;
                    }
                    assert_eq!(two.own_files().is_empty(), old || !yes, "the app waits");
                    let token = ctx.capability_manager.grant(
                        "app-1",
                        request.resource.clone(),
                        request.action,
                        Default::default(),
                        None,
                    );
                    let session = elastos_runtime::capability::GrantDuration::Session;
                    ctx.pending_store
                        .grant_request(&id, token, session)
                        .await
                        .unwrap();
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let answer = running.await.unwrap().unwrap();
            assert_eq!(answer["response"]["type"], "capability_token", "{answer}");
            assert_eq!(asked, [true, false], "yes {yes}");
            let expected = if yes {
                named(&[("list.txt", TEXT)])
            } else {
                Vec::new()
            };
            assert_eq!(two.own_files(), expected);
            for request in ctx.pending_store.list_requests().await {
                if let Some(token) = request.granted_token() {
                    let old = app.place_of(request.resource.as_str()) == super::super::PLACE;
                    let holds = ctx.capability_manager.can_still_validate(token).await;
                    assert_eq!(holds, !old);
                }
            }
        }
    }

    fn asks(two: &Two, id: u64, action: &str) -> String {
        let own = "localhost://Users/self/.AppData/notes/*";
        let own = two.homes.app.own_address(own).unwrap();
        json!({"id": id, "request": {"type": "request_capability",
            "resource": own, "action": action, "reason": ""}})
        .to_string()
    }

    /// The first request that waits for an answer, and whether it is Home's question.
    async fn waiting(two: &Two, ctx: &BridgeContext) -> (String, bool) {
        for _ in 0..500 {
            if let Some(request) = ctx.pending_store.list_pending().await.first() {
                let old = two.homes.app.place_of(request.resource.as_str());
                return (request.id.to_string(), old == super::super::PLACE);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("nobody asks");
    }

    /// An app that wants to read and to write asks for both at once. The person
    /// answers one question about the old files, and their no holds for this run.
    #[tokio::test]
    async fn an_app_asks_once_about_its_old_files() {
        let mut two = Two::new(true, false);
        two.homes.apps = two.homes.home.clone();
        two.save_protected(".AppData/notes/list.txt", TEXT);
        let ctx = context(&two);
        let running: Vec<_> = [(1, "read"), (2, "write")]
            .map(|(id, action)| {
                let (line, ctx) = (asks(&two, id, action), ctx.clone());
                let app = Some(two.homes.app.clone());
                tokio::spawn(async move { answer(&line, ctx, None, app).await })
            })
            .into();
        let (id, old) = waiting(&two, &ctx).await;
        assert!(old);
        tokio::time::sleep(5 * LOOK_AGAIN).await;
        assert_eq!(ctx.pending_store.list_pending().await.len(), 1);
        let no = |id: String| {
            let store = ctx.pending_store.clone();
            async move { store.deny_request_by(&id, "no", Settler::Shell).await }
        };
        no(id).await.unwrap();
        for _ in 0..2 {
            let (id, old) = waiting(&two, &ctx).await;
            assert!(!old, "asked again after a no");
            no(id).await.unwrap();
        }
        for request in running {
            let said = request.await.unwrap().unwrap();
            assert_eq!(said["response"]["code"], "denied", "{said}");
        }
        assert_eq!(two.homes.under_the_name(&[]).unwrap().len(), 1);
        assert!(!turns()
            .iter()
            .any(|turn| turn.starts_with(&two.homes.home.display().to_string())));
    }

    /// Files that no key opens keep nobody from their app, and are no question.
    #[tokio::test]
    async fn an_app_with_only_closed_old_files_goes_on() {
        let mut two = Two::new(true, false);
        two.homes.apps = two.homes.home.clone();
        // Sealed for another address.
        two.save_protected(".AppData/other/list.txt", TEXT);
        let person = two.homes.root.trim_start_matches("localhost://");
        let data = two.homes.home.join(person).join(".AppData");
        fs::rename(data.join("other"), data.join("notes")).unwrap();
        assert_eq!(two.homes.under_the_name(&[]).unwrap().len(), 1);
        let ctx = context(&two);
        let (line, app) = (asks(&two, 7, "read"), Some(two.homes.app.clone()));
        let running = {
            let ctx = ctx.clone();
            tokio::spawn(async move { answer(&line, ctx, None, app).await })
        };
        let (request, old) = waiting(&two, &ctx).await;
        assert!(!old, "asked about files that do not open");
        let no = ctx
            .pending_store
            .deny_request_by(&request, "no", Settler::Shell);
        no.await.unwrap();
        running.await.unwrap().unwrap();
        assert!(data.join("notes/list.txt").exists());
    }

    /// No answer is not a no: the app hears that, and does not go on to ask for an
    /// empty folder. The next request asks the person again.
    #[tokio::test]
    async fn an_app_whose_question_nobody_answered_does_not_start_anew() {
        let mut two = Two::new(true, false);
        two.homes.apps = two.homes.home.clone();
        two.save_protected(".AppData/notes/list.txt", TEXT);
        let ctx = context(&two);
        for id in [7, 8] {
            let (line, app) = (asks(&two, id, "read"), Some(two.homes.app.clone()));
            let running = {
                let ctx = ctx.clone();
                tokio::spawn(async move { answer(&line, ctx, None, app).await })
            };
            let (request, old) = waiting(&two, &ctx).await;
            assert!(old, "request {id}");
            // As the end of a wait does it.
            let ended = "the app no longer waits for an answer";
            let settle = ctx
                .pending_store
                .deny_request_by(&request, ended, Settler::Runtime);
            settle.await.unwrap();
            let said = running.await.unwrap().unwrap();
            assert_eq!(said["id"], id);
            assert_eq!(said["response"]["type"], "error", "{said}");
        }
        assert_eq!(ctx.pending_store.list_requests().await.len(), 2);
        assert_eq!(two.homes.under_the_name(&[]).unwrap().len(), 1);
    }

    /// An update that can still go back keeps the files for the version before.
    #[tokio::test]
    async fn nothing_moves_while_the_update_can_go_back() {
        let mut two = Two::new(true, false);
        two.homes.apps = two.homes.home.clone();
        two.save_protected(".AppData/notes/list.txt", TEXT);
        let _move = crate::update_controller::claim_file_move_for_update(&two.homes.home).unwrap();
        let own = two
            .homes
            .app
            .own_address("localhost://Users/self/.AppData/notes/*")
            .unwrap();
        let line = json!({"id": 7, "request": {"type": "request_capability",
            "resource": own, "action": "read", "reason": ""}});
        let app = Some(two.homes.app.clone());
        let ctx = context(&two);
        let said = answer(&line.to_string(), ctx.clone(), None, app)
            .await
            .unwrap();
        assert_eq!(
            (said["id"].as_u64(), &said["response"]["code"]),
            (Some(7), &json!("unavailable"))
        );
        assert!(ctx.pending_store.list_requests().await.is_empty());
        assert_eq!(two.homes.under_the_name(&[]).unwrap().len(), 1);
        assert!(parse_localhost_uri(&two.homes.question()).is_some());
    }

    /// A file that has the app's name is not the folder of that app.
    #[test]
    fn a_file_with_the_apps_name_is_not_taken_as_its_folder() {
        let two = Two::new(false, true);
        let person = two.homes.root.trim_start_matches("localhost://");
        two.save_old(&two.homes.home, "AppCapsules/notes", TEXT);
        two.save_old(&two.homes.home, &format!("{person}/.AppData/notes"), TEXT);
        let found = two.homes.under_the_name(&[]).unwrap();
        assert!(
            found.is_empty(),
            "a file with the app's name was taken as its folder: {found:?}"
        );
        assert!(two.homes.home.join("AppCapsules/notes").is_file());
        two.take_own();
        let own = format!("{person}/.AppData/notes");
        let own = two
            .homes
            .app
            .own_address(&format!("localhost://{own}"))
            .unwrap();
        let own = two.homes.apps.join(own.trim_start_matches("localhost://"));
        assert!(
            !own.is_file(),
            "the app's folder became a file: {}",
            own.display()
        );
    }

    /// A cut-off move of a long name leaves a half file whose name does not hold
    /// the target. The next time takes that half file away.
    #[test]
    fn a_cut_off_move_of_a_long_name_leaves_no_half_file() {
        let two = Two::new(false, true);
        let long = format!("{}.txt", "n".repeat(201));
        assert!(long.len() > 200);
        two.save_old(&two.homes.home, &format!("AppCapsules/notes/{long}"), TEXT);
        let own = two
            .homes
            .app
            .own_address(&format!("{}/.AppData/notes", two.homes.root))
            .unwrap();
        let own = two.homes.apps.join(own.trim_start_matches("localhost://"));
        fs::create_dir_all(&own).unwrap();
        let half = own.join(".0123456789abcdef.tmp");
        fs::write(&half, b"half").unwrap();
        two.take_own();
        assert!(
            !half.exists(),
            "a half file of a long name stayed in the app's folder"
        );
        assert_eq!(two.own_files(), named(&[(&long, TEXT)]));
    }

    #[test]
    fn retry_cleans_the_half_file_of_a_long_collision_copy() {
        use elastos_common::durable_file::stop_after;

        for (length, number) in [(192, 1), (193, 1), (195, 1), (200, 1), (201, 1), (191, 2)] {
            let two = Two::new(false, true);
            let name = format!("{}.txt", "n".repeat(length - 4));
            two.save_old(&two.homes.home, &format!("AppCapsules/notes/{name}"), TEXT);
            let files = two.homes.under_the_name(&[]).unwrap();
            let (old, new) = files[0].clone();
            two.homes.write(&new, b"current").unwrap();
            if number == 2 {
                two.homes.write(&new.beside(1), b"first copy").unwrap();
            }
            let copy = new.beside(number);
            let folder = copy.path().parent().unwrap().to_owned();
            assert!(stop_after(0, || two.homes.take(files)).is_none());
            let halves: Vec<_> = fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension() == Some(OsStr::new("tmp")))
                .collect();
            assert_eq!(halves.len(), 1);
            let anonymous = halves[0].file_name().unwrap().len() == ".0123456789abcdef.tmp".len();
            assert_eq!(anonymous, length != 192);
            assert_eq!(anonymous, copy.rel.file_name().unwrap().len() > 200);
            assert!(old.path().exists());
            assert!(!copy.path().exists());

            two.take_own();
            assert!(!halves[0].exists(), "left a half file for {length} bytes");
            assert!(!old.path().exists());
            assert_eq!(two.homes.read(&new).unwrap().as_slice(), b"current");
            if number == 2 {
                assert_eq!(
                    two.homes.read(&new.beside(1)).unwrap().as_slice(),
                    b"first copy"
                );
            }
            assert_eq!(two.homes.read(&copy).unwrap().as_slice(), TEXT);
        }
    }

    #[test]
    fn a_short_or_already_complete_move_keeps_unrelated_temporary_files() {
        for (length, same) in [(192, false), (193, true), (201, true)] {
            let two = Two::new(false, true);
            let name = "n".repeat(length);
            two.save_old(&two.homes.home, &format!("AppCapsules/notes/{name}"), TEXT);
            let files = two.homes.under_the_name(&[]).unwrap();
            let new = &files[0].1;
            two.homes
                .write(new, if same { TEXT } else { b"current" })
                .unwrap();
            let other = new.path().with_file_name(".0123456789abcdef.tmp");
            fs::write(&other, b"unrelated").unwrap();
            two.homes.take(files).unwrap();
            assert_eq!(fs::read(other).unwrap(), b"unrelated");
        }
    }
}
