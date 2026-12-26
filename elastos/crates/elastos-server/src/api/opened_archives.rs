//! The archives that people opened with Archive, and what that app may do.
//!
//! Opening an archive in Library is the permission, for that one file. Home
//! keeps who opened which file, and under which sign-in. Archive runs in
//! Home's second process and never gets the file. It asks for the list of
//! what is inside, for the beginning of one entry, and for entries to be
//! copied out. Home answers for that file, as that person.
//!
//! Copying out writes into the person's folders. Home does it only after the
//! person confirmed it on Home's own page, and each confirmation counts once.
//! The app names a folder by a short name from the list Home gave it, so it
//! can name no other place.
//!
//! A record ends with the sign-in, with a Home lock and with Home itself.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::gateway::HomeLaunchTokenContext;
use super::viewer_gateway::viewer_object_request;

/// The app all of this is for. Its name is reserved for the release's own.
pub(crate) const ARCHIVE_APP: &str = "archive-manager";
/// The button on Archive's page that Home asks the person to confirm.
pub(crate) const EXTRACT_ACTION: &str = "archive.extract";
/// A file by a longer name does not open.
const MAX_URI_BYTES: usize = 4096;
/// The files one Home remembers. The oldest makes room.
const MAX_FILES: usize = 64;
/// Home keeps a confirmation this long, for an app that is still reading.
const CONFIRMED_FOR: Duration = Duration::from_secs(120);
/// What one list of entries may take on its way to the app.
const MAX_LIST_BYTES: usize = 192 * 1024;
/// More than the app's page shows of one file.
const MAX_PREVIEW_BYTES: usize = 16 * 1024;
/// The archive's own folder, before the person's places.
const OWN_FOLDER: &str = "archive-folder";
/// A choice on an app's page has at most this many answers.
const MAX_FOLDERS: usize = 16;
/// A wait ends inside the 28 s of Home's door. The work goes on, and the app
/// that asks the same again gets its answer.
const WAIT: Duration = Duration::from_secs(25);

/// One question of the app, for a person and the file they opened it on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArchiveAsk {
    pub(crate) person: String,
    pub(crate) uri: String,
    pub(crate) call: ArchiveCall,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum ArchiveCall {
    #[serde(rename = "archive_entries")]
    Entries {},
    #[serde(rename = "archive_preview_entry")]
    Preview { entry: String },
    #[serde(rename = "archive_extract_entries")]
    Extract {
        entries: Vec<String>,
        folder: String,
        same_name: String,
        #[serde(default)]
        revision: String,
    },
}

impl ArchiveAsk {
    /// The app's request, with the person it runs for. A request that is not
    /// complete, or names anything else, is none.
    pub(crate) fn of(operation: &str, person: &str, request: &Value) -> Option<Self> {
        let mut fields = request.as_object()?.clone();
        // The bridge added these two.
        fields.remove("op");
        fields.remove("principal_id");
        let uri = fields.remove("uri")?.as_str()?.to_string();
        let call = serde_json::from_value(json!({ operation: fields })).ok()?;
        Some(Self {
            person: person.to_string(),
            uri,
            call,
        })
    }
}

/// Whether this can be the address of a file a person opens.
pub(crate) fn may_be_opened(uri: &str) -> bool {
    uri.len() <= MAX_URI_BYTES
        && uri.strip_prefix("localhost://").is_some_and(|path| {
            !path.bytes().any(|byte| byte.is_ascii_control())
                && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        })
}

struct Opened {
    context: HomeLaunchTokenContext,
    uri: String,
    work: Option<Work>,
}

/// One question that Home is answering, or has answered and nobody took.
struct Work {
    asked: ArchiveCall,
    answer: Answer,
}

type Answer = watch::Receiver<Option<Value>>;

/// What a question waits for: its own answer, or the end of another one about
/// the same file, because Home works on one at a time.
#[derive(Debug)]
enum Turn {
    Now(Answer),
    After(Answer),
}

#[derive(Default)]
pub(super) struct OpenedArchives {
    files: VecDeque<Opened>,
    /// Who confirmed on Home's page that entries are copied out, and when.
    confirmed: BTreeMap<String, Instant>,
    /// The running Archives, by the name under which Home's page shows each.
    running: VecDeque<String>,
}

