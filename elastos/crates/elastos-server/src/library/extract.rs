//! How Library takes the entries out of an archive and writes them to a folder.

use super::*;

/// `archive` is already printable.
fn too_many_archive_entries(archive: &str) -> anyhow::Error {
    anyhow!(
        say!("server.archive_holds_more_than_max_archive_extract"),
        archive = archive,
        MAX_ARCHIVE_EXTRACT_ENTRIES = MAX_ARCHIVE_EXTRACT_ENTRIES
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveConflictPolicy {
    KeepBoth,
    Replace,
    Skip,
}

impl ArchiveConflictPolicy {
    pub(super) fn parse(value: Option<&str>) -> anyhow::Result<Self> {
        match value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("keep_both")
            .to_ascii_lowercase()
            .replace(' ', "_")
            .as_str()
        {
            "keep_both" => Ok(Self::KeepBoth),
            "replace" => Ok(Self::Replace),
            "skip" => Ok(Self::Skip),
            other => bail!("unsupported archive conflict policy: {other}"),
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::KeepBoth => "keep_both",
            Self::Replace => "replace",
            Self::Skip => "skip",
        }
    }
}

#[derive(Debug)]
pub(super) struct ArchiveExtractOutcome {
    pub(super) new_entries: NewEntries,
    pub(super) replaced: usize,
    pub(super) entry_numbers: Option<BTreeSet<usize>>,
    pub(super) requested: BTreeSet<String>,
    pub(super) matched: BTreeSet<String>,
    pub(super) written: Vec<Value>,
    pub(super) skipped: Vec<Value>,
    pub(super) blocked: Vec<Value>,
    pub(super) processed_entries: usize,
    /// For [`archive_file_place`].
    pub(super) respelled: BTreeSet<String>,
}

impl ArchiveExtractOutcome {
    pub(super) fn new(requested: BTreeSet<String>) -> Self {
        Self {
            new_entries: NewEntries::default(),
            replaced: 0,
            entry_numbers: None,
            requested,
            matched: BTreeSet::new(),
            written: Vec::new(),
            skipped: Vec::new(),
            blocked: Vec::new(),
            processed_entries: 0,
            respelled: BTreeSet::new(),
        }
    }

    pub(super) fn mark_matched(&mut self, normalized_path: &str) {
        for selected in &self.requested {
            if Self::covers(selected, normalized_path) {
                self.matched.insert(selected.clone());
            }
        }
    }

    pub(super) fn is_selected(&self, index: usize, normalized_path: &str) -> bool {
        if let Some(numbers) = &self.entry_numbers {
            return numbers.contains(&index) && self.requested.contains(normalized_path);
        }
        self.requested
            .iter()
            .any(|selected| Self::covers(selected, normalized_path))
    }

    /// An entry covers itself and what is in it; the empty path is the archive.
    pub(super) fn covers(selected: &str, normalized_path: &str) -> bool {
        selected.is_empty()
            || normalized_path == selected
            || normalized_path
                .strip_prefix(selected)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    pub(super) fn finish_missing(&mut self) {
        for entry in self.requested.difference(&self.matched) {
            self.skipped.push(json!({
                "path": entry,
                "reason": "entry_not_found",
            }));
        }
    }
}

#[derive(Debug)]
pub(super) enum ArchiveExtractWrite {
    Directory { path: String },
    File { path: String, bytes: Vec<u8> },
}

pub(super) struct ArchiveSelection<'a> {
    pub(super) paths: &'a [String],
    pub(super) numbers: Option<BTreeSet<usize>>,
}

impl ArchiveSelection<'_> {
    pub(super) fn outcome(self) -> anyhow::Result<ArchiveExtractOutcome> {
        let mut outcome = ArchiveExtractOutcome::new(selected_archive_entries(self.paths)?);
        outcome.entry_numbers = self.numbers;
        Ok(outcome)
    }
}

pub(super) struct ArchiveExtractRequest<'a> {
    pub(super) source_uri: &'a str,
    pub(super) archive_name: &'a str,
    pub(super) destination_uri: &'a str,
    pub(super) entries: ArchiveSelection<'a>,
    pub(super) conflict_policy: Option<&'a str>,
    pub(super) cancel: bool,
    pub(super) create_new_destination: bool,
    pub(super) if_destination: Option<&'a str>,
}

pub(super) struct ArchiveExtractResponseInput<'a> {
    pub(super) destination_object: LibraryObject,
    pub(super) source_uri: &'a str,
    pub(super) destination_uri: &'a str,
    pub(super) archive_name: &'a str,
    pub(super) policy: ArchiveConflictPolicy,
    pub(super) status: &'a str,
    pub(super) outcome: ArchiveExtractOutcome,
    pub(super) cancel_requested: bool,
}

pub(super) fn extract_library_archive_entries(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
    (destination_uri, create_new_destination, if_destination): (&str, bool, Option<&str>),
    entries: ArchiveSelection<'_>,
    conflict_policy: Option<&str>,
    cancel: bool,
) -> anyhow::Result<Value> {
    if object_kind(data_dir, target)? != Some(NameKind::File) {
        bail!("library archive selected extraction target must be a file");
    }
    if is_runtime_private_uri(&target.localhost_root, &target.uri) {
        bail!("runtime-private Library archives cannot be selectively extracted");
    }
    let name = library_archive_name(target, "selected extraction")?;
    if !is_extractable_archive_name(&name) {
        bail!(
            "library archive selected extraction only supports .tar, .tar.gz, .tgz, and .zip archives"
        );
    }
    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    let request = ArchiveExtractRequest {
        source_uri: &target.uri,
        archive_name: &name,
        destination_uri,
        entries,
        conflict_policy,
        cancel,
        create_new_destination,
        if_destination,
    };
    extract_archive_entries_to_local_destination_in_context(data_dir, context, bytes, request)
}

// Slice 4b: only the WebSpace/local mixed arm still admits here.
pub(super) fn extract_archive_entries_to_local_destination(
    data_dir: &Path,
    principal_id: &str,
    bytes: Vec<u8>,
    request: ArchiveExtractRequest<'_>,
) -> anyhow::Result<Value> {
    extract_archive_entries_to_local_destination_in_context(
        data_dir,
        &LibraryContext::existing(data_dir, principal_id)?,
        bytes,
        request,
    )
}

