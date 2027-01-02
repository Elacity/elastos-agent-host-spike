//! Photos and files of a chat between two people. They lie only on the two
//! Homes, under this person's own protection, in parts of a quarter megabyte:
//! a part is what one call carries, and a transfer goes on where it stopped.
//!
//! A file is whole when all parts are here and their hash is the one that the
//! signed message names. A message is accepted only when its files are whole, so
//! two ticks stand for the photos too. Before anybody hears that a file or a
//! part of it is here, its folder and the folders above it last on the disk.

use super::content::{file_name, is_file_id, media_type_of, DirectFile, MAX_FILE_BYTES};
use super::*;
use elastos_common::durable_file;
use sha2::{Digest as _, Sha256};
use std::io::ErrorKind;

pub(crate) const PART_BYTES: usize = 256 * 1024;
/// What one friend's files may take on this Home. Past it their Home keeps the
/// next file and tries again.
const MAX_BYTES_FROM_A_FRIEND: u64 = 2_000_000_000;
const MAX_UNFINISHED_FROM_A_FRIEND: usize = 10;
/// A file that no message names is removed after this time: one that was chosen
/// and not sent, or whose message never came.
const UNNAMED_OWN_FILE_SECS: u64 = 24 * 60 * 60;
const UNNAMED_FRIENDS_FILE_SECS: u64 = 30 * 24 * 60 * 60;
const BEGUN: &str = "begun.json";
const WHOLE: &str = "whole.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whose {
    Own,
    Friends,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct FileNote {
    size: u64,
    sha256: String,
    /// Told by this Home from the first bytes, once the file is whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media_type: Option<String>,
}

impl FileNote {
    fn is_for(&self, file: &DirectFile) -> bool {
        self.size == file.size && self.sha256 == file.sha256
    }
}

/// How many parts a file of this size has.
pub(crate) fn parts_of(size: u64) -> u32 {
    size.div_ceil(PART_BYTES as u64) as u32
}

fn part_length(size: u64, index: u32) -> usize {
    let from = u64::from(index) * PART_BYTES as u64;
    size.saturating_sub(from).min(PART_BYTES as u64) as usize
}

fn part_name(index: u32) -> String {
    format!("part-{index:05}")
}

impl DirectMessageStore {
    fn files_folder(&self, conversation: &str, whose: Whose) -> String {
        let conversation = hex::encode(Sha256::digest(conversation));
        let whose = match whose {
            Whose::Own => "own",
            Whose::Friends => "friend",
        };
        format!(
            ".AppData/ElastOS/Chat/files/{}/{whose}",
            &conversation[..32]
        )
    }

    #[cfg(all(test, unix))]
    pub(super) fn files_folder_for_test(&self, conversation: &str, whose: Whose) -> PathBuf {
        self.chat_object_path(&self.files_folder(conversation, whose))
            .unwrap()
    }

    fn file_object(
        &self,
        conversation: &str,
        whose: Whose,
        id: &str,
        name: &str,
    ) -> anyhow::Result<String> {
        anyhow::ensure!(is_file_id(id), "invalid chat file id");
        let folder = self.files_folder(conversation, whose);
        Ok(format!("{folder}/{id}/{name}"))
    }

    fn file_note(
        &self,
        conversation: &str,
        whose: Whose,
        id: &str,
        name: &str,
    ) -> anyhow::Result<Option<FileNote>> {
        let object = self.file_object(conversation, whose, id, name)?;
        self.read_chat_object(&object)?
            .map(|bytes| serde_json::from_slice(&bytes).context("invalid chat file note"))
            .transpose()
    }

    fn has_part(&self, conversation: &str, whose: Whose, id: &str, index: u32) -> bool {
        self.file_object(conversation, whose, id, &part_name(index))
            .and_then(|object| self.chat_object_path(&object))
            .is_ok_and(|path| path.exists())
    }

