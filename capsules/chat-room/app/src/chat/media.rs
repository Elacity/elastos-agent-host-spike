//! Pictures and files of messages: shown, opened and saved.

use super::*;

#[derive(Debug)]
struct Loading {
    file: Attached,
    from: Source,
    bytes: Vec<u8>,
}

#[derive(Debug, Default)]
pub(super) struct Pictures {
    ready: VecDeque<(String, u64)>,
    loading: Option<Loading>,
    /// How often each one failed, and whether it waits for its next try.
    failed: BTreeMap<String, (u32, bool)>,
}

/// Home looked at it and shows no such picture.
const NEVER: u32 = u32::MAX;

/// Which message a file belongs to: none for the room of a Home.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Source(Option<(String, String)>);

impl Source {
    fn of(talk: &str, message: &Message) -> Self {
        let friend = (talk != SHARED).then(|| (talk.to_string(), message.key.clone()));
        Self(friend)
    }

    fn params(&self, file: &str) -> Value {
        match &self.0 {
            Some((talk, message)) => {
                json!({ "file": file, "conversation": talk, "message": message })
            }
            None => json!({ "file": file }),
        }
    }

    fn part(&self, file: &str, from: u64) -> Value {
        let mut params = self.params(file);
        params["from"] = json!(from);
        params
    }
}

/// A file of a message that goes to the person's Library or device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saving {
    pub window: u32,
    pub name: String,
    pub size: u64,
    pub from: u64,
    file: String,
    source: Source,
    number: u64,
    save: Option<u64>,
}

/// A picture of a message as large as the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shows {
    pub file: Attached,
    pub from: Source,
}

fn can_show(file: &Attached) -> bool {
    file.picture && file.size <= FILE_MAX && PICTURE_TYPES.contains(&file.media_type.as_str())
}

impl Chat {
    pub fn picture_is_ready(&self, file: &str) -> bool {
        self.pictures.ready.iter().any(|(ready, _)| ready == file)
    }

    /// It is on its way, or will be tried again.
    pub fn picture_comes(&self, file: &Attached) -> bool {
        let failed = self.pictures.failed.get(&file.id);
        let failed = failed.map_or(0, |(times, _)| *times);
        can_show(file) && !self.picture_is_ready(&file.id) && failed < TRIES
    }

    /// Whoever comes back to a conversation sees it tried again.
    pub(super) fn try_pictures_again(&mut self) {
        self.pictures.failed.retain(|_, (times, _)| *times == NEVER);
    }

    /// One picture at a time, the ones first that were not tried yet.
    pub fn load_a_picture(&mut self) {
        if self.pictures.loading.is_some() {
            return;
        }
        // Reserve space for the whole selection, including pictures already
        // loaded. Otherwise every eviction creates another immediate read.
        let mut wanted: Vec<(Source, Attached)> = Vec::new();
        for it in self.windows.values().filter(|it| it.looks()) {
            let Some(talk) = it.talk.as_deref() else {
                continue;
            };
            if let Some(Front::Files { message }) = &it.front {
                let files = message.attached();
                wanted.extend(files.map(|file| (Source::of(talk, message), file.clone())));
            }
            let Some(list) = self.talks.get(talk) else {
                continue;
            };
            let rows = list.told().filter_map(|block| list.block(block));
            let rows = rows.flat_map(|(first, rows)| (first..).zip(rows));
            for (_, row) in rows.filter(|(at, _)| it.pictures.contains(at)) {
                // A row has room for one picture.
                if let Some(file) = row.attached().find(|file| can_show(file)) {
                    wanted.push((Source::of(talk, row), file.clone()));
                }
            }
        }
        let mut space = PICTURES_BYTES;
        let mut selected = BTreeSet::new();
        let failed = |file: &Attached| {
            let failed = self.pictures.failed.get(&file.id);
            failed.copied().unwrap_or_default()
        };
        let due = |(_, file): &(Source, Attached)| {
            if !can_show(file)
                || file.size > space
                || failed(file).0 >= TRIES
                || selected.len() >= PICTURES_MAX
                || !selected.insert(file.id.clone())
            {
                return false;
            }
            space -= file.size;
            !self.picture_is_ready(&file.id) && !failed(file).1
        };
        let found = wanted.into_iter().filter(due);
        let found = found.min_by_key(|(_, file)| failed(file).0);
        // The first ones make room for the next. Those that are shown stay.
        let ready = self.pictures.ready.make_contiguous();
        ready.sort_by_key(|(ready, _)| selected.contains(ready));
        let Some((from, file)) = found else {
            return;
        };
        let params = from.part(&file.id, 0);
        let bytes = Vec::new();
        self.pictures.loading = Some(Loading { file, from, bytes });
        self.ask(What::Picture, "file_read", params);
    }

