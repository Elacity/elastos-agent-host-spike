//! What Archive asks about an opened archive.
//!
//! The whole list comes in parts, and each item has its number in it. Home
//! keeps the list, so the app names items by number and can name nothing else.
//! Files are copied out in steps, while the person goes on looking at others.
//! The app hears how far it is, and the person can stop it between two steps.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::api::home_door::{has_archive_open, with_archives};
use crate::provider_resource::folds_to_segment;

/// The items Home lists of one archive: as many as Library extracts from one.
const MOST_ITEMS: usize = 10_000;
/// The place of an item is written out up to here.
const MOST_SHOWN: usize = 4096;
/// The lists that Home keeps. An older one is read again when it is needed.
const MOST_LISTS: usize = 8;
/// Library reads the whole archive for each step, so there are few of them.
const MOST_STEPS: usize = 20;
const LEAST_IN_A_STEP: usize = 50;
/// A step under way ends by itself, so it has no more bytes than this, or one
/// file. More items in a step come first. A larger step comes only when 128 MiB
/// cannot keep the copy within `MOST_STEPS`.
const MOST_BYTES_IN_A_STEP: u64 = 128 * 1024 * 1024;
/// After this time the app hears how far a copy is, and asks again.
const COPY_WAIT: Duration = Duration::from_secs(2);
/// Asks Library for the whole archive, also for what the list does not have.
const WHOLE_ARCHIVE: &str = "/";
const SPACES: &str = "localhost://WebSpaces/";
const NOT_READ: &str = say!("server.home_could_not_read_this_archive");

struct Item {
    path: String,
    folder: bool,
    blocked: bool,
    size: Option<u64>,
    modified: Option<u64>,
}

/// What is in an archive, as the person saw it.
pub(super) struct Listing {
    name: String,
    revision: String,
    items: Vec<Item>,
    truncated: bool,
    truncated_reason: Option<String>,
    /// What Library says about how the archive writes its names.
    note: Option<String>,
}

impl Listing {
    fn blocks(&self, path: &str) -> bool {
        let mut items = self.items.iter();
        items.any(|item| item.blocked && item.path == path)
    }

    fn sizes(&self, paths: &[String]) -> Vec<u64> {
        let mut sizes: BTreeMap<&str, u64> = BTreeMap::new();
        for item in &self.items {
            let size = sizes.entry(&item.path).or_default();
            *size = size.saturating_add(item.size.unwrap_or_default());
        }
        let size_of = |path: &String| sizes.get(path.as_str()).copied().unwrap_or_default();
        paths.iter().map(size_of).collect()
    }
}

/// Keep the preferred grouping whenever Library can accept it. Otherwise
/// pack the paths in order into the fewest calls that fit the destination.
/// A single oversized path stays alone for Library to check and refuse.
fn extractions<'a>(list: &Listing, paths: &'a [String], spaces: bool) -> Vec<&'a [String]> {
    let limit = if spaces {
        crate::library::MAX_ARCHIVE_SPACES_WRITE_BACK_BYTES
    } else {
        crate::library::MAX_ARCHIVE_EXPANDED_BYTES
    };
    let sizes = list.sizes(paths);
    let preferred = steps(&sizes, paths);
    let mut left = &sizes[..];
    for part in &preferred {
        let (here, rest) = left.split_at(part.len());
        let bytes = here.iter().copied().fold(0u64, u64::saturating_add);
        if here.len() > 1 && bytes > limit {
            return cut(paths, &sizes, paths.len(), limit);
        }
        left = rest;
    }
    preferred
}

fn cut<'a>(paths: &'a [String], sizes: &[u64], most: usize, budget: u64) -> Vec<&'a [String]> {
    let (mut steps, mut from, mut bytes) = (Vec::new(), 0, 0u64);
    for (at, &size) in sizes.iter().enumerate() {
        if at - from == most || (at > from && bytes.saturating_add(size) > budget) {
            steps.push(&paths[from..at]);
            (from, bytes) = (at, 0);
        }
        bytes = bytes.saturating_add(size);
    }
    steps.push(&paths[from..]);
    steps
}