    fn has_all_parts(&self, conversation: &str, whose: Whose, file: &DirectFile) -> bool {
        (0..parts_of(file.size)).all(|index| self.has_part(conversation, whose, &file.id, index))
    }

    /// The kind of a whole file, or `None` while it is not whole.
    pub(crate) fn whole_file(
        &self,
        conversation: &str,
        whose: Whose,
        file: &DirectFile,
    ) -> anyhow::Result<Option<String>> {
        Ok(self
            .file_note(conversation, whose, &file.id, WHOLE)?
            .filter(|whole| whole.is_for(file))
            .and_then(|whole| whole.media_type)
            .filter(|_| self.has_all_parts(conversation, whose, file)))
    }

    /// Comes before anybody relies on what lies in the folder of a file, or on
    /// that folder being gone. Whoever wrote there may have failed or ended
    /// before it lasted, and a new file makes folders of its own.
    fn confirm_file(&self, conversation: &str, whose: Whose, id: &str) -> anyhow::Result<()> {
        let inside = self.chat_object_path(&self.file_object(conversation, whose, id, WHOLE)?)?;
        let folder = inside.parent().context("a chat file has no folder")?;
        let path = match folder.try_exists()? {
            true => inside.as_path(),
            false => folder,
        };
        durable_file::confirm(&self.data_root, path)?;
        Ok(())
    }

    /// Takes away the note that a file is whole, for good.
    fn forget_whole(&self, conversation: &str, whose: Whose, id: &str) -> anyhow::Result<()> {
        let path = self.chat_object_path(&self.file_object(conversation, whose, id, WHOLE)?)?;
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        durable_file::step()?;
        durable_file::sync_parent(&path)?;
        Ok(())
    }

    pub(crate) fn read_part(
        &self,
        conversation: &str,
        whose: Whose,
        file: &DirectFile,
        index: u32,
    ) -> anyhow::Result<Vec<u8>> {
        let object = self.file_object(conversation, whose, &file.id, &part_name(index))?;
        let bytes = self
            .read_chat_object(&object)?
            .ok_or_else(|| anyhow::anyhow!("a part of the chat file is missing"))?;
        anyhow::ensure!(
            bytes.len() == part_length(file.size, index),
            "a part of the chat file has another length"
        );
        Ok(bytes)
    }

    pub(super) fn check_files_are_here(
        &self,
        conversation: &str,
        files: &[DirectFile],
    ) -> anyhow::Result<()> {
        for file in files {
            if self
                .whole_file(conversation, Whose::Friends, file)?
                .is_none()
            {
                anyhow::bail!("direct message names a file that is not here yet");
            }
            self.confirm_file(conversation, Whose::Friends, &file.id)?;
        }
        Ok(())
    }

    /// What a friend's Home hears about a file of the message with this request
    /// id. It is said only once what it rests on lasts.
    pub(super) fn keep_part(
        &self,
        conversation: &str,
        message: &str,
        file: &DirectFile,
        part: Option<(u32, &[u8])>,
        now: u64,
    ) -> anyhow::Result<u32> {
        let lock = self.mutation_lock();
        let _guard = lock
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message mutation lock is poisoned"))?;
        // The person deleted the message here before its receipt got back.
        // Its files do not come again.
        if self.notes()?.is_file_deleted(conversation, message, file) {
            self.confirm()?;
            return Ok(parts_of(file.size));
        }
        // Keep quota reservation, writes, verification and confirmation together.
        let next = self.store_part(conversation, file, part, now)?;
        self.confirm_file(conversation, Whose::Friends, &file.id)?;
        Ok(next)
    }

    #[cfg(all(test, unix))]
    pub(super) fn take_part(
        &self,
        conversation: &str,
        file: &DirectFile,
        part: Option<(u32, &[u8])>,
        now: u64,
    ) -> anyhow::Result<u32> {
        self.keep_part(conversation, "test-file", file, part, now)
    }