impl OpenedArchives {
    /// This person opened this file from Home.
    pub(super) fn open(&mut self, context: &HomeLaunchTokenContext, uri: &str) {
        let same = |file: &Opened| file.context == *context && file.uri == uri;
        // A running question about it keeps its answer.
        if let Some(at) = self.files.iter().position(same) {
            let file = self.files.remove(at).expect("the file is on the list");
            self.files.push_back(file);
            return;
        }
        if self.files.len() >= MAX_FILES {
            self.files.pop_front();
        }
        self.files.push_back(Opened {
            context: context.clone(),
            uri: uri.to_string(),
            work: None,
        });
    }

    /// Home opened Archive, and its page shows it under this name.
    pub(super) fn runs_as(&mut self, app: &str) {
        if self.is_archive(app) {
            return;
        }
        if self.running.len() >= MAX_FILES {
            self.running.pop_front();
        }
        self.running.push_back(app.to_string());
    }

    /// Whether a press on this app's screen is one on Archive's.
    pub(super) fn is_archive(&self, app: &str) -> bool {
        app == ARCHIVE_APP || self.running.iter().any(|running| running == app)
    }

    pub(super) fn confirm(&mut self, person: &str) {
        self.confirmed
            .retain(|_, since| since.elapsed() < CONFIRMED_FOR);
        self.confirmed.insert(person.to_string(), Instant::now());
    }

    /// The app never heard of the confirmation.
    pub(super) fn take_back(&mut self, person: &str) {
        self.confirmed.remove(person);
    }

    pub(super) fn clear(&mut self) {
        self.files.clear();
        self.confirmed.clear();
        self.running.clear();
    }

    /// The sign-ins under which this person opened this file, newest first.
    pub(super) fn openers(&self, ask: &ArchiveAsk) -> Vec<HomeLaunchTokenContext> {
        let files = self.files.iter().rev();
        files
            .filter(|file| file.uri == ask.uri && file.context.principal_id() == ask.person)
            .map(|file| file.context.clone())
            .collect()
    }

    /// The answer to this question: the one that is on its way when the app
    /// asks the same again, else a new one from `start`.
    fn work(
        &mut self,
        context: &HomeLaunchTokenContext,
        ask: &ArchiveAsk,
        start: impl FnOnce() -> Answer,
    ) -> Result<Turn, Value> {
        let file = self
            .files
            .iter_mut()
            .find(|file| file.context == *context && file.uri == ask.uri)
            .ok_or_else(not_opened)?;
        if let Some(work) = &file.work {
            if work.asked == ask.call {
                return Ok(Turn::Now(work.answer.clone()));
            }
            // One whose work was lost has no answer and will have none.
            let going_on = work.answer.has_changed().is_ok();
            if going_on && work.answer.borrow().is_none() {
                return Ok(Turn::After(work.answer.clone()));
            }
        }
        if matches!(ask.call, ArchiveCall::Extract { .. }) {
            let since = self.confirmed.remove(&ask.person);
            if since.is_none_or(|since| since.elapsed() >= CONFIRMED_FOR) {
                return Err(refused(
                    "not_confirmed",
                    "Home has no confirmation from you. Press Extract and confirm it.",
                ));
            }
        }
        let answer = start();
        file.work = Some(Work {
            asked: ask.call.clone(),
            answer: answer.clone(),
        });
        Ok(Turn::Now(answer))
    }

    /// The app has this answer. The same question later is a new one.
    fn taken(&mut self, context: &HomeLaunchTokenContext, ask: &ArchiveAsk) {
        for file in &mut self.files {
            if file.context == *context && file.uri == ask.uri {
                file.work.take_if(|work| work.asked == ask.call);
            }
        }
    }
}

pub(super) fn refused(code: &str, message: &str) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

pub(super) fn not_opened() -> Value {
    refused(
        "not_opened",
        "Open this archive from Library to see what is inside.",
    )
}