/// Prefer at most `MOST_STEPS` archive reads. A step stays under
/// `MOST_BYTES_IN_A_STEP` while that number of reads allows it.
fn steps<'a>(sizes: &[u64], paths: &'a [String]) -> Vec<&'a [String]> {
    let least = paths.len().div_ceil(MOST_STEPS).max(LEAST_IN_A_STEP);
    let cut = |most, budget| cut(paths, sizes, most, budget);
    let fits = |most: usize, budget: u64| cut(most, budget).len() <= MOST_STEPS;
    if fits(least, MOST_BYTES_IN_A_STEP) {
        return cut(least, MOST_BYTES_IN_A_STEP);
    }
    // More items in a step, while each step stays under 128 MiB.
    if fits(paths.len(), MOST_BYTES_IN_A_STEP) {
        let (mut few, mut enough) = (least, paths.len());
        while enough - few > 1 {
            let between = few + (enough - few) / 2;
            match fits(between, MOST_BYTES_IN_A_STEP) {
                true => enough = between,
                false => few = between,
            }
        }
        return cut(enough, MOST_BYTES_IN_A_STEP);
    }
    // The fewest bytes for a step with which there are no more steps than that.
    let (mut few, mut enough) = (MOST_BYTES_IN_A_STEP, u64::MAX);
    while enough - few > 1 {
        let between = few + (enough - few) / 2;
        match fits(least, between) {
            true => enough = between,
            false => few = between,
        }
    }
    cut(least, enough)
}

/// Whose copy of which archive this was, without either name.
fn unfinished_key(person: &str, uri: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(json!([person, uri]).to_string()))
}

/// How far a copy is, and whether the person stopped it.
#[derive(Default)]
pub(super) struct Progress {
    done: AtomicUsize,
    of: AtomicUsize,
    stop: AtomicBool,
    #[cfg(test)]
    after_first: Option<Box<dyn Fn() + Send + Sync>>,
}

/// A copy that goes on, or has ended and nobody took its answer.
#[derive(Clone)]
pub(super) struct Copying {
    progress: Arc<Progress>,
    answer: Answer,
}

fn changed() -> Value {
    refused(
        "changed",
        say!("server.this_archive_was_changed_open_it_again"),
    )
}

fn nothing_to_copy() -> Value {
    refused("refused", say!("server.nothing_here_can_be_copied_out"))
}

impl OpenedArchives {
    fn file(&mut self, context: &HomeLaunchTokenContext, uri: &str) -> Option<&mut Opened> {
        let mut files = self.files.iter_mut();
        files.find(|file| file.context == *context && file.uri == uri)
    }

    fn keep_list(&mut self, context: &HomeLaunchTokenContext, uri: &str, list: Arc<Listing>) {
        if let Some(file) = self.file(context, uri) {
            file.list = Some(list);
        }
        let newest_first = self.files.iter_mut().rev();
        let lists = newest_first.filter(|file| file.list.is_some() && file.uri != uri);
        lists.skip(MOST_LISTS - 1).for_each(|file| file.list = None);
    }

    fn list(&mut self, context: &HomeLaunchTokenContext, uri: &str) -> Option<Arc<Listing>> {
        self.file(context, uri)?.list.clone()
    }

    /// The copy this question is about. A new one starts once for each
    /// confirmation in this window, and only when no other one of this file goes
    /// on.
    fn copy(
        &mut self,
        context: &HomeLaunchTokenContext,
        window: &str,
        ask: &ArchiveAsk,
        start: impl FnOnce(Arc<Progress>) -> Answer,
    ) -> Result<Copying, Value> {
        let file = self.file(context, &ask.uri).ok_or_else(not_opened)?;
        // One whose work was lost has no answer and will have none.
        let known = file.copying.clone().filter(|copying| {
            copying.answer.has_changed().is_ok() || copying.answer.borrow().is_some()
        });
        if matches!(ask.call, ArchiveCall::Copying { .. }) {
            return known.ok_or_else(|| refused("nothing", say!("server.home_copies_nothing_now")));
        }
        if known.is_some_and(|copying| copying.answer.borrow().is_none()) {
            return Err(refused(
                "busy",
                say!("server.home_still_copies_what_you_chose_before_wait"),
            ));
        }
        self.take_confirmation(&ask.person, window)?;
        let progress = Arc::new(Progress::default());
        let copying = Copying {
            answer: start(progress.clone()),
            progress,
        };
        let key = unfinished_key(&ask.person, &ask.uri);
        self.unfinished.remove(&key);
        if let Some(file) = self.file(context, &ask.uri) {
            file.copying = Some(copying.clone());
        }
        Ok(copying)
    }