/// The folder itself, independent of the files this copy adds to it.
fn destination_mark(data_dir: &Path, destination: &LibraryTarget) -> anyhow::Result<String> {
    let folder = held(data_dir, &destination.path)?;
    let metadata = folder.metadata()?;
    anyhow::ensure!(
        metadata.is_dir(),
        say!("server.this_changed_meanwhile_look_at_the_list_again")
    );
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino(), folder.made().ok().flatten())
    };
    #[cfg(not(unix))]
    let identity = metadata.created()?;
    let key = format!("{}:{identity:?}", destination.uri);
    Ok(hex::encode(Sha256::digest(key)))
}

pub(super) fn extract_archive_entries_to_local_destination_in_context(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    bytes: Vec<u8>,
    request: ArchiveExtractRequest<'_>,
) -> anyhow::Result<Value> {
    if !is_extractable_archive_name(request.archive_name) {
        bail!(
            "library archive selected extraction only supports .tar, .tar.gz, .tgz, and .zip archives"
        );
    }
    if request.create_new_destination && request.if_destination.is_some() {
        bail!(say!("server.this_new_folder_cannot_be_made_here"));
    }
    let destination = library_target_in_context(data_dir, context, request.destination_uri)?;
    if !request.create_new_destination && !is_folder_or_absent(data_dir, &destination)? {
        bail!("library archive selected extraction destination must be a directory");
    }
    let policy = ArchiveConflictPolicy::parse(request.conflict_policy)?;
    let mut outcome = request.entries.outcome()?;
    if request.cancel {
        let destination_object = library_object_in_context(data_dir, context, &destination.uri)?;
        return Ok(archive_extract_entries_response(
            ArchiveExtractResponseInput {
                destination_object,
                source_uri: request.source_uri,
                destination_uri: &destination.uri,
                archive_name: request.archive_name,
                policy,
                status: "cancelled",
                outcome,
                cancel_requested: true,
            },
        ));
    }

    let rule = StartWalkRule::new(data_dir, &destination.localhost_root);
    rule.folder(&destination.uri)?;
    let mut mark = None;
    if request.create_new_destination {
        if let Some(parent) = destination.path.parent() {
            let made = outcome.new_entries.folders(data_dir, parent);
            outcome.new_entries.rollback_if_full(data_dir, made)?;
        }
        match held(data_dir, &destination.path)?.make_folder() {
            Ok(()) => outcome.new_entries.new_folder(&destination.path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(library_refusal(
                    "name_taken",
                    say!("server.something_with_this_name_is_there_already"),
                ));
            }
            Err(err) => {
                outcome
                    .new_entries
                    .rollback_if_full(data_dir, Err(err.into()))?;
            }
        }
        mark = Some(destination_mark(data_dir, &destination)?);
    } else if let Some(expected) = request.if_destination {
        // Check under the same Library write lock as extraction. A missing
        // folder must not be created again by a continuation.
        if destination_mark(data_dir, &destination).as_deref().ok() != Some(expected) {
            return Err(library_refusal(
                "stale_revision",
                say!("server.this_changed_meanwhile_look_at_the_list_again"),
            ));
        }
    } else {
        let made = outcome.new_entries.folders(data_dir, &destination.path);
        outcome.new_entries.rollback_if_full(data_dir, made)?;
    }
    // Each selected entry is written as it is read: one file in memory.
    let read = read_selected_archive_entries(
        request.archive_name,
        bytes,
        None,
        &mut outcome,
        &mut |write, outcome| {
            apply_selected_archive_write_to_local(
                data_dir,
                context,
                (request.source_uri, &destination),
                &rule,
                write,
                policy,
                outcome,
            )
        },
    );
    if let Err(err) = outcome.new_entries.rollback_if_full(data_dir, read) {
        let full = is_full_disk(&err);
        if outcome.written.is_empty() || (full && outcome.replaced == 0) {
            return Err(err);
        }
        // A full disk rolls back new entries. Replacements stay in the folder.
        let (files, reason) = if full {
            (outcome.replaced, FULL_DISK_MESSAGE.to_owned())
        } else {
            let files = outcome.written.iter().filter(|it| it["kind"] == "file");
            (files.count(), err.to_string())
        };
        let _ = append_library_event_in_context(
            data_dir,
            context,
            "archive_extract_entries",
            &destination.uri,
            json!({
                "source_uri": request.source_uri,
                "destination_uri": destination.uri,
                "receipt": { "status": "stopped", "progress": { "written_entries": files } },
            }),
        );
        return Err(err.context(format!(
            say!("server.extraction_stopped_trim_end_matches_files_2"),
            trim_end_matches = reason.trim_end_matches('.'),
            files = files,
            uri = crate::auth::principal_root_home_relative_path(
                &destination.localhost_root,
                &destination.uri,
            )
        )));
    }
    outcome.finish_missing();
    let status = if outcome.blocked.is_empty() {
        "completed"
    } else {
        "completed_with_blocked_entries"
    };
    let destination_object = library_object_in_context(data_dir, context, &destination.uri)?;
    let mut response = archive_extract_entries_response(ArchiveExtractResponseInput {
        destination_object,
        source_uri: request.source_uri,
        destination_uri: &destination.uri,
        archive_name: request.archive_name,
        policy,
        status,
        outcome,
        cancel_requested: false,
    });
    if let Some(mark) = mark {
        response["destination_mark"] = json!(mark);
    }
    append_library_event_in_context(
        data_dir,
        context,
        "archive_extract_entries",
        &destination.uri,
        json!({
            "source_uri": request.source_uri,
            "destination_uri": destination.uri,
            "receipt": response.get("receipt").cloned().unwrap_or(Value::Null),
        }),
    )?;
    Ok(response)
}

/// Asks for the whole archive. An entry name never starts with `/`.
pub(super) const WHOLE_ARCHIVE: &str = "/";

pub(super) fn selected_archive_entries(entries: &[String]) -> anyhow::Result<BTreeSet<String>> {
    if entries == [WHOLE_ARCHIVE] {
        return Ok(BTreeSet::from([String::new()]));
    }
    let mut selected = BTreeSet::new();
    for entry in entries {
        if entry.is_empty() {
            continue;
        }
        selected.insert(normalized_archive_entry_path(entry)?);
    }
    if selected.is_empty() {
        bail!("library archive selected extraction requires at least one entry");
    }
    Ok(selected)
}