/// Answers one question that Home let in.
pub(super) async fn answer(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &HomeLaunchTokenContext,
    ask: &ArchiveAsk,
    over: impl Fn() -> bool,
) -> Value {
    use super::home_door::with_archives;
    let start = || {
        let (tell, answer) = watch::channel(None);
        let (data_dir, registry) = (data_dir.to_path_buf(), registry.clone());
        let (context, ask) = (context.clone(), ask.clone());
        tokio::spawn(async move {
            let told = run(&data_dir, &registry, &context, &ask).await;
            let _ = tell.send(Some(told));
        });
        answer
    };
    let done = async {
        loop {
            let turn = with_archives(data_dir, |archives| archives.work(context, ask, start));
            let mut answer = match turn.unwrap_or_else(|| Err(not_opened())) {
                Ok(Turn::Now(answer)) => answer,
                Ok(Turn::After(mut other)) => {
                    let _ = other.wait_for(Option::is_some).await;
                    continue;
                }
                Err(refusal) => return refusal,
            };
            return match answer.wait_for(Option::is_some).await {
                Ok(told) => told.clone().expect("an answer"),
                Err(_) => refused("unavailable", "Home could not finish this. Try again."),
            };
        }
    };
    let ended = async {
        while !over() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        told = done => {
            with_archives(data_dir, |archives| archives.taken(context, ask));
            told
        }
        () = tokio::time::sleep(WAIT) => refused("working", "Home is still working on this archive."),
        () = ended => refused("stopped", "Archive was closed."),
    }
}

/// Library, asked as the person who opened the file. Each question is on
/// record, as it is for every viewer.
struct Library<'a> {
    data_dir: &'a Path,
    registry: &'a Arc<ProviderRegistry>,
    context: &'a HomeLaunchTokenContext,
    uri: &'a str,
}

struct Folder {
    id: String,
    label: String,
    uri: String,
}

async fn run(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &HomeLaunchTokenContext,
    ask: &ArchiveAsk,
) -> Value {
    let library = Library {
        data_dir,
        registry,
        context,
        uri: &ask.uri,
    };
    let result = match &ask.call {
        ArchiveCall::Entries {} => library.entries().await,
        ArchiveCall::Preview { entry } => library.preview(entry).await,
        ArchiveCall::Extract { .. } => library.extract(&ask.call).await,
    };
    match result {
        Ok(data) => json!({"status": "ok", "data": data}),
        Err(refusal) => refusal,
    }
}

/// Whether Library has this file for this person, and opens it with Archive.
pub(super) async fn is_theirs(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &HomeLaunchTokenContext,
    uri: &str,
) -> Result<(), Value> {
    let library = Library {
        data_dir,
        registry,
        context,
        uri,
    };
    library.object().await.map(|_| ())
}