    /// The archive was closed while this copy went on, so nobody hears its
    /// answer.
    fn copy_is_untold(&mut self, person: &str, uri: &str, progress: &Progress) {
        let done = progress.done.load(Ordering::Acquire);
        let of = progress.of.load(Ordering::Acquire);
        if done >= of {
            return;
        }
        if self.unfinished.len() >= MAX_FILES {
            self.unfinished.pop_first();
        }
        let key = unfinished_key(person, uri);
        self.unfinished.insert(key, (done, of));
    }

    /// Notes what became of a new folder. Without a mark it is forgotten.
    fn folder_is(
        &mut self,
        context: &HomeLaunchTokenContext,
        uri: &str,
        at: &str,
        mark: Option<&String>,
    ) {
        if let Some(file) = self.file(context, uri) {
            match mark {
                Some(mark) => file.made.insert(at.into(), mark.clone()),
                None => file.made.remove(at),
            };
        }
    }

    fn copy_is_told(&mut self, context: &HomeLaunchTokenContext, uri: &str) {
        if let Some(file) = self.file(context, uri) {
            let over = |copying: &mut Copying| copying.answer.borrow().is_some();
            file.copying.take_if(over);
        }
    }
}

/// Starts a copy, says how far it is, or stops it.
pub(super) async fn copying(
    data_dir: &Path,
    registry: &Arc<ProviderRegistry>,
    context: &HomeLaunchTokenContext,
    window: &str,
    ask: &ArchiveAsk,
    over: impl Fn() -> bool,
) -> Value {
    let start = |progress: Arc<Progress>| {
        let (tell, answer) = watch::channel(None);
        let (data_dir, registry) = (data_dir.to_path_buf(), registry.clone());
        let (context, ask) = (context.clone(), ask.clone());
        tokio::spawn(async move {
            let library = Library {
                data_dir: &data_dir,
                registry: &registry,
                context: &context,
                uri: &ask.uri,
            };
            let told = library.copy_out(&ask.call, &progress).await;
            if !has_archive_open(&data_dir, &context, &ask.uri) {
                with_archives(&data_dir, |archives| {
                    archives.copy_is_untold(&ask.person, &ask.uri, &progress);
                });
            }
            let _ = tell.send(Some(said(told)));
        });
        answer
    };
    let copy = with_archives(data_dir, |archives| {
        archives.copy(context, window, ask, start)
    });
    let Copying {
        progress,
        mut answer,
    } = match copy.unwrap_or_else(|| Err(not_opened())) {
        Ok(copy) => copy,
        Err(refusal) => return refusal,
    };
    if let ArchiveCall::Copying { copying: Now::Stop } = ask.call {
        progress.stop.store(true, Ordering::Release);
        return said(Ok(json!({})));
    }
    let ended = async {
        while !over() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::select! {
        told = answer.wait_for(Option::is_some) => {
            let told = told.ok().and_then(|told| told.clone());
            with_archives(data_dir, |archives| archives.copy_is_told(context, &ask.uri));
            told.unwrap_or_else(|| refused("unavailable", say!("server.home_could_not_finish_this_try_again")))
        }
        () = tokio::time::sleep(COPY_WAIT) => {
            let mut working = refused("working", say!("server.home_is_still_copying"));
            working["done"] = json!(progress.done.load(Ordering::Acquire));
            working["of"] = json!(progress.of.load(Ordering::Acquire));
            working
        }
        () = ended => refused("stopped", say!("server.archive_was_closed")),
    }
}

/// As much of `text` as fits the way to the app, where a control character
/// takes six bytes.
fn as_much_as_fits(text: &str) -> &str {
    let mut left = MAX_LIST_BYTES;
    let end = text.char_indices().find(|(_, ch)| {
        let size = match ch {
            '"' | '\\' | '\n' | '\r' | '\t' => 2,
            ch if ch.is_control() => 6,
            ch => ch.len_utf8(),
        };
        let full = size > left;
        left = left.saturating_sub(size);
        full
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// Whether this place is in one of the folders that Home keeps for itself.
fn is_homes_own(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or_default().trim();
    let own = [".appdata", ".trash"];
    own.iter().any(|name| folds_to_segment(first, name))
}

/// The places in the archive that Library is asked for. `into_root` is a copy
/// into the folder that Home's own folders are in.
fn plan(
    list: &Listing,
    items: &[(u32, u32)],
    everything: bool,
    into_root: bool,
) -> Result<(Vec<String>, BTreeSet<String>), Value> {
    if everything && list.truncated {
        return Ok((vec![WHOLE_ARCHIVE.into()], BTreeSet::new()));
    }
    let all = [(0, list.items.len().saturating_sub(1) as u32)];
    let ranges = if everything { &all[..] } else { items };
    let mut paths: BTreeSet<&str> = BTreeSet::new();
    let mut blocked: BTreeSet<&str> = BTreeSet::new();
    let mut next = 0;
    for (first, last) in ranges {
        let known = list.items.get(*first as usize..=*last as usize);
        let Some(known) = known.filter(|_| *first >= next && first <= last) else {
            return Err(nothing_to_copy());
        };
        next = last + 1;
        for item in known {
            let own = everything && into_root && is_homes_own(&item.path);
            let into = match item.blocked || own {
                true => &mut blocked,
                false => &mut paths,
            };
            into.insert(&item.path);
        }
    }
    // A folder stands for all that is in it. It is made with the first file in
    // it, so Library is asked only for one with nothing in it.
    let folders = list.items.iter().filter(|item| item.folder);
    let folders: Vec<_> = folders.map(|item| item.path.as_str()).collect();
    for folder in folders {
        let inside = format!("{folder}/");
        let after = paths.range(inside.as_str()..).next();
        if after.is_some_and(|path| path.starts_with(&inside)) {
            paths.remove(folder);
        }
    }
    if paths.is_empty() {
        return Err(nothing_to_copy());
    }
    let paths = paths.into_iter().map(String::from).collect();
    Ok((paths, blocked.into_iter().map(String::from).collect()))
}

impl Library<'_> {
    async fn read_list(&self) -> Result<Arc<Listing>, Value> {
        let object = self.object().await?;
        extractable(&object)?;
        let asked = json!({ "uri": self.uri, "most": MOST_ITEMS });
        let listed = self.ask("archive_entries", asked, NOT_READ).await?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let entries = listed["entries"].as_array().into_iter().flatten();
        let items = entries.map(|entry| Item {
            path: text(&entry["path"]),
            folder: entry["kind"] == "directory",
            blocked: entry["kind"] == "blocked" || entry["safety"]["status"] != "safe",
            size: entry["size"].as_u64(),
            modified: entry["modified_at"].as_u64(),
        });
        let list = Arc::new(Listing {
            name: text(&object["name"]),
            revision: text(&listed["object"]["revision"]),
            items: items.collect(),
            truncated: listed["limits"]["truncated"] == true,
            truncated_reason: listed["limits"]["truncated_reason"]
                .as_str()
                .map(String::from),
            note: listed["note"].as_str().map(String::from),
        });
        with_archives(self.data_dir, |archives| {
            archives.keep_list(self.context, self.uri, list.clone());
        });
        Ok(list)
    }

    /// The list that the person saw.
    async fn list_of(&self, revision: &str) -> Result<Arc<Listing>, Value> {
        let known = with_archives(self.data_dir, |archives| {
            archives.list(self.context, self.uri)
        });
        let known = known.flatten().filter(|list| list.revision == revision);
        let list = match known {
            Some(list) => list,
            None => self.read_list().await?,
        };
        (list.revision == revision)
            .then_some(list)
            .ok_or_else(changed)
    }

    /// Asks Library about the archive that the person saw, and says so when it
    /// is another one by now.
    async fn ask_of(&self, revision: &str, op: &str, asked: Value) -> Result<Value, Value> {
        let told = self.ask_why_of(revision, op, asked).await;
        told.map_err(|(refusal, _)| refusal)
    }

    /// The same, and beside a refusal Library's own code for it. It is empty when
    /// the archive itself is another one now.
    async fn ask_why_of(
        &self,
        revision: &str,
        op: &str,
        mut asked: Value,
    ) -> Result<Value, (Value, String)> {
        asked["uri"] = json!(self.uri);
        asked["if_revision"] = json!(revision);
        let told = self.ask_why(op, asked, NOT_READ).await;
        let Err(refusal) = told else { return told };
        match self.object().await {
            Ok(object) if object["revision"] != revision => Err((changed(), String::new())),
            _ => Err(refusal),
        }
    }

    pub(super) async fn part(&self, from: u32, revision: &str) -> Result<Value, Value> {
        let list = match from {
            0 => self.read_list().await?,
            _ => self.list_of(revision).await?,
        };
        let (mut entries, mut size) = (Vec::new(), 0);
        for item in list.items.iter().skip(from as usize) {
            let shown = crate::auth::printable_text(&item.path);
            let row = json!({
                "shown": &shown[..shown.floor_char_boundary(MOST_SHOWN)],
                "folder": item.folder,
                "blocked": item.blocked,
                "size": item.size,
                "modified": item.modified,
            });
            size += row.to_string().len() + 1;
            if size > MAX_LIST_BYTES && !entries.is_empty() {
                break;
            }
            entries.push(row);
        }
        let mut part = json!({
            "name": crate::auth::printable_text(&list.name),
            "revision": list.revision,
            "from": from,
            "total": list.items.len(),
            "truncated": list.truncated,
            "truncated_reason": list.truncated_reason,
            "entries": entries,
        });
        if from == 0 {
            let folders = self.folders().await?.into_iter();
            let folder = |folder: Folder| json!({"id": folder.id, "label": folder.label});
            part["folders"] = folders.map(folder).collect();
            let key = unfinished_key(self.context.principal_id(), self.uri);
            let left = with_archives(self.data_dir, |archives| {
                archives.unfinished.get(&key).copied()
            });
            let left = left.flatten().map(|(done, of)| {
                format!(
                    say!("server.home_stopped_copying_from_this_archive"),
                    done = done,
                    of = of
                )
            });
            let notes: Vec<_> = left.into_iter().chain(list.note.clone()).collect();
            part["note"] = json!((!notes.is_empty()).then(|| notes.join(" ")));
        }
        Ok(part)
    }

    pub(super) async fn look(&self, number: u32, revision: &str) -> Result<Value, Value> {
        let list = self.list_of(revision).await?;
        let item = list.items.get(number as usize);
        let item = item.filter(|item| !item.blocked && !item.folder);
        let item =
            item.ok_or_else(|| refused("refused", say!("server.this_is_no_file_in_this_archive")))?;
        let asked = json!({ "entry": item.path, "entry_number": number });
        let read = self
            .ask_of(revision, "archive_preview_entry", asked)
            .await?;
        let text = read["preview"]["text"].as_str();
        let shown = text.map(as_much_as_fits);
        let cut = shown.map(str::len) != text.map(str::len);
        Ok(json!({
            "text": shown,
            "truncated": cut || read["preview"]["truncated"] == true,
        }))
    }

    /// The person's own folder, where their record says that it is.
    fn root(&self) -> Result<String, Value> {
        let person = self.context.principal_id();
        crate::auth::principal_stored_localhost_root(Some(self.data_dir), person).map_err(|_| {
            refused(
                "unavailable",
                say!("server.home_cannot_find_your_files_now_try_again"),
            )
        })
    }

    /// The folder to copy into: one of the list by its short name, or any
    /// other one of the person by its address in Library. `inside` is the name
    /// of a new folder in it.
    async fn target(&self, named: &str, inside: &str) -> Result<Folder, Value> {
        let root = self.root()?;
        let no_folder = || refused("refused", say!("server.choose_a_folder_of_your_library"));
        let mut folder = match named.starts_with("localhost://") {
            false => {
                let mut folders = self.folders().await?.into_iter();
                folders
                    .find(|known| known.id == named)
                    .ok_or_else(no_folder)?
            }
            true if !may_be_opened(named) => return Err(no_folder()),
            true => {
                let own = named
                    .strip_prefix(&root)
                    .and_then(|path| path.strip_prefix('/'));
                let place = own.filter(|path| !is_homes_own(path));
                let place = place.or_else(|| named.strip_prefix(SPACES));
                let label = match place {
                    Some(place) => crate::auth::printable_text(place),
                    None if named == root => "your files".to_string(),
                    None => return Err(no_folder()),
                };
                let (id, uri) = (named.to_string(), named.to_string());
                Folder { id, label, uri }
            }
        };
        if !inside.is_empty() {
            let name = inside.trim();
            let bad = name != inside
                || matches!(name, "." | "..")
                || name.len() > 255
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control);
            if bad || folder.uri.starts_with(SPACES) {
                return Err(refused(
                    "refused",
                    say!("server.this_new_folder_cannot_be_made_here"),
                ));
            }
            folder.uri = format!("{}/{name}", folder.uri.trim_end_matches('/'));
            folder.label = format!("{}/{name}", folder.label);
        }
        Ok(folder)
    }

    async fn copy_out(&self, call: &ArchiveCall, progress: &Progress) -> Result<Value, Value> {
        let ArchiveCall::CopyOut {
            items,
            everything,
            folder,
            inside,
            same_name,
            revision,
        } = call
        else {
            return Err(not_opened());
        };
        let to = self.target(folder, inside).await?;
        if to.uri.starts_with(SPACES) && same_name != "replace" {
            const ONLY: &str = say!("server.in_a_space_a_new_file_takes_the_place_of_a");
            return Err(refused("refused", ONLY));
        }
        let list = self.list_of(revision).await?;
        let root = self.root()?;
        let into_root = to.uri.trim_end_matches('/') == root;
        let (paths, mut blocked) = plan(&list, items, *everything, into_root)?;
        // The whole of a list that ends early has no number.
        let known = if list.truncated && *everything {
            0
        } else {
            paths.len()
        };
        progress.of.store(known, Ordering::Release);
        let (mut written, mut skipped, mut why, mut stopped) = (0, 0, None, false);
        let mut first_blocked = Value::Null;
        // Whoever copies into a new folder can copy more into that same one. A
        // folder that was there before is not taken for it.
        let made = with_archives(self.data_dir, |archives| {
            let file = archives.file(self.context, self.uri)?;
            file.made.get(&to.uri).cloned()
        });
        let mut destination_mark = made.flatten().filter(|_| !inside.is_empty());
        let was_made = destination_mark.is_some();
        let folder_is = |mark: Option<&String>| {
            with_archives(self.data_dir, |archives| {
                archives.folder_is(self.context, self.uri, &to.uri, mark);
            })
        };
        let parts = extractions(&list, &paths, to.uri.starts_with(SPACES));
        for (step, paths) in parts.into_iter().enumerate() {
            let open = has_archive_open(self.data_dir, self.context, self.uri);
            if progress.stop.load(Ordering::Acquire) || !open {
                stopped = true;
                break;
            }
            let mut asked = json!({
                "destination_uri": to.uri,
                "entries": paths,
                "conflict_policy": same_name,
            });
            if !inside.is_empty() {
                if let Some(mark) = &destination_mark {
                    asked["if_destination"] = json!(mark);
                } else if step == 0 {
                    asked["create_new_destination"] = json!(true);
                } else {
                    why = Some(say!("server.this_changed_meanwhile_look_at_the_list_again").into());
                    break;
                }
            }
            // The plan groups equal paths into one step. Keep each selected
            // occurrence in that step, even when two rows have the same name.
            if !everything {
                let numbers = items.iter().flat_map(|&(first, last)| first..=last);
                let selected = numbers.filter(|&number| {
                    let item = &list.items[number as usize];
                    !item.blocked && paths.binary_search(&item.path).is_ok()
                });
                asked["entry_numbers"] = json!(selected.collect::<Vec<_>>());
            }
            let copied = match self
                .ask_why_of(revision, "archive_extract_entries", asked)
                .await
            {
                Ok(copied) => copied,
                Err((refusal, code)) if progress.done.load(Ordering::Acquire) == 0 => {
                    // Another folder stands there, or none. After any other
                    // refusal it is still the one that this archive made.
                    if was_made && code == "stale_revision" {
                        folder_is(None);
                    }
                    return Err(refusal);
                }
                Err((refusal, _)) => {
                    why = refusal["message"].as_str().map(String::from);
                    break;
                }
            };
            if step == 0 && !inside.is_empty() && !was_made {
                destination_mark = copied["destination_mark"].as_str().map(String::from);
                folder_is(destination_mark.as_ref());
            }
            let done = &copied["receipt"]["progress"];
            written += done["written_entries"].as_u64().unwrap_or_default();
            skipped += done["skipped_entries"].as_u64().unwrap_or_default();
            // Library names an item with a wrong name in every step, chosen or
            // not.
            let named = copied["blocked"].as_array().into_iter().flatten();
            for item in named {
                let Some(path) = item["path"].as_str() else {
                    continue;
                };
                if *everything || !list.blocks(path) {
                    blocked.insert(path.into());
                    if first_blocked.is_null() {
                        first_blocked = json!({ "path": path, "reason": item["reason"] });
                    }
                }
            }
            progress.done.fetch_add(paths.len(), Ordering::AcqRel);
            #[cfg(test)]
            if step == 0 {
                if let Some(after_first) = &progress.after_first {
                    after_first();
                }
            }
        }
        Ok(json!({
            "folder": to.label,
            "written": written,
            "skipped": skipped,
            "blocked": blocked.len(),
            "first_blocked": first_blocked,
            "stopped": stopped,
            "why": why,
        }))
    }
}

#[cfg(test)]
#[path = "large_tests.rs"]
mod tests;
