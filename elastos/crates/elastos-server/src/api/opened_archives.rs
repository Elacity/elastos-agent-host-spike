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
//! The app names a folder by a short name from the list Home gave it, or by the
//! address of one that the person looked up in their Library; see [`large`].
//!
//! A record ends with the sign-in, with a Home lock and with Home itself, and so
//! does a copy that goes on. The person reads how far it came when they open the
//! archive again.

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

mod large;

/// The app all of this is for. Its name is reserved for the release's own.
pub(crate) const ARCHIVE_APP: &str = "archive-manager";
/// The dialog of Archive in which the person agrees to copy files out.
pub(crate) const EXTRACT_ACTION: &str = "archive.extract";
/// A file by a longer name does not open.
const MAX_URI_BYTES: usize = 4096;
/// The files one Home remembers. The oldest makes room.
const MAX_FILES: usize = 64;
/// Home keeps a confirmation this long, for an app that is still reading.
const CONFIRMED_FOR: Duration = Duration::from_secs(120);
/// What one list of entries may take on its way to the app.
const MAX_LIST_BYTES: usize = 192 * 1024;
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
    /// A part of the whole list, from the item with this number on.
    #[serde(rename = "part")]
    Part { from: u32, revision: String },
    /// The beginning of one file.
    #[serde(rename = "look")]
    Look { number: u32, revision: String },
    /// Items by number: the first and the last of each row of them.
    #[serde(rename = "copy_out")]
    CopyOut {
        items: Vec<(u32, u32)>,
        everything: bool,
        folder: String,
        inside: String,
        same_name: String,
        revision: String,
    },
    #[serde(rename = "copying")]
    Copying { copying: Now },
}

/// About a copy that goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Now {
    /// The app waits to hear how far it is.
    Wait,
    Stop,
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
        let call = match operation {
            "archive_entries" => "part",
            "archive_preview_entry" => "look",
            "archive_extract_entries" if fields.contains_key("copying") => "copying",
            "archive_extract_entries" => "copy_out",
            _ => return None,
        };
        let call = serde_json::from_value(json!({ call: fields })).ok()?;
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
    short: Option<String>,
    work: Option<Work>,
    list: Option<Arc<large::Listing>>,
    copying: Option<large::Copying>,
    /// The new folders that copies out of this archive made while it is open,
    /// each with the mark that Library gave it.
    made: BTreeMap<String, String>,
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
    /// Who confirmed on Home's page that entries are copied out, in which
    /// window, and when.
    confirmed: BTreeMap<(String, String), Instant>,
    /// Copies that ended before the person could hear of it: how many items were
    /// done, and of how many. It names nobody and no file, so a lock leaves it.
    unfinished: BTreeMap<String, (usize, usize)>,
}

impl OpenedArchives {
    /// This person opened this file from Home.
    pub(super) fn open(&mut self, context: &HomeLaunchTokenContext, uri: &str) -> Value {
        let same = |file: &Opened| file.context == *context && file.uri == uri;
        // A running question about it keeps its answer.
        if let Some(at) = self.files.iter().position(same) {
            let file = self.files.remove(at).expect("the file is on the list");
            let start = json!({"archive": file.short.as_deref().unwrap_or(uri)});
            self.files.push_back(file);
            return start;
        }
        if self.files.len() >= MAX_FILES {
            self.files.pop_front();
        }
        // A full address can fit Library but overflow the start object after
        // JSON escaping. Keep the short name with the same sign-in and file.
        let mut start = json!({"archive": uri});
        let short = (!crate::app_screens::is_start_value(&start)).then(|| {
            // Archive uses the root for Space rules and the last part for its
            // title. An empty path segment cannot occur in a Library address.
            let root = if crate::library::is_webspace_uri(uri) {
                "WebSpaces"
            } else {
                "Users"
            };
            let name = uri
                .rsplit('/')
                .next()
                .filter(|s| s.len() <= 255)
                .unwrap_or("Archive");
            let key = format!("localhost://{root}//{:032x}/{name}", rand::random::<u128>());
            start["archive"] = json!(key);
            key
        });
        self.files.push_back(Opened {
            context: context.clone(),
            uri: uri.to_string(),
            short,
            work: None,
            list: None,
            copying: None,
            made: BTreeMap::new(),
        });
        start
    }

    pub(super) fn resolve(&self, ask: &mut ArchiveAsk) {
        if let Some(file) = self.files.iter().find(|file| {
            file.context.principal_id() == ask.person
                && file.short.as_deref() == Some(ask.uri.as_str())
        }) {
            ask.uri.clone_from(&file.uri);
        }
    }

    pub(super) fn confirm(&mut self, person: &str, window: &str) {
        self.confirmed
            .retain(|_, since| since.elapsed() < CONFIRMED_FOR);
        let whose = (person.to_string(), window.to_string());
        self.confirmed.insert(whose, Instant::now());
    }

    /// A confirmation counts once, in the window where the person gave it.
    fn take_confirmation(&mut self, person: &str, window: &str) -> Result<(), Value> {
        let whose = (person.to_string(), window.to_string());
        let since = self.confirmed.remove(&whose);
        if since.is_none_or(|since| since.elapsed() >= CONFIRMED_FOR) {
            return Err(refused(
                "not_confirmed",
                say!("server.home_has_no_confirmation_from_you_press"),
            ));
        }
        Ok(())
    }