/// Receives each selected entry of an archive as it is read.
pub(super) type SelectedArchiveSink<'a> =
    dyn FnMut(ArchiveExtractWrite, &mut ArchiveExtractOutcome) -> anyhow::Result<()> + 'a;

/// Reads the selected entries of an archive, each bounded by
/// `ArchiveExpansion`, and hands each to `sink` as it is read (#449). A
/// caller that keeps every file passes `keep_budget`, their total.
pub(super) fn read_selected_archive_entries(
    name: &str,
    bytes: Vec<u8>,
    keep_budget: Option<u64>,
    outcome: &mut ArchiveExtractOutcome,
    sink: &mut SelectedArchiveSink<'_>,
) -> anyhow::Result<()> {
    let archive = crate::auth::printable_text(name);
    let mut expansion = match keep_budget {
        Some(budget) => ArchiveExpansion::with_keep_budget(&archive, budget),
        None => ArchiveExpansion::new(&archive),
    };
    if name.to_ascii_lowercase().ends_with(".zip") {
        check_selected_zip_entries(&archive, &bytes, outcome)?;
        read_selected_zip_entries(&mut expansion, bytes, outcome, sink)
    } else {
        // A tar's entry count and sizes are known only by passing over it,
        // so a first pass checks them before anything is written.
        check_selected_tar_entries(name, &archive, &bytes, outcome)?;
        read_selected_tar_entries(name, &mut expansion, &bytes, outcome, sink)
    }
}

#[cfg(test)]
pub(crate) fn check_zip_step(bytes: &[u8], paths: &[String]) -> anyhow::Result<()> {
    let outcome = ArchiveSelection {
        paths,
        numbers: None,
    }
    .outcome()?;
    check_selected_zip_entries("Trip.zip", bytes, &outcome)
}

/// The entry count and expansion of a selected ZIP extraction, by the sizes
/// the ZIP declares, checked before anything is written.
pub(super) fn check_selected_zip_entries(
    archive_display: &str,
    bytes: &[u8],
    outcome: &ArchiveExtractOutcome,
) -> anyhow::Result<()> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|err| anyhow!("invalid ZIP archive: {err}"))?;
    if archive.len() > MAX_ARCHIVE_EXTRACT_ENTRIES {
        return Err(too_many_archive_entries(archive_display));
    }
    let mut expansion = ArchiveExpansion::new(archive_display);
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?;
        let name = file
            .name()
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?;
        let selected = normalized_archive_entry_path(&name)
            .ok()
            .filter(|path| file.is_file() && outcome.is_selected(index, path));
        if let Some(path) = selected {
            expansion.admit(&crate::auth::printable_text(&path), file.size())?;
        }
    }
    Ok(())
}

/// The entry count and expansion of a selected tar extraction, read without
/// keeping any bytes.
pub(super) fn check_selected_tar_entries(
    name: &str,
    archive_display: &str,
    bytes: &[u8],
    outcome: &ArchiveExtractOutcome,
) -> anyhow::Result<()> {
    let mut expansion = ArchiveExpansion::new(archive_display);
    let (mut archive, input) = bounded_tar_archive(name, bytes);
    for (index, entry) in archive.entries()?.enumerate() {
        if index >= MAX_ARCHIVE_EXTRACT_ENTRIES {
            return Err(too_many_archive_entries(archive_display));
        }
        let entry = input.entry(archive_display, entry)?;
        let size = entry.size();
        let selected_file = tar_entry_name(&entry)
            .and_then(|name| normalized_archive_entry_path(&name))
            .ok()
            .filter(|path| {
                entry.header().entry_type().is_file() && outcome.is_selected(index, path)
            });
        match selected_file {
            Some(path) => expansion.admit(&crate::auth::printable_text(&path), size)?,
            None => expansion.pass_over(size)?,
        }
    }
    Ok(())
}

pub(super) fn read_selected_tar_entries(
    name: &str,
    expansion: &mut ArchiveExpansion<'_>,
    bytes: &[u8],
    outcome: &mut ArchiveExtractOutcome,
    sink: &mut SelectedArchiveSink<'_>,
) -> anyhow::Result<()> {
    let (mut archive, input) = bounded_tar_archive(name, bytes);
    for (index, entry) in archive.entries()?.enumerate() {
        if index >= MAX_ARCHIVE_EXTRACT_ENTRIES {
            return Err(too_many_archive_entries(expansion.archive));
        }
        let mut entry = input.entry(expansion.archive, entry)?;
        // Passing over an entry expands it too, selected or not.
        let size = entry.size();
        let normalized =
            match tar_entry_name(&entry).and_then(|name| normalized_archive_entry_path(&name)) {
                Ok(path) => path,
                Err(err) => {
                    outcome.blocked.push(json!({
                        "path": archive_entry_display_name(
                            &String::from_utf8_lossy(&entry.path_bytes()),
                            outcome.processed_entries,
                        ),
                        "reason": err.to_string(),
                    }));
                    expansion.pass_over(size)?;
                    continue;
                }
            };
        if !outcome.is_selected(index, &normalized) {
            expansion.pass_over(size)?;
            continue;
        }
        outcome.mark_matched(&normalized);
        outcome.processed_entries += 1;
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            expansion.pass_over(size)?;
            sink(ArchiveExtractWrite::Directory { path: normalized }, outcome)?;
            continue;
        }
        if !entry_type.is_file() {
            outcome.blocked.push(json!({
                "path": crate::auth::printable_text(&normalized),
                "reason": "library archive selected extraction rejects non-file archive entries",
            }));
            expansion.pass_over(size)?;
            continue;
        }
        let entry_bytes =
            expansion.read(&crate::auth::printable_text(&normalized), size, &mut entry)?;
        sink(
            ArchiveExtractWrite::File {
                path: normalized,
                bytes: entry_bytes,
            },
            outcome,
        )?;
    }
    Ok(())
}