    fn store_part(
        &self,
        conversation: &str,
        file: &DirectFile,
        part: Option<(u32, &[u8])>,
        now: u64,
    ) -> anyhow::Result<u32> {
        let whose = Whose::Friends;
        let parts = parts_of(file.size);
        if self.whole_file(conversation, whose, file)?.is_some() {
            return Ok(parts);
        }
        let whole = self.file_note(conversation, whose, &file.id, WHOLE)?;
        if whole.is_some_and(|whole| whole.is_for(file)) {
            // A note that an older removal left beside missing parts.
            self.forget_whole(conversation, whose, &file.id)?;
        }
        match self.file_note(conversation, whose, &file.id, BEGUN)? {
            Some(begun) => anyhow::ensure!(begun.is_for(file), "another file has this id"),
            None => {
                self.sweep_files(conversation, whose, UNNAMED_FRIENDS_FILE_SECS, now)?;
                self.check_room_for(conversation, file.size)?;
                self.write_file_note(conversation, whose, file, BEGUN, None)?;
            }
        }
        if let Some((index, bytes)) = part {
            anyhow::ensure!(
                index < parts && bytes.len() == part_length(file.size, index),
                "a part of the chat file has another length"
            );
            let object = self.file_object(conversation, whose, &file.id, &part_name(index))?;
            self.write_chat_object(&object, bytes)?;
        }
        let next = (0..parts)
            .find(|index| !self.has_part(conversation, whose, &file.id, *index))
            .unwrap_or(parts);
        if next < parts {
            return Ok(next);
        }
        let mut digest = Sha256::new();
        let mut media_type = None;
        for index in 0..parts {
            let bytes = self.read_part(conversation, whose, file, index)?;
            media_type.get_or_insert_with(|| media_type_of(&bytes));
            digest.update(&bytes);
        }
        if hex::encode(digest.finalize()) != file.sha256 {
            self.remove_file(conversation, whose, &file.id)?;
            return Ok(0);
        }
        self.write_file_note(conversation, whose, file, WHOLE, media_type)?;
        Ok(parts)
    }

    fn write_file_note(
        &self,
        conversation: &str,
        whose: Whose,
        file: &DirectFile,
        name: &str,
        media_type: Option<&str>,
    ) -> anyhow::Result<()> {
        let note = FileNote {
            size: file.size,
            sha256: file.sha256.clone(),
            media_type: media_type.map(str::to_string),
        };
        self.write_chat_object(
            &self.file_object(conversation, whose, &file.id, name)?,
            &serde_json::to_vec(&note)?,
        )
    }

    /// The ids of the files that lie here, and when each folder last changed.
    fn file_ids(&self, conversation: &str, whose: Whose) -> anyhow::Result<Vec<(String, u64)>> {
        let folder = self.chat_object_path(&self.files_folder(conversation, whose))?;
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry?;
            let Some(id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_file_id(&id) {
                continue;
            }
            let changed = entry.metadata()?.modified()?;
            let changed = changed.duration_since(UNIX_EPOCH).unwrap_or_default();
            ids.push((id, changed.as_secs()));
        }
        Ok(ids)
    }

    fn check_room_for(&self, conversation: &str, size: u64) -> anyhow::Result<()> {
        let mut bytes = size;
        let mut unfinished = 0;
        for (id, _) in self.file_ids(conversation, Whose::Friends)? {
            if let Some(begun) = self.file_note(conversation, Whose::Friends, &id, BEGUN)? {
                bytes = bytes.saturating_add(begun.size);
            }
            let whole = self.file_object(conversation, Whose::Friends, &id, WHOLE)?;
            unfinished += usize::from(!self.chat_object_path(&whole)?.exists());
        }
        anyhow::ensure!(
            bytes <= MAX_BYTES_FROM_A_FRIEND && unfinished < MAX_UNFINISHED_FROM_A_FRIEND,
            "no more room for files of this friend"
        );
        Ok(())
    }