    pub(super) fn picture_came(&mut self, answer: Result<Value, No>) {
        let Some(loading) = &mut self.pictures.loading else {
            return;
        };
        let part = answer.ok().and_then(|found| {
            let part = crate::from_base64(found["data"].as_str()?)?;
            Some((part, found["size"].as_u64()?))
        });
        let Some((part, size)) = part.filter(|(_, size)| *size == loading.file.size) else {
            return self.picture_failed();
        };
        loading.bytes.extend(&part);
        let have = loading.bytes.len() as u64;
        if have > size || (have < size && part.is_empty()) {
            return self.picture_failed();
        }
        if have < size {
            let params = loading.from.part(&loading.file.id, have);
            return self.ask(What::Picture, "file_read", params);
        }
        let Some(Loading { file, bytes, .. }) = self.pictures.loading.take() else {
            return;
        };
        let total = bytes.len() as u64;
        self.acts.push(Act::PutPicture {
            name: file.id.clone(),
            media_type: file.media_type.clone(),
            bytes,
        });
        self.pictures.ready.push_back((file.id.clone(), total));
        self.pictures.failed.remove(&file.id);
        let mut all: u64 = self.pictures.ready.iter().map(|(_, size)| size).sum();
        while self.pictures.ready.len() > PICTURES_MAX || all > PICTURES_BYTES {
            let Some((gone, size)) = self.pictures.ready.pop_front() else {
                break;
            };
            all -= size;
            self.tell_file_again(&gone);
            self.acts.push(Act::ForgetPicture(gone));
        }
        self.tell_file_again(&file.id);
    }

    fn picture_failed(&mut self) {
        let Some(loading) = self.pictures.loading.take() else {
            return;
        };
        let file = loading.file.id;
        let failed = self.pictures.failed.entry(file.clone()).or_default();
        *failed = (failed.0 + 1, true);
        if failed.0 >= TRIES {
            // The row no longer says that it is loading.
            return self.tell_file_again(&file);
        }
        let pause = PAUSE_MAX_MS.min(500 << failed.0);
        self.later.push((pause, Later::Picture(file)));
    }

    pub(super) fn try_picture(&mut self, file: &str) {
        if let Some((_, waits)) = self.pictures.failed.get_mut(file) {
            *waits = false;
        }
    }

    /// Home did not take a picture. The message shows the file without it.
    pub fn picture_refused(&mut self, name: &str) {
        self.pictures.ready.retain(|(ready, _)| ready != name);
        self.pictures.failed.insert(name.into(), (NEVER, true));
        self.tell_file_again(name);
    }

    fn tell_file_again(&mut self, file: &str) {
        let rows = self.talks.values().flat_map(|list| list.rows());
        let holds = rows.filter(|row| row.attached().any(|it| it.id == file));
        // The same file can stand in more than one message.
        let keys: Vec<String> = holds.map(|row| row.key.clone()).collect();
        for key in keys {
            self.tell_again(&key);
        }
    }

    // -- opened and saved --------------------------------------------------------

    /// What one of the files of a message is asked to do.
    pub(super) fn file_pressed(
        &mut self,
        window: u32,
        press: Option<u64>,
        message: &Message,
        at: usize,
        does: &str,
    ) {
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        let (Some(talk), Some(file)) = (talk, message.attached().nth(at).cloned()) else {
            return;
        };
        let from = Source::of(&talk, message);
        match (does, press) {
            ("open", _) if self.picture_is_ready(&file.id) => {
                if let Some(it) = self.window(window) {
                    it.front = Some(Front::Picture(Shows { file, from }));
                }
            }
            // The app that fits the file opens it from the person's Library.
            ("open", Some(press)) => {
                self.say(window, "Opening…");
                let params = from.params(&file.id);
                self.ask(What::FileKeep { window, press }, "file_keep", params);
            }
            ("keep" | "save", Some(press)) => self.save(window, press, file, from, does == "keep"),
            _ => {}
        }
    }