/// ZIP entries are read by index, so only the selected files expand.
pub(super) fn read_selected_zip_entries(
    expansion: &mut ArchiveExpansion<'_>,
    bytes: Vec<u8>,
    outcome: &mut ArchiveExtractOutcome,
    sink: &mut SelectedArchiveSink<'_>,
) -> anyhow::Result<()> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|err| anyhow!("invalid ZIP archive: {err}"))?;
    if archive.len() > MAX_ARCHIVE_EXTRACT_ENTRIES {
        return Err(too_many_archive_entries(expansion.archive));
    }
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?;
        let raw_name = file
            .name()
            .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?
            .into_owned();
        let normalized = match normalized_archive_entry_path(&raw_name) {
            Ok(path) => path,
            Err(err) => {
                outcome.blocked.push(json!({
                    "path": archive_entry_display_name(&raw_name, index),
                    "reason": zip_name_refusal(file.name_raw(), err).to_string(),
                }));
                continue;
            }
        };
        if !outcome.is_selected(index, &normalized) {
            continue;
        }
        outcome.mark_matched(&normalized);
        outcome.processed_entries += 1;
        if file.is_dir() {
            drop(file);
            sink(ArchiveExtractWrite::Directory { path: normalized }, outcome)?;
            continue;
        }
        if !file.is_file() {
            outcome.blocked.push(json!({
                "path": crate::auth::printable_text(&normalized),
                "reason": "library archive selected extraction rejects non-file archive entries",
            }));
            continue;
        }
        let size = file.size();
        let entry_bytes =
            expansion.read(&crate::auth::printable_text(&normalized), size, &mut file)?;
        drop(file);
        sink(
            ArchiveExtractWrite::File {
                path: normalized,
                bytes: entry_bytes,
            },
            outcome,
        )?;
    }
    Ok(())
}

/// Whether a place below the person's root is in Trash or in the folders where
/// Home and the apps keep their own files. A chosen file may still be added
/// beside those folders; it replaces none that is there. From a whole archive
/// nothing goes there: its list may not show every entry.
pub(super) fn in_homes_own_folders(place: &str, whole_archive: bool) -> bool {
    let names: Vec<_> = place.split('/').skip(1).map(str::trim).collect();
    let is = |own| crate::provider_resource::folds_to_segment(names.first().unwrap_or(&""), own);
    is(".trash") || is(".appdata") && (whole_archive || names.len() > 2)
}

/// One selected entry lands where the start walk allows; one that would not
/// is listed as blocked, with its path, and nothing is written for it.
pub(super) fn apply_selected_archive_write_to_local(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    (source_uri, destination): (&str, &LibraryTarget),
    rule: &StartWalkRule,
    write: ArchiveExtractWrite,
    policy: ArchiveConflictPolicy,
    outcome: &mut ArchiveExtractOutcome,
) -> anyhow::Result<()> {
    let (path, folder) = match &write {
        ArchiveExtractWrite::Directory { path } => (path, true),
        ArchiveExtractWrite::File { path, .. } => (path, false),
    };
    let uri = archive_entry_uri(&destination.uri, Path::new(path))?;
    let whole_archive = outcome.requested.contains("");
    let place = &uri[destination.localhost_root.len()..];
    let allowed = if in_homes_own_folders(place, whole_archive) {
        // A chosen place that Library may not use at all refuses the request.
        if !whole_archive {
            library_target_from_root(data_dir, context.root(), &uri)?;
        }
        Err(anyhow!("Archive entries do not go into Home's own folders"))
    } else if folder {
        rule.folder(&uri)
    } else {
        rule.file(&uri)
    };
    if let Err(err) = allowed {
        outcome.blocked.push(json!({
            "path": crate::auth::printable_text(path),
            "reason": err.to_string(),
        }));
        return Ok(());
    }
    match write {
        ArchiveExtractWrite::Directory { path } => {
            create_selected_archive_directory(
                data_dir,
                context,
                destination,
                &path,
                &outcome.new_entries,
            )?;
            outcome.written.push(json!({
                "path": path,
                "uri": uri,
                "kind": "directory",
            }));
        }
        ArchiveExtractWrite::File { path, bytes } => {
            write_selected_archive_file(
                data_dir,
                context,
                (source_uri, destination),
                &path,
                &bytes,
                policy,
                outcome,
            )?;
        }
    }
    Ok(())
}

pub(super) async fn extract_archive_entries_to_webspace_destination(
    data_dir: &Path,
    registry: &ProviderRegistry,
    principal_id: &str,
    bytes: Vec<u8>,
    request: ArchiveExtractRequest<'_>,
) -> anyhow::Result<Value> {
    if request.create_new_destination || request.if_destination.is_some() {
        bail!(say!("server.this_new_folder_cannot_be_made_here"));
    }
    if !is_extractable_archive_name(request.archive_name) {
        bail!(
            "library archive selected extraction only supports .tar, .tar.gz, .tgz, and .zip archives"
        );
    }
    let destination_uri = clean_webspace_uri(request.destination_uri)?;
    let destination_object = webspace_stat_object(data_dir, registry, &destination_uri).await?;
    if destination_object.kind != "directory" {
        bail!("library archive selected extraction WebSpace destination must be a folder");
    }
    ensure_webspace_archive_write_allowed(registry, &destination_object).await?;
    let policy = ArchiveConflictPolicy::parse(request.conflict_policy)?;
    if policy != ArchiveConflictPolicy::Replace {
        bail!("Spaces archive write-back requires conflict_policy=replace until resolver adapters expose existence/conflict APIs");
    }
    let mut outcome = request.entries.outcome()?;
    if request.cancel {
        return Ok(archive_extract_entries_response(
            ArchiveExtractResponseInput {
                destination_object: webspace_archive_object(destination_object),
                source_uri: request.source_uri,
                destination_uri: &destination_uri,
                archive_name: request.archive_name,
                policy,
                status: "cancelled",
                outcome,
                cancel_requested: true,
            },
        ));
    }
    // Spaces write-back sends after reading, so it holds the selected files
    // in memory: at most MAX_ARCHIVE_SPACES_WRITE_BACK_BYTES of them, enforced
    // while each file is read.
    let mut writes = Vec::new();
    read_selected_archive_entries(
        request.archive_name,
        bytes,
        Some(MAX_ARCHIVE_SPACES_WRITE_BACK_BYTES),
        &mut outcome,
        &mut |write, _| {
            writes.push(write);
            Ok(())
        },
    )?;
    apply_selected_archive_writes_to_webspace(
        data_dir,
        registry,
        (request.source_uri, &destination_uri),
        writes,
        &mut outcome,
    )
    .await?;
    outcome.finish_missing();
    let status = if outcome.blocked.is_empty() {
        "completed"
    } else {
        "completed_with_blocked_entries"
    };
    let destination_object = webspace_stat_object(data_dir, registry, &destination_uri).await?;
    let response = archive_extract_entries_response(ArchiveExtractResponseInput {
        destination_object: webspace_archive_object(destination_object),
        source_uri: request.source_uri,
        destination_uri: &destination_uri,
        archive_name: request.archive_name,
        policy,
        status,
        outcome,
        cancel_requested: false,
    });
    append_library_event(
        data_dir,
        principal_id,
        "archive_extract_entries",
        &destination_uri,
        json!({
            "source_uri": request.source_uri,
            "destination_uri": destination_uri,
            "receipt": response.get("receipt").cloned().unwrap_or(Value::Null),
        }),
    )?;
    Ok(response)
}