    /// The files that messages of this conversation name.
    fn named_files(&self, conversation: &str, whose: Whose) -> anyhow::Result<BTreeSet<String>> {
        let mut named = BTreeSet::new();
        for entry in self.load()?.into_iter().flat_map(|state| state.messages) {
            let (_, message) = stored_message(&entry)?;
            if message.conversation_id == conversation
                && entry.incoming == (whose == Whose::Friends)
            {
                let content = DirectMessageContent::of(&message)?;
                named.extend(content.files.into_iter().map(|file| file.id));
            }
        }
        Ok(named)
    }

    fn sweep_files(
        &self,
        conversation: &str,
        whose: Whose,
        keep_secs: u64,
        now: u64,
    ) -> anyhow::Result<()> {
        let mut old = self.file_ids(conversation, whose)?;
        old.retain(|(_, changed)| changed.saturating_add(keep_secs) <= now);
        if old.is_empty() {
            return Ok(());
        }
        let named = self.named_files(conversation, whose)?;
        for (id, _) in old.iter().filter(|(id, _)| !named.contains(id)) {
            self.remove_file(conversation, whose, id)?;
        }
        Ok(())
    }

    pub(super) fn remove_file(
        &self,
        conversation: &str,
        whose: Whose,
        id: &str,
    ) -> anyhow::Result<()> {
        let inside = self.chat_object_path(&self.file_object(conversation, whose, id, WHOLE)?)?;
        let folder = inside.parent().context("a chat file has no folder")?;
        if !folder.try_exists()? {
            return Ok(());
        }
        durable_file::step()?;
        // The note goes first, so a stop never leaves it beside half a file.
        self.forget_whole(conversation, whose, id)?;
        match std::fs::remove_dir_all(folder) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        self.confirm_file(conversation, whose, id)
    }

    /// Removes the files of a deleted message that no other message names.
    pub(super) fn remove_unnamed(
        &self,
        conversation: &str,
        whose: Whose,
        files: &[DirectFile],
    ) -> anyhow::Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let lock = self.mutation_lock();
        let _guard = lock
            .lock()
            .map_err(|_| anyhow::anyhow!("direct message mutation lock is poisoned"))?;
        let named = self.named_files(conversation, whose)?;
        for file in files.iter().filter(|file| !named.contains(&file.id)) {
            self.remove_file(conversation, whose, &file.id)?;
        }
        Ok(())
    }

    /// Starts to keep a file that this person chose for the conversation.
    pub(crate) fn begin_own_file(
        &self,
        conversation: &str,
        name: &str,
        now: u64,
    ) -> anyhow::Result<OwnFile> {
        self.sweep_files(conversation, Whose::Own, UNNAMED_OWN_FILE_SECS, now)?;
        Ok(OwnFile {
            store: self.clone(),
            conversation: conversation.to_string(),
            id: random_hex()?,
            name: file_name(name),
            waiting: Vec::with_capacity(PART_BYTES),
            digest: Sha256::new(),
            size: 0,
            media_type: None,
            finished: false,
        })
    }
}

/// A file on its way from the person's device into the chat. Dropped before
/// [`OwnFile::finish`], it leaves nothing.
pub(crate) struct OwnFile {
    store: DirectMessageStore,
    conversation: String,
    id: String,
    name: String,
    waiting: Vec<u8>,
    digest: Sha256,
    size: u64,
    media_type: Option<&'static str>,
    finished: bool,
}

/// The file is empty or over the size limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileSizeRefused;

impl std::fmt::Display for FileSizeRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a chat file is empty or over 100 MB")
    }
}

impl std::error::Error for FileSizeRefused {}