    /// The app never heard of the confirmation.
    pub(super) fn take_back(&mut self, person: &str, window: &str) {
        let whose = (person.to_string(), window.to_string());
        self.confirmed.remove(&whose);
    }

    pub(super) fn clear(&mut self) {
        self.files.clear();
        self.confirmed.clear();
    }

    pub(super) fn is_open(&self, context: &HomeLaunchTokenContext, uri: &str) -> bool {
        let mut files = self.files.iter();
        files.any(|file| file.context == *context && file.uri == uri)
    }

    /// The sign-ins under which something is open.
    pub(super) fn sign_ins(&self) -> Vec<HomeLaunchTokenContext> {
        let mut sign_ins: Vec<HomeLaunchTokenContext> = Vec::new();
        for file in &self.files {
            if !sign_ins.contains(&file.context) {
                sign_ins.push(file.context.clone());
            }
        }
        sign_ins
    }

    /// These sign-ins are over, and what was opened under them with them.
    pub(super) fn close(&mut self, ended: &[HomeLaunchTokenContext]) {
        self.files.retain(|file| !ended.contains(&file.context));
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
            .iter()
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
        let answer = start();
        for file in &mut self.files {
            if file.context == *context && file.uri == ask.uri {
                file.work = Some(Work {
                    asked: ask.call.clone(),
                    answer: answer.clone(),
                });
            }
        }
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
        say!("server.open_this_archive_from_library_to_see_what_is"),
    )
}

fn said(result: Result<Value, Value>) -> Value {
    match result {
        Ok(data) => json!({"status": "ok", "data": data}),
        Err(refusal) => refusal,
    }
}

/// Answers one question that Home let in. `window` is the run of the app that
/// asks.
pub(super) async fn answer(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &HomeLaunchTokenContext,
    window: &str,
    ask: &ArchiveAsk,
    over: impl Fn() -> bool,
) -> Value {
    use super::home_door::with_archives;
    if matches!(
        ask.call,
        ArchiveCall::CopyOut { .. } | ArchiveCall::Copying { .. }
    ) {
        return large::copying(data_dir, registry, context, window, ask, over).await;
    }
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
                Err(_) => refused(
                    "unavailable",
                    say!("server.home_could_not_finish_this_try_again"),
                ),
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
        () = tokio::time::sleep(WAIT) => refused("working", say!("server.home_is_still_working_on_this_archive")),
        () = ended => refused("stopped", say!("server.archive_was_closed")),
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
    said(match &ask.call {
        ArchiveCall::Part { from, revision } => library.part(*from, revision).await,
        ArchiveCall::Look { number, revision } => library.look(*number, revision).await,
        // These two have an answer of their own, which says how far they are.
        ArchiveCall::CopyOut { .. } | ArchiveCall::Copying { .. } => Err(not_opened()),
    })
}

/// Library says this for a person's own files. For a file in a Space the
/// reader says it.
fn extractable(object: &Value) -> Result<(), Value> {
    let kind = object["metadata"]["archive_support"]["status"].as_str();
    if kind.is_some_and(|kind| kind != "extractable") {
        return Err(refused(
            "unsupported",
            say!("server.archive_opens_zip_tar_tar_gz_and_tgz_files_it"),
        ));
    }
    Ok(())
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
        let told = self.ask_why(op, request, otherwise).await;
        told.map_err(|(refusal, _)| refusal)
    }

    /// The same, and beside a refusal Library's own code for it.
    async fn ask_why(
        &self,
        op: &str,
        request: Value,
        otherwise: &str,
    ) -> Result<Value, (Value, String)> {
        let (data_dir, registry, context) = (self.data_dir, self.registry, self.context);
        let told = viewer_object_request(data_dir, registry, context, ARCHIVE_APP, op, request);
        match told.await {
            Ok(mut told) if told["status"] == "ok" => Ok(told["data"].take()),
            // Library's own words for why not.
            Ok(told) => {
                let why = told["message"].as_str().unwrap_or(otherwise);
                let why = crate::auth::printable_text(why);
                let code = told["code"].as_str().unwrap_or_default();
                let refusal = refused("refused", &why[..why.floor_char_boundary(300)]);
                Err((refusal, code.into()))
            }
            Err(error) => {
                tracing::warn!(%error, op, "Archive got no answer from Library");
                Err((refused("unavailable", otherwise), String::new()))
            }
        }
    }

    /// The file's record in Library, when Archive is the app for it.
    async fn object(&self) -> Result<Value, Value> {
        const MISSING: &str = say!("server.this_archive_is_not_in_your_library_any_more");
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

    /// Where this person can keep what they copy out of this archive.
    async fn folders(&self) -> Result<Vec<Folder>, Value> {
        let own = self.uri.rsplit_once('/').map_or(self.uri, |(own, _)| own);
        let mut folders = vec![Folder {
            id: OWN_FOLDER.into(),
            label: "the folder of this archive".into(),
            uri: own.to_string(),
        }];
        let places = self
            .ask(
                "roots",
                json!({}),
                say!("server.home_could_not_read_your_folders"),
            )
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
}

#[cfg(test)]
#[path = "opened_archives_tests.rs"]
pub(in crate::api) mod tests;