pub(super) async fn ensure_webspace_archive_write_allowed(
    registry: &ProviderRegistry,
    destination: &LibraryObject,
) -> anyhow::Result<()> {
    if webspace_metadata_bool(destination, "readonly") != Some(false) {
        bail!("Spaces archive write-back requires a mutable destination Space");
    }
    let Some(adapter) = webspace_adapter_target(registry, destination).await? else {
        bail!("Spaces archive write-back requires a connected resolver adapter");
    };
    if !adapter.capabilities.contains("write_bytes") {
        bail!("Spaces archive write-back requires an adapter with write_bytes capability");
    }
    Ok(())
}

pub(super) async fn apply_selected_archive_writes_to_webspace(
    data_dir: &Path,
    registry: &ProviderRegistry,
    (source_uri, destination_uri): (&str, &str),
    writes: Vec<ArchiveExtractWrite>,
    outcome: &mut ArchiveExtractOutcome,
) -> anyhow::Result<()> {
    for write in writes {
        match write {
            ArchiveExtractWrite::Directory { path } => {
                let uri = archive_entry_uri(destination_uri, Path::new(&path))?;
                let mut receipt = webspace_mkdir(registry, &uri).await?;
                redact_resolver_private_fields(&mut receipt);
                outcome.written.push(json!({
                    "path": path,
                    "uri": uri,
                    "kind": "directory",
                    "webspace": {
                        "write_back": "materialized_directory_handle",
                        "provider_receipt": receipt,
                    },
                }));
            }
            ArchiveExtractWrite::File { path, bytes } => {
                write_selected_archive_webspace_file(
                    data_dir,
                    registry,
                    (source_uri, destination_uri),
                    &path,
                    &bytes,
                    outcome,
                )
                .await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn write_selected_archive_webspace_file(
    data_dir: &Path,
    registry: &ProviderRegistry,
    (source_uri, destination_uri): (&str, &str),
    normalized_path: &str,
    bytes: &[u8],
    outcome: &mut ArchiveExtractOutcome,
) -> anyhow::Result<()> {
    let uri = archive_entry_uri(destination_uri, Path::new(normalized_path))?;
    if uri == source_uri {
        outcome.blocked.push(json!({
            "path": crate::auth::printable_text(normalized_path),
            "reason": "The archive itself stays as it is",
        }));
        return Ok(());
    }
    ensure_webspace_archive_parent_dirs(registry, destination_uri, normalized_path).await?;
    let mut provider_receipt = webspace_write_bytes(registry, &uri, bytes, false, None).await?;
    redact_resolver_private_fields(&mut provider_receipt);
    let sync_receipt = webspace_sync_bytes(data_dir, registry, &uri).await?;
    if sync_receipt
        .get("fail_closed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        bail!("Spaces archive write-back failed to sync resolver bytes");
    }
    outcome.written.push(json!({
        "path": normalized_path,
        "uri": uri,
        "kind": "file",
        "size": bytes.len(),
        "webspace": {
            "write_back": "resolver_synced",
            "provider_receipt": provider_receipt,
            "sync_receipt": redacted_resolver_private_value(sync_receipt),
        },
    }));
    Ok(())
}

pub(super) fn webspace_archive_parent_uris(
    destination_uri: &str,
    normalized_path: &str,
) -> anyhow::Result<Vec<String>> {
    let mut uri = destination_uri.trim_end_matches('/').to_string();
    let mut parents = Vec::new();
    let mut components = normalized_path.split('/').peekable();
    while let Some(component) = components.next() {
        if components.peek().is_none() {
            break;
        }
        uri = child_uri(&uri, &crate::letter_forms::composed(component))?;
        parents.push(uri.clone());
    }
    Ok(parents)
}

pub(super) async fn ensure_webspace_archive_parent_dirs(
    registry: &ProviderRegistry,
    destination_uri: &str,
    normalized_path: &str,
) -> anyhow::Result<()> {
    for uri in webspace_archive_parent_uris(destination_uri, normalized_path)? {
        let _ = webspace_mkdir(registry, &uri).await?;
    }
    Ok(())
}

pub(super) fn create_selected_archive_directory(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    destination: &LibraryTarget,
    normalized_path: &str,
    new_entries: &NewEntries,
) -> anyhow::Result<()> {
    let uri = archive_entry_uri(&destination.uri, Path::new(normalized_path))?;
    let target = library_target_from_root(data_dir, context.root(), &uri)?;
    new_entries.folders(data_dir, &target.path)?;
    Ok(())
}

/// Where a file of an archive goes on this disk. A Mac finds `Photos/sea.jpg`
/// also as `photos/Sea.jpg`, but a file opens only at the place it was saved
/// for. So it goes into its folder as the disk writes that. `true` when the
/// file that is there has its name in other letters: that is another one.
/// `respelled` keeps the places of this extract that differ from their entry.
pub(super) fn archive_file_place(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    destination_uri: &str,
    path: &str,
    respelled: &mut BTreeSet<String>,
) -> anyhow::Result<(String, bool)> {
    let on_disk = |uri: &str| -> anyhow::Result<Option<String>> {
        let target = library_target_from_root(data_dir, context.root(), uri)?;
        let held = HeldName::hold(data_dir, target.path.strip_prefix(data_dir)?);
        // Nothing is there yet, or a link is on the way, which the write refuses.
        let Ok(name) = held.and_then(|held| held.name_on_disk()) else {
            return Ok(None);
        };
        child_uri(library_uri_parent(uri)?, &name.to_string_lossy()).map(Some)
    };
    // Whole letters, so a disk that compares bytes meets its own folders too.
    let path = crate::letter_forms::composed(path);
    let path = path.as_ref();
    let asked = archive_entry_uri(destination_uri, Path::new(path))?;
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut folder = destination_uri.trim_end_matches('/').to_string();
    for name in folders.split('/').filter(|name| !name.is_empty()) {
        let next = child_uri(&folder, name)?;
        folder = on_disk(&next)?.unwrap_or(next);
    }
    let file = child_uri(&folder, name)?;
    let there = on_disk(&file)?;
    let in_other_letters = there.is_some_and(|there| there != asked || respelled.contains(&there));
    if !in_other_letters && file != asked {
        respelled.insert(file.clone());
    }
    Ok((file, in_other_letters))
}

pub(super) fn write_selected_archive_file(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    (source_uri, destination): (&str, &LibraryTarget),
    normalized_path: &str,
    bytes: &[u8],
    policy: ArchiveConflictPolicy,
    outcome: &mut ArchiveExtractOutcome,
) -> anyhow::Result<()> {
    // Others who save there without end do not hold up Library.
    let mut more = 0..16;
    let target = loop {
        let (candidate_uri, in_other_letters) = archive_file_place(
            data_dir,
            context,
            &destination.uri,
            normalized_path,
            &mut outcome.respelled,
        )?;
        let target_uri = selected_archive_conflict_uri(
            data_dir,
            context,
            source_uri,
            (&candidate_uri, in_other_letters),
            normalized_path,
            policy,
            outcome,
        )?;
        let Some((target_uri, replaces)) = target_uri else {
            return Ok(());
        };
        let target = library_target_from_root(data_dir, context.root(), &target_uri)?;
        if let Some(parent) = target.path.parent() {
            outcome.new_entries.folders(data_dir, parent)?;
        }
        if replaces {
            context.write(data_dir, &target.uri, &target.path, bytes, false)?;
            outcome.replaced += 1;
            break target;
        }
        match outcome
            .new_entries
            .create(data_dir, context, &target, bytes)
        {
            // Something has the name by now, so the person's rule for that decides.
            Err(error) if says_name_is_taken(&error) && more.next().is_some() => {}
            made => {
                made?;
                break target;
            }
        }
    };
    outcome.written.push(json!({
        "path": normalized_path,
        "uri": target.uri,
        "kind": "file",
        "size": bytes.len(),
    }));
    Ok(())
}

/// Whether `candidate` names the same file as the archive being extracted.
fn is_source_archive(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    source_uri: &str,
    candidate: &LibraryTarget,
) -> bool {
    if candidate.uri == source_uri {
        return true;
    }
    let Ok(source) = library_target_from_root(data_dir, context.root(), source_uri) else {
        return false;
    };
    let (Ok(a), Ok(b)) = (
        held(data_dir, &candidate.path).and_then(|h| Ok(h.metadata()?)),
        held(data_dir, &source.path).and_then(|h| Ok(h.metadata()?)),
    ) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// The place of a file, and whether the file that is there now is replaced.
pub(super) fn selected_archive_conflict_uri(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    source_uri: &str,
    (candidate_uri, in_other_letters): (&str, bool),
    normalized_path: &str,
    policy: ArchiveConflictPolicy,
    outcome: &mut ArchiveExtractOutcome,
) -> anyhow::Result<Option<(String, bool)>> {
    let target = library_target_from_root(data_dir, context.root(), candidate_uri)?;
    let ancestor = crate::provider_resource::is_agent_signing_custody_ancestor(&target.uri);
    let there = object_kind(data_dir, &target)?;
    if there.is_none() {
        // Creating a file on the ancestor path would occupy the folder that
        // holds the signing key. Skip and KeepBoth only apply once it exists.
        // Test `library_archive_skip_and_keep_both_preserve_signing_key_ancestors`
        // fails if Replace of an existing ancestor is allowed.
        if ancestor {
            bail!(say!("server.this_folder_holds_an_agents_signing_key_and_7"));
        }
        return Ok(Some((candidate_uri.to_string(), false)));
    }
    if ancestor && matches!(policy, ArchiveConflictPolicy::Replace) {
        bail!(say!("server.this_folder_holds_an_agents_signing_key_and_7"));
    }
    let place = &target.uri[target.localhost_root.len()..];
    match policy {
        ArchiveConflictPolicy::Skip => {
            outcome.skipped.push(json!({
                "path": normalized_path,
                "uri": candidate_uri,
                "reason": "conflict_skipped",
            }));
            Ok(None)
        }
        ArchiveConflictPolicy::Replace if in_homes_own_folders(place, true) => {
            outcome.blocked.push(json!({
                "path": crate::auth::printable_text(normalized_path),
                "reason": "What is beside Home's own folders stays as it is",
            }));
            Ok(None)
        }
        ArchiveConflictPolicy::Replace
            if is_source_archive(data_dir, context, source_uri, &target) =>
        {
            outcome.blocked.push(json!({
                "path": crate::auth::printable_text(normalized_path),
                "reason": "The archive itself stays as it is",
            }));
            Ok(None)
        }
        // The old file stays until the new one takes its name, in one step.
        ArchiveConflictPolicy::Replace if !in_other_letters && there == Some(NameKind::File) => {
            Ok(Some((candidate_uri.to_string(), true)))
        }
        ArchiveConflictPolicy::Replace if !in_other_letters => {
            outcome.blocked.push(json!({
                "path": crate::auth::printable_text(normalized_path),
                "reason": "A folder or a link has this name and stays as it is",
            }));
            Ok(None)
        }
        ArchiveConflictPolicy::Replace | ArchiveConflictPolicy::KeepBoth => {
            let (parent_uri, name) = candidate_uri
                .rsplit_once('/')
                .ok_or_else(|| anyhow!("archive selected extraction target has no parent"))?;
            // The free name has whole letters too, as the first one has.
            let name = crate::letter_forms::composed(name);
            let free = unique_child_uri_in_context(data_dir, context, parent_uri, &name)?;
            Ok(Some((free, false)))
        }
    }
}

pub(super) fn archive_extract_entries_response(input: ArchiveExtractResponseInput<'_>) -> Value {
    let ArchiveExtractResponseInput {
        destination_object,
        source_uri,
        destination_uri,
        archive_name,
        policy,
        status,
        outcome,
        cancel_requested,
    } = input;
    let requested_entries = outcome.requested.len();
    let written_entries = outcome.written.len();
    let skipped_entries = outcome.skipped.len();
    let blocked_entries = outcome.blocked.len();
    json!({
        "schema": LIBRARY_ARCHIVE_EXTRACT_ENTRIES_SCHEMA,
        "object": destination_object,
        "source_uri": source_uri,
        "destination_uri": destination_uri,
        "family": archive_family_for_name(archive_name).unwrap_or("archive"),
        "conflict_policy": policy.as_str(),
        "written": outcome.written,
        "skipped": outcome.skipped,
        "blocked": outcome.blocked,
        "receipt": {
            "schema": "elastos.library.archive-extract-entries.receipt/v1",
            "status": status,
            "progress": {
                "requested_entries": requested_entries,
                "processed_entries": outcome.processed_entries,
                "written_entries": written_entries,
                "skipped_entries": skipped_entries,
                "blocked_entries": blocked_entries,
            },
            "cancel": {
                "supported": true,
                "requested": cancel_requested,
                "status": if cancel_requested { "cancelled_before_write" } else { "not_requested" },
                "mode": "bounded_synchronous_provider_operation",
            },
        },
    })
}

/// The new folder, and what the person should know about its names.
pub(super) fn extract_library_archive(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    target: &LibraryTarget,
) -> anyhow::Result<(String, Option<&'static str>)> {
    if object_kind(data_dir, target)? != Some(NameKind::File) {
        bail!("library archive extraction target must be a file");
    }
    if is_runtime_private_uri(&target.localhost_root, &target.uri) {
        bail!("runtime-private Library archives cannot be extracted");
    }
    let name = target
        .uri
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| anyhow!("library archive extraction target has no name"))?;
    if !is_extractable_archive_name(name) {
        bail!("library archive extraction only supports .tar, .tar.gz, .tgz, and .zip archives");
    }
    let parent_uri = target
        .uri
        .rsplit_once('/')
        .map(|(parent, _)| parent)
        .ok_or_else(|| anyhow!("library archive extraction target has no parent"))?;
    let destination_name = archive_extract_folder_name(name);
    let destination_uri =
        unique_child_uri_in_context(data_dir, context, parent_uri, &destination_name)?;
    let destination = library_target_in_context(data_dir, context, &destination_uri)?;
    let rule = StartWalkRule::new(data_dir, &destination.localhost_root);
    rule.folder(&destination.uri)?;

    let bytes = read_library_file_bytes_in_context(data_dir, context, target)?;
    let archive_display =
        crate::auth::principal_root_home_relative_path(&destination.localhost_root, &target.uri);
    let archive = WholeArchiveExtract {
        new_entries: NewEntries::default(),
        data_dir,
        context,
        archive: &archive_display,
        destination: &destination,
        rule: &rule,
        respelled: Default::default(),
        remaining: Default::default(),
    };
    // The first pass checks every entry against every rule (name, kind,
    // depth, count, expanded size) and writes nothing, so a refused archive
    // writes nothing.
    archive.run(name, &bytes, false)?;
    #[cfg(test)]
    if let Some(hook) = EXTRACT_BEFORE_WRITE_HOOK.with(|hook| hook.borrow_mut().take()) {
        hook(&destination.path);
    }
    // The second pass writes, into a folder it creates now and only if it
    // does not exist, so it never writes into a folder another request made
    // meanwhile. A read or write failure in it (a damaged entry, a file where
    // a folder is needed) stops the extraction. Only a full disk triggers
    // cleanup, and only files still bearing our own marks are removed.
    if let Err(err) = held(data_dir, &destination.path)?.make_folder() {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            bail!(
                say!("server.uri_appeared_while_the_archive_was_being"),
                uri = crate::auth::principal_root_home_relative_path(
                    &destination.localhost_root,
                    &destination.uri,
                )
            );
        }
        return Err(err.into());
    }
    archive.new_entries.new_folder(&destination.path);
    let result = archive.run(name, &bytes, true);
    if let Err(err) = archive.new_entries.rollback_if_full(data_dir, result) {
        if is_full_disk(&err) {
            return Err(err);
        }
        bail!(
            say!("server.extraction_stopped_trim_end_matches_files"),
            trim_end_matches = err.to_string().trim_end_matches('.'),
            uri = crate::auth::principal_root_home_relative_path(
                &destination.localhost_root,
                &destination.uri,
            )
        );
    }
    Ok((destination.uri, older_zip_names_note(name, &bytes)))
}

#[cfg(test)]
pub(super) type ExtractBeforeWriteHook = Box<dyn FnOnce(&Path)>;

#[cfg(test)]
thread_local! {
    /// Runs once between the checking pass and the writing pass of a whole
    /// extraction, with the destination folder's path.
    pub(super) static EXTRACT_BEFORE_WRITE_HOOK: std::cell::RefCell<Option<ExtractBeforeWriteHook>> =
        std::cell::RefCell::new(None);
}

/// One whole-archive extraction into a new Library folder. Each entry passes
/// the entry-name rule, is a file or folder, lands where the start walk
/// allows, the archive holds at most `MAX_ARCHIVE_EXTRACT_ENTRIES` entries,
/// and it expands within `ArchiveExpansion` (#449). A refusal names the entry
/// or the archive.
pub(super) struct WholeArchiveExtract<'a> {
    pub(super) new_entries: NewEntries,
    pub(super) data_dir: &'a Path,
    pub(super) context: &'a LibraryContext<'a>,
    /// Printable, for refusals.
    pub(super) archive: &'a str,
    pub(super) destination: &'a LibraryTarget,
    pub(super) rule: &'a StartWalkRule,
    /// For [`archive_file_place`].
    pub(super) respelled: std::cell::RefCell<BTreeSet<String>>,
    /// Count repeated names on the checking pass. Only the last file of
    /// each name is published, so every new file has one mark for rollback.
    pub(super) remaining: std::cell::RefCell<std::collections::BTreeMap<String, usize>>,
}

impl WholeArchiveExtract<'_> {
    pub(super) fn run(&self, name: &str, bytes: &[u8], write: bool) -> anyhow::Result<()> {
        if name.to_ascii_lowercase().ends_with(".zip") {
            self.zip(bytes, write)
        } else {
            self.tar(name, bytes, write)
        }
    }

    pub(super) fn tar(&self, name: &str, bytes: &[u8], write: bool) -> anyhow::Result<()> {
        let (mut archive, input) = bounded_tar_archive(name, bytes);
        let mut expansion = ArchiveExpansion::new(self.archive);
        for (index, entry) in archive.entries()?.enumerate() {
            if index >= MAX_ARCHIVE_EXTRACT_ENTRIES {
                return Err(too_many_archive_entries(self.archive));
            }
            let mut entry = input.entry(self.archive, entry)?;
            let raw_name = tar_entry_name(&entry)?;
            let entry_type = entry.header().entry_type();
            let kind = if entry_type.is_dir() {
                ArchiveEntryKind::Folder
            } else if entry_type.is_file() {
                ArchiveEntryKind::File
            } else {
                ArchiveEntryKind::Other
            };
            let size = entry.size();
            self.entry(&mut expansion, &raw_name, kind, size, &mut entry, write)?;
        }
        Ok(())
    }

    pub(super) fn zip(&self, bytes: &[u8], write: bool) -> anyhow::Result<()> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))
            .map_err(|err| anyhow!("invalid ZIP archive: {err}"))?;
        if archive.len() > MAX_ARCHIVE_EXTRACT_ENTRIES {
            return Err(too_many_archive_entries(self.archive));
        }
        let mut expansion = ArchiveExpansion::new(self.archive);
        for index in 0..archive.len() {
            let mut file = archive
                .by_index(index)
                .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?;
            let raw_name = file
                .name()
                .map_err(|err| anyhow!("invalid ZIP archive entry: {err}"))?
                .into_owned();
            let kind = if file.is_dir() {
                ArchiveEntryKind::Folder
            } else if file.is_file() {
                ArchiveEntryKind::File
            } else {
                ArchiveEntryKind::Other
            };
            if let Err(err) = archive_entry_path(&raw_name) {
                return Err(zip_name_refusal(file.name_raw(), err));
            }
            let size = file.size();
            self.entry(&mut expansion, &raw_name, kind, size, &mut file, write)?;
        }
        Ok(())
    }

    /// One entry: every rule, then, when `write`, its folder or file. A file
    /// is admitted by its declared size before any byte is read.
    pub(super) fn entry(
        &self,
        expansion: &mut ArchiveExpansion<'_>,
        raw_name: &str,
        kind: ArchiveEntryKind,
        size: u64,
        reader: &mut impl std::io::Read,
        write: bool,
    ) -> anyhow::Result<()> {
        let Some(entry_target) = self.entry_target(raw_name, kind)? else {
            return expansion.pass_over(size);
        };
        let shown = crate::auth::printable_text(raw_name);
        match kind {
            ArchiveEntryKind::Folder => {
                expansion.pass_over(size)?;
                if write {
                    self.new_entries
                        .folders(self.data_dir, &entry_target.path)?;
                }
            }
            _ if !write => {
                expansion.admit(&shown, size)?;
                *self
                    .remaining
                    .borrow_mut()
                    .entry(entry_target.uri)
                    .or_default() += 1;
            }
            _ => {
                let entry_bytes = expansion.read(&shown, size, reader)?;
                if let Some(left) = self.remaining.borrow_mut().get_mut(&entry_target.uri) {
                    *left -= 1;
                    if *left != 0 {
                        return Ok(());
                    }
                }
                let entry_target = self.place(&entry_target)?;
                if let Some(parent) = entry_target.path.parent() {
                    self.new_entries.folders(self.data_dir, parent)?;
                }
                self.new_entries
                    .create(self.data_dir, self.context, &entry_target, &entry_bytes)
                    .map_err(|error| {
                        names_the_file(error, &entry_target, ("extracted", "extract"))
                    })?;
            }
        }
        Ok(())
    }

    /// Where a file goes on this disk. One whose name the disk has already in
    /// other letters is another file and gets a free name.
    pub(super) fn place(&self, entry: &LibraryTarget) -> anyhow::Result<LibraryTarget> {
        let (data_dir, context) = (self.data_dir, self.context);
        let folder = &self.destination.uri;
        let path = entry.uri[folder.len()..].trim_start_matches('/');
        let respelled = &mut self.respelled.borrow_mut();
        let (mut uri, in_other_letters) =
            archive_file_place(data_dir, context, folder, path, respelled)?;
        if in_other_letters {
            let name = uri.rsplit('/').next().unwrap_or_default();
            uri = unique_child_uri_in_context(data_dir, context, library_uri_parent(&uri)?, name)?;
        }
        library_target_from_root(data_dir, context.root(), &uri)
    }

    /// Where an entry is written, after every rule; `None` for the archive
    /// root itself.
    pub(super) fn entry_target(
        &self,
        raw_name: &str,
        kind: ArchiveEntryKind,
    ) -> anyhow::Result<Option<LibraryTarget>> {
        let entry_path = archive_entry_path(raw_name)?;
        let entry_uri = archive_entry_uri(&self.destination.uri, Path::new(&entry_path))?;
        if entry_uri == self.destination.uri {
            return Ok(None);
        }
        match kind {
            ArchiveEntryKind::Folder => self.rule.folder(&entry_uri)?,
            ArchiveEntryKind::File => self.rule.file(&entry_uri)?,
            ArchiveEntryKind::Other => {
                bail!("library archive extraction rejects non-file archive entries")
            }
        }
        library_target_from_root(self.data_dir, self.context.root(), &entry_uri).map(Some)
    }
}