    pub(super) fn file_is_kept(&mut self, window: u32, press: u64, answer: Result<Value, No>) {
        match answer {
            Ok(found) if found["object"].is_string() => {
                self.close_front(window);
                self.say(window, "");
                self.acts.push(Act::OpenApp {
                    window,
                    press,
                    app: "library",
                    start: json!({ "objectUri": found["object"], "action": "open" }),
                    otherwise: Some("This file is in your Library now. Open it there."),
                });
            }
            Ok(_) => self.say(window, "Home could not open this file. Try again."),
            Err(no) => self.say(window, no.said()),
        }
    }

    pub(super) fn save(
        &mut self,
        window: u32,
        press: u64,
        file: Attached,
        source: Source,
        library: bool,
    ) {
        if self.saving.is_some() {
            return self.say(window, "Wait until the other file is saved.");
        }
        let number = self.next_number();
        self.saving = Some(Saving {
            window,
            name: file.name.clone(),
            size: file.size,
            from: 0,
            file: file.id,
            source,
            number,
            save: None,
        });
        let file = NewFile {
            name: file.name,
            media_type: file.media_type,
            size: file.size,
            target: match library {
                true => Target::Library,
                false => Target::Device,
            },
        };
        self.acts.push(Act::StartSave { press, file });
    }

    /// Home took the save, or said why not.
    pub fn save_started(&mut self, save: Result<u64, String>) {
        let Some(saving) = &mut self.saving else {
            // The person stopped it in the meantime.
            self.acts.extend(save.ok().map(Act::CancelSave));
            return;
        };
        match save {
            Ok(save) => {
                saving.save = Some(save);
                let number = saving.number;
                self.save_a_part(number);
            }
            Err(words) => self.not_saved(words),
        }
    }

    /// A pause can end when its save is over, or another one goes on.
    pub(super) fn save_a_part(&mut self, number: u64) {
        let current = self.saving.as_ref().filter(|it| it.number == number);
        if let Some(saving) = current {
            let params = saving.source.part(&saving.file, saving.from);
            self.ask(What::SavePart(saving.number), "file_read", params);
        }
    }

    pub(super) fn part_to_save(&mut self, number: u64, answer: Result<Value, No>) {
        let Some(saving) = self.saving.as_ref().filter(|it| it.number == number) else {
            return;
        };
        let part = match answer {
            Ok(found) => crate::from_base64(found["data"].as_str().unwrap_or_default()),
            // Home counts the parts of a minute. The next one has room again.
            Err(no) if no.code == "busy" => {
                return self.later.push((BUSY_PAUSE_MS, Later::SavePart(number)));
            }
            Err(no) => return self.not_saved(no.said()),
        };
        match (part, saving.save) {
            (Some(part), Some(save)) if !part.is_empty() => {
                let from = saving.from;
                self.acts.push(Act::PutSave { save, from, part });
            }
            _ => self.not_saved("This file could not be read. Try again.".into()),
        }
    }

    /// Home has this part of the file.
    pub fn part_saved(&mut self, bytes: u64, taken: Result<(), String>) {
        if let Err(words) = taken {
            return self.not_saved(words);
        }
        let Some(saving) = &mut self.saving else {
            return;
        };
        saving.from += bytes;
        // After the last part Home says that the save ended.
        if saving.from < saving.size {
            let number = saving.number;
            self.save_a_part(number);
        }
    }

    fn not_saved(&mut self, words: String) {
        if let Some(saving) = self.saving.take() {
            self.acts.extend(saving.save.map(Act::CancelSave));
            self.say(saving.window, words);
        }
    }

    pub(super) fn stop_saving(&mut self) {
        if let Some(saving) = self.saving.take() {
            self.acts.extend(saving.save.map(Act::CancelSave));
            self.say(saving.window, "The file was not saved.");
        }
    }

    pub(super) fn save_ended(&mut self, save: u64, ending: Ending) {
        let Some(saving) = self.saving.take_if(|saving| saving.save == Some(save)) else {
            return;
        };
        let words = match ending {
            Ending::Done(_) => {
                let name = theirs(&saving.name);
                format!("Saved {name}.")
            }
            Ending::Failed(refused) => refused.said,
            Ending::Cancelled => "The file was not saved.".into(),
        };
        self.say(saving.window, words);
    }
}