impl Library<'_> {
    async fn ask(&self, op: &str, request: Value, otherwise: &str) -> Result<Value, Value> {
        let (data_dir, registry, context) = (self.data_dir, self.registry, self.context);
        let told = viewer_object_request(data_dir, registry, context, ARCHIVE_APP, op, request);
        match told.await {
            Ok(mut told) if told["status"] == "ok" => Ok(told["data"].take()),
            // Library's own words for why not.
            Ok(told) => {
                let why = told["message"].as_str().unwrap_or(otherwise);
                let why = crate::auth::printable_text(why);
                Err(refused("refused", &why[..why.floor_char_boundary(300)]))
            }
            Err(error) => {
                tracing::warn!(%error, op, "Archive got no answer from Library");
                Err(refused("unavailable", otherwise))
            }
        }
    }

    /// The file's record in Library, when Archive is the app for it.
    async fn object(&self) -> Result<Value, Value> {
        const MISSING: &str =
            "This archive is not in your Library any more. It may have been moved.";
        let missing = || refused("missing", MISSING);
        let mut stat = self
            .ask("stat", json!({ "uri": self.uri }), MISSING)
            .await
            .map_err(|_| missing())?;
        let object = stat["object"].take();
        let mut viewers = object["viewers"].as_array().into_iter().flatten();
        if object["uri"] != self.uri || !viewers.any(|viewer| viewer["id"] == ARCHIVE_APP) {
            return Err(missing());
        }
        Ok(object)
    }

    async fn entries(&self) -> Result<Value, Value> {
        let object = self.object().await?;
        // Library says this for a person's own files. For a file in a Space
        // the reader below says it.
        let kind = object["metadata"]["archive_support"]["status"].as_str();
        if kind.is_some_and(|kind| kind != "extractable") {
            return Err(refused(
                "unsupported",
                "Archive opens ZIP, TAR, TAR.GZ and TGZ files. It cannot open this kind of file.",
            ));
        }
        let uri = json!({ "uri": self.uri });
        let listed = self
            .ask("archive_entries", uri, "Home could not read this archive.")
            .await?;
        let mut truncated = listed["limits"]["truncated"] == true;
        let (mut rows, mut size) = (Vec::new(), 0);
        for entry in listed["entries"].as_array().into_iter().flatten() {
            let row = json!({
                "path": entry["path"],
                "shown": entry["display_path"],
                "folder": entry["kind"] == "directory",
                "size": entry["size"],
                "blocked": entry["kind"] == "blocked" || entry["safety"]["status"] != "safe",
            });
            size += row.to_string().len();
            if size > MAX_LIST_BYTES {
                truncated = true;
                break;
            }
            rows.push(row);
        }
        let folders = self.folders().await?.into_iter();
        let folders: Vec<_> = folders
            .map(|folder| json!({"id": folder.id, "label": folder.label}))
            .collect();
        Ok(json!({
            "revision": listed["object"]["revision"],
            "entries": rows,
            "truncated": truncated,
            "folders": folders,
            "note": listed["note"],
        }))
    }

    /// Where this person can keep what they copy out of this archive.
    async fn folders(&self) -> Result<Vec<Folder>, Value> {
        let own = self.uri.rsplit_once('/').map_or(self.uri, |(own, _)| own);
        let mut folders = vec![Folder {
            id: OWN_FOLDER.into(),
            label: "the folder of this archive".into(),
            uri: own.to_string(),
        }];
        let places = self
            .ask("roots", json!({}), "Home could not read your folders.")
            .await?;
        for place in places["roots"].as_array().into_iter().flatten() {
            let text = |name: &str| place[name].as_str().unwrap_or_default().to_string();
            let (id, label, uri) = (text("id"), text("label"), text("uri"));
            let kind = place["kind"].as_str();
            let takes_files = matches!(kind, Some("directory" | "principal-root"))
                && place["metadata"]["readonly"] != true
                && id != "trash";
            let a_choice = |byte: u8| byte.is_ascii_lowercase() || byte == b'-';
            let named = !id.is_empty()
                && id.len() <= 64
                && id.bytes().all(a_choice)
                && !label.is_empty()
                && folders.iter().all(|folder| folder.id != id);
            if takes_files && named && folders.len() < MAX_FOLDERS {
                folders.push(Folder { id, label, uri });
            }
        }
        Ok(folders)
    }

    async fn preview(&self, entry: &str) -> Result<Value, Value> {
        self.object().await?;
        let asked = json!({ "uri": self.uri, "entry": entry });
        let read = self
            .ask(
                "archive_preview_entry",
                asked,
                "Home could not read this file.",
            )
            .await?;
        let text = read["preview"]["text"].as_str();
        let shown = text.map(|text| &text[..text.floor_char_boundary(MAX_PREVIEW_BYTES)]);
        let cut = shown.map(str::len) != text.map(str::len);
        Ok(json!({
            "text": shown,
            "truncated": cut || read["preview"]["truncated"] == true,
        }))
    }

    async fn extract(&self, call: &ArchiveCall) -> Result<Value, Value> {
        let ArchiveCall::Extract {
            entries,
            folder,
            same_name,
            revision,
        } = call
        else {
            return Err(not_opened());
        };
        self.object().await?;
        let folders = self.folders().await?;
        let folder = folders
            .iter()
            .find(|known| known.id == *folder)
            .ok_or_else(|| refused("refused", "Choose a folder from the list."))?;
        let asked = json!({
            "uri": self.uri,
            "destination_uri": folder.uri,
            "entries": entries,
            "conflict_policy": same_name,
            "if_revision": (!revision.is_empty()).then_some(revision),
        });
        let copied = self
            .ask(
                "archive_extract_entries",
                asked,
                "Home could not copy the files out of this archive.",
            )
            .await?;
        let done = &copied["receipt"]["progress"];
        let count = |name: &str| done[name].as_u64().unwrap_or_default();
        Ok(json!({
            "folder": folder.label,
            "written": count("written_entries"),
            "skipped": count("skipped_entries"),
            "blocked": count("blocked_entries"),
            "first_blocked": copied["blocked"][0],
        }))
    }
}

#[cfg(test)]
#[path = "opened_archives_tests.rs"]
pub(in crate::api) mod tests;