impl OwnFile {
    pub(crate) fn push(&mut self, mut bytes: &[u8]) -> anyhow::Result<()> {
        if self.size + self.waiting.len() as u64 + bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(FileSizeRefused.into());
        }
        while !bytes.is_empty() {
            let room = PART_BYTES - self.waiting.len();
            let (now, later) = bytes.split_at(room.min(bytes.len()));
            self.waiting.extend_from_slice(now);
            bytes = later;
            if self.waiting.len() == PART_BYTES {
                self.write_part()?;
            }
        }
        Ok(())
    }

    fn write_part(&mut self) -> anyhow::Result<()> {
        let index = (self.size / PART_BYTES as u64) as u32;
        let object =
            self.store
                .file_object(&self.conversation, Whose::Own, &self.id, &part_name(index))?;
        self.media_type
            .get_or_insert_with(|| media_type_of(&self.waiting));
        self.store.write_chat_object(&object, &self.waiting)?;
        self.digest.update(&self.waiting);
        self.size += self.waiting.len() as u64;
        self.waiting.clear();
        Ok(())
    }

    pub(crate) fn finish(mut self) -> anyhow::Result<DirectFile> {
        if !self.waiting.is_empty() {
            self.write_part()?;
        }
        let Some(media_type) = self.media_type else {
            return Err(FileSizeRefused.into());
        };
        let file = DirectFile {
            id: self.id.clone(),
            name: self.name.clone(),
            media_type: media_type.to_string(),
            size: self.size,
            sha256: hex::encode(std::mem::take(&mut self.digest).finalize()),
        };
        self.store.write_file_note(
            &self.conversation,
            Whose::Own,
            &file,
            WHOLE,
            Some(media_type),
        )?;
        // The name lies beside the bytes until a message carries it.
        let object =
            self.store
                .file_object(&self.conversation, Whose::Own, &self.id, "file.json")?;
        self.store
            .write_chat_object(&object, &serde_json::to_vec(&file)?)?;
        self.store
            .confirm_file(&self.conversation, Whose::Own, &self.id)?;
        self.finished = true;
        Ok(file)
    }
}

impl Drop for OwnFile {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self
                .store
                .remove_file(&self.conversation, Whose::Own, &self.id);
        }
    }
}

impl DirectMessageStore {
    /// A file that was kept for this conversation, to put into a message.
    pub(crate) fn own_file(&self, conversation: &str, id: &str) -> anyhow::Result<DirectFile> {
        let object = self.file_object(conversation, Whose::Own, id, "file.json")?;
        let bytes = self
            .read_chat_object(&object)?
            .ok_or_else(|| anyhow::anyhow!("this chat file is not here"))?;
        let file: DirectFile = serde_json::from_slice(&bytes).context("invalid chat file note")?;
        anyhow::ensure!(
            file.id == id && self.whole_file(conversation, Whose::Own, &file)?.is_some(),
            "this chat file is not here"
        );
        Ok(file)
    }

    /// Comes before Home says that a message with these files of this person
    /// waits to go out.
    pub(super) fn confirm_own_files(
        &self,
        conversation: &str,
        files: &[DirectFile],
    ) -> anyhow::Result<()> {
        for file in files {
            anyhow::ensure!(
                self.whole_file(conversation, Whose::Own, file)?.is_some(),
                "this chat file is not here"
            );
            self.confirm_file(conversation, Whose::Own, &file.id)?;
        }
        Ok(())
    }

    /// Comes before a file goes out. The folders above it hold the message and
    /// its order too. A friend's Home may have a file that is gone from here.
    pub(super) fn confirm_going_out(
        &self,
        conversation: &str,
        file: &DirectFile,
    ) -> anyhow::Result<()> {
        match self.whole_file(conversation, Whose::Own, file)? {
            Some(_) => self.confirm_file(conversation, Whose::Own, &file.id),
            None => self.confirm(),
        }
    }
}

#[cfg(all(test, unix))]
#[path = "file_restart_tests.rs"]
mod restart_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_of_a_file_is_read_after_an_undo() {
        let note = FileNote {
            size: 3,
            sha256: "ab".into(),
            media_type: None,
        };
        let later = crate::home_secrets::of_a_later_version(&note, &[""]);
        assert_eq!(serde_json::from_value::<FileNote>(later).unwrap(), note);
    }
}
