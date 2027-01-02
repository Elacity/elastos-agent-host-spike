//! Files that go out: to Community, to the room of a Home, and with a message
//! to a contact.

use super::*;

/// Where a file for Community stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Looking,
    /// Home asks nobody here: this app shows the question once.
    Ask,
    Working,
    Posted,
    /// The file is shared, and the message with its link did not go out.
    NotPosted(String),
    Failed(String),
    /// Home's answer was lost. The same request posts a file at most once.
    Unsure,
    /// Sharing stopped in Library after such a loss.
    Stopped,
}

/// A file for Community, in the window that chose it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    pub name: String,
    pub size: u64,
    /// It is in the person's Library already.
    pub in_library: bool,
    pub step: Step,
    /// Its address, once Home has shared it.
    pub link: Option<String>,
    pub folder: Option<String>,
    /// An earlier try may have posted it.
    unsure: bool,
    number: u64,
    file: FileRef,
    revision: Option<String>,
    upload: Option<String>,
    request: String,
}

/// What a file that comes to Home is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Goes {
    Room,
    /// The post with this number.
    Post(u64),
    /// The file with this number, for a message to this contact.
    Friend(String, u64),
}

/// A file that goes to Home in parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bringing {
    pub window: u32,
    pub name: String,
    pub size: u64,
    pub from: u64,
    pub(super) goes: Goes,
    pub(super) number: u64,
    grant: String,
    media_type: String,
    upload: String,
    part: u32,
}

/// What lies beside the message field and goes with the next message to a
/// contact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tray {
    pub answers: Option<Answered>,
    pub files: Vec<Put>,
    /// Normally one per window. Closing a window can bring two together.
    pub(super) sends: VecDeque<messages::Pending>,
}

/// The message that the next one answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    pub message: String,
    pub own: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Put {
    pub number: u64,
    pub name: String,
    pub size: u64,
    /// Home's name for it, when all of it is there.
    pub kept: Option<String>,
    file: FileRef,
    /// Its bytes went to Home from here, so it did not come from Library.
    brought: bool,
}

impl Chat {
    /// The button for files belongs to one conversation. A file that was chosen
    /// for another one never comes here, because that button is gone.
    pub fn attach_id(&self, talk: &str) -> String {
        format!("attach-{}", self.number_of(talk))
    }

    /// The form for words belongs to one conversation too. Two people can have
    /// the same name, and what was written for one never goes to the other.
    pub fn write_id(&self, talk: &str) -> String {
        format!("write-{}", self.number_of(talk))
    }

    /// The conversation of a form, also when the window shows another one by now.
    pub(super) fn talk_of_form(&self, id: &str) -> Option<String> {
        let number = id.strip_prefix("write-")?.parse().ok()?;
        let here = self.numbers.iter().find(|(_, at)| **at == number);
        let here = here.map(|(talk, _)| talk);
        here.or_else(|| self.old_numbers.get(&number)).cloned()
    }

    pub(super) fn choose(&mut self, window: u32, of: &str, files: Vec<FileRef>) {
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        let Some(talk) = talk else {
            return;
        };
        if of != self.attach_id(&talk) && of != self.list_id(&talk) {
            return;
        }
        if self.writes(&talk).is_err() {
            return self.say(window, "Not connected. Choose the file again later.");
        }
        if talk != SHARED {
            return self.put_beside(window, &talk, files);
        }
        let more = files.len() > 1;
        let Some(file) = files.into_iter().next() else {
            return;
        };
        let post = self.posts.get(&window);
        let refused = if post.is_some_and(|post| !post.is_over()) {
            "Finish the other file first, or close it."
        } else if file.size == 0 {
            EMPTY_FILE
        } else if file.size > FILE_MAX {
            LARGE_FILE
        } else {
            ""
        };
        if !refused.is_empty() {
            return self.say(window, refused);
        }
        self.say(window, if more { ONE_FILE } else { "" });
        if !self.community() {
            return self.bring(window, file, Goes::Room);
        }
        let request = self.new_name("chat-attach");
        let number = self.next_number();
        let look = json!({ "file": { "object": file.grant } });
        let post = Post {
            name: file.name.clone(),
            size: file.size,
            in_library: false,
            step: Step::Looking,
            link: None,
            folder: None,
            unsure: false,
            number,
            file,
            revision: None,
            upload: None,
            request,
        };
        self.posts.insert(window, post);
        self.ask(What::FileLook(number), "file_look", look);
    }

    fn post_of(&mut self, number: u64) -> Option<(u32, &mut Post)> {
        let mut posts = self.posts.iter_mut();
        let found = posts.find(|(_, post)| post.number == number);
        found.map(|(window, post)| (*window, post))
    }

    pub(super) fn looked(&mut self, number: u64, answer: Result<Value, No>) {
        let Some((_, post)) = self.post_of(number) else {
            return;
        };
        if post.step != Step::Looking {
            return;
        }
        match answer {
            Ok(found) => {
                post.in_library = true;
                post.revision = found["revision"].as_str().map(str::to_string);
                if let Some(name) = found["name"].as_str() {
                    post.name = name.into();
                }
                post.size = found["size"].as_u64().unwrap_or(post.size);
                post.step = match post.size {
                    0 => Step::Failed("Empty files can't be shared.".into()),
                    _ => Step::Ask,
                };
            }
            // It came from the device in the person's hand.
            Err(no) if is_from_the_device(&no) => post.step = Step::Ask,
            Err(no) => post.step = Step::Failed(no.said()),
        }
    }

    /// The person said yes, or tries again.
    pub(super) fn do_post(&mut self, window: u32) {
        let ready = self.writes(SHARED).is_ok();
        let Some(post) = self.posts.get_mut(&window) else {
            return;
        };
        if !matches!(post.step, Step::Ask | Step::NotPosted(_) | Step::Unsure) {
            return;
        }
        if !ready {
            return self.say(window, "Not connected. Try again when Community is there.");
        }
        post.unsure |= post.step == Step::Unsure;
        post.step = Step::Working;
        let file = match (&post.upload, post.in_library) {
            (Some(upload), _) => json!({ "upload": upload }),
            (None, true) => json!({ "object": post.file.grant }),
            (None, false) => {
                let (file, number) = (post.file.clone(), post.number);
                return self.bring(window, file, Goes::Post(number));
            }
        };
        let params = json!({
            "file": file, "revision": post.revision, "request": post.request,
        });
        let number = post.number;
        self.ask(What::FilePost(number), "file_post", params);
    }

    pub(super) fn posted(&mut self, number: u64, answer: Result<Value, No>) {
        let Some((window, post)) = self.post_of(number) else {
            return;
        };
        if post.step != Step::Working {
            return;
        }
        let (found, no) = match answer {
            Ok(found) => (found, None),
            Err(no) => (no.more.clone(), Some(no)),
        };
        // What Home said before stays true when a later answer lacks it.
        if let Some(folder) = found["folder"].as_str() {
            post.folder = Some(folder.into());
        }
        if let Some(link) = found["link"].as_str() {
            post.link = Some(link.into());
        }
        let Some(no) = no else {
            post.step = Step::Posted;
            return self.go_to_end(window, SHARED);
        };
        let reason = no.more["reason"].as_str().unwrap_or_default();
        post.step = match no.code.as_str() {
            "post_failed" if post.link.is_some() => Step::NotPosted(
                match found["busy"] == true {
                    true => "Community is busy. Wait a moment, then retry the post.",
                    false => "Posting to Community failed. Retry the post.",
                }
                .into(),
            ),
            "silent" | "timeout" => Step::Unsure,
            "withdrawn" if post.unsure => Step::Stopped,
            code => Step::Failed(why_not_posted(code, reason, &no.words)),
        };
    }

    // -- a contact -------------------------------------------------------------

    pub(super) fn tray(&mut self, window: u32, talk: &str) -> Option<&mut Tray> {
        let it = self.windows.get_mut(&window)?;
        Some(it.trays.entry(talk.into()).or_default())
    }

    /// Files for the next message to this contact.
    fn put_beside(&mut self, window: u32, talk: &str, files: Vec<FileRef>) {
        // Send already chose what goes with these words.
        if self.windows[&window]
            .trays
            .get(talk)
            .is_some_and(|tray| !tray.sends.is_empty())
        {
            if let Some(file) = files.first() {
                let name = theirs(&file.name);
                self.say(window, format!("“{name}” could not be added. Try again."));
            }
            return;
        }
        self.say(window, "");
        self.begins_anew(window, talk, false);
        for file in files {
            let have = self.windows[&window].trays.get(talk);
            let have = have.map_or(0, |tray| tray.files.len());
            let name = theirs(&file.name);
            let refused = if have >= FILES_IN_MESSAGE {
                format!("One message takes up to {FILES_IN_MESSAGE} photos and files.")
            } else if file.size == 0 {
                format!("“{name}” is empty.")
            } else if file.size > FRIEND_FILE_MAX {
                format!("“{name}” is over 100 MB.")
            } else {
                String::new()
            };
            if !refused.is_empty() {
                self.say(window, refused);
                continue;
            }
            let number = self.next_number();
            // Home looks first whether it lies in Library.
            let look = json!({ "conversation": talk, "file": { "object": file.grant } });
            if let Some(tray) = self.tray(window, talk) {
                tray.files.push(Put {
                    number,
                    name: file.name.clone(),
                    size: file.size,
                    kept: None,
                    brought: false,
                    file,
                });
            }
            self.ask(What::FriendFile(number), "friend_file", look);
        }
    }

    /// The file with this number, wherever it lies beside a field.
    fn put_of(&mut self, number: u64) -> Option<(u32, String, &mut Put)> {
        self.windows.iter_mut().find_map(|(window, it)| {
            it.trays.iter_mut().find_map(|(talk, tray)| {
                let file = tray.files.iter_mut().find(|file| file.number == number)?;
                Some((*window, talk.clone(), file))
            })
        })
    }

    pub(super) fn friend_file(&mut self, number: u64, answer: Result<Value, No>) {
        let Some((window, talk, put)) = self.put_of(number) else {
            return;
        };
        let name = theirs(&put.name);
        let failed = format!("“{name}” could not be added. Try again.");
        match answer {
            Ok(found) if found["id"].is_string() => {
                put.kept = found["id"].as_str().map(str::to_string);
                put.size = found["size"].as_u64().unwrap_or(put.size);
                if let Some(name) = found["name"].as_str() {
                    put.name = name.into();
                }
                self.resume_sends(&talk);
            }
            Err(no) if is_from_the_device(&no) && !put.brought => {
                put.brought = true;
                let file = put.file.clone();
                self.bring(window, file, Goes::Friend(talk, number));
            }
            Ok(_) => self.lose(number, failed),
            Err(no) => {
                let words = match no.code.as_str() {
                    "file_size" => format!("“{name}” is empty or over 100 MB."),
                    "not_found" => format!("“{name}” is no longer there. Choose it again."),
                    "changed" => format!("“{name}” was changed. Choose it again."),
                    "not_allowed_here" => format!("“{name}” cannot go into a chat."),
                    "gone" => NO_LONGER_THERE.into(),
                    _ => failed,
                };
                self.lose(number, words);
            }
        }
    }

    /// This file does not go along. The message waits for its person again.
    fn lose(&mut self, number: u64, words: String) {
        let Some((window, talk, put)) = self.put_of(number) else {
            return;
        };
        let kept = put.kept.take();
        if let Some(it) = self.windows.get_mut(&window) {
            if let Some(tray) = it.trays.get_mut(&talk) {
                tray.files.retain(|file| file.number != number);
            }
            // A retry needs the files of both the first send and its queue.
            if let Some(retry) = it.recoveries.get_mut(&talk) {
                if !kept.is_some_and(|id| retry.first.intent.files.contains(&id))
                    && !retry.queued_file(number)
                {
                    retry.beside.1.retain(|file| *file != number);
                }
            }
        }
        self.return_waiting(window, &talk);
        self.say_in(window, &talk, words);
        self.resume_sends(&talk);
    }

    /// The person takes a file out again.
    pub(super) fn take_out(&mut self, window: u32, number: u64) {
        let Some((owner, talk, _)) = self.put_of(number) else {
            return;
        };
        if owner != window {
            return;
        }
        self.lose(number, String::new());
        let stopped = Goes::Friend(talk, number);
        self.stop_bringing(|goes| *goes == stopped);
    }

    // -- parts -------------------------------------------------------------------

    /// Brings a file to Home. One goes at a time, and the others wait in line.
    fn bring(&mut self, window: u32, file: FileRef, goes: Goes) {
        let number = self.next_number();
        self.line.push_back(Bringing {
            window,
            name: file.name,
            size: file.size,
            from: 0,
            goes,
            number,
            grant: file.grant,
            media_type: file.media_type,
            upload: String::new(),
            part: 0,
        });
        self.bring_the_next();
    }

    fn bring_the_next(&mut self) {
        if self.bringing.is_some() {
            return;
        }
        let Some(next) = self.line.pop_front() else {
            return;
        };
        let conversation = match &next.goes {
            Goes::Friend(talk, _) => Some(talk),
            _ => None,
        };
        let start = json!({
            "name": next.name, "media_type": next.media_type, "size": next.size,
            "conversation": conversation,
        });
        let what = What::FileStart(next.number);
        self.bringing = Some(next);
        self.ask(what, "file_start", start);
    }

    /// Goes on with the file that has this number. An answer to one that was
    /// stopped changes nothing.
    pub(super) fn brought(&mut self, number: u64, starts: bool, answer: Result<Value, No>) {
        let current = self.bringing.as_mut().filter(|it| it.number == number);
        let Some(bringing) = current else {
            return;
        };
        let answer = match answer {
            Ok(answer) => answer,
            // Home counts the parts of a minute. The next one has room again.
            Err(no) if no.code == "busy" && !starts => {
                return self.later.push((BUSY_PAUSE_MS, Later::ReadPart(number)));
            }
            Err(no) => return self.not_brought(no.said()),
        };
        match starts {
            true => {
                bringing.upload = answer["upload"].as_str().unwrap_or_default().into();
                bringing.part = answer["part"].as_u64().unwrap_or(64 * 1024) as u32;
            }
            false => bringing.from = answer["from"].as_u64().unwrap_or(bringing.from),
        }
        if bringing.from < bringing.size {
            return self.read_part(number);
        }
        let (upload, goes) = (bringing.upload.clone(), bringing.goes.clone());
        let window = bringing.window;
        self.bringing = None;
        let file = json!({ "upload": upload });
        match goes {
            Goes::Room => self.ask(What::FileSend { window }, "file_send", file),
            Goes::Post(number) => {
                if let Some((_, post)) = self.post_of(number) {
                    post.upload = Some(upload);
                    let params = json!({
                        "file": file, "revision": null, "request": post.request,
                    });
                    self.ask(What::FilePost(number), "file_post", params);
                }
            }
            Goes::Friend(talk, number) => {
                let params = json!({ "conversation": talk, "file": file });
                self.ask(What::FriendFile(number), "friend_file", params);
            }
        }
        self.bring_the_next();
    }

    pub(super) fn read_part(&mut self, number: u64) {
        let current = self.bringing.as_ref().filter(|it| it.number == number);
        if let Some(bringing) = current {
            self.acts.push(Act::ReadFile {
                number,
                grant: bringing.grant.clone(),
                from: bringing.from,
                max: bringing.part,
            });
        }
    }

    /// A part of the file that the person chose.
    pub fn file_read(&mut self, number: u64, part: Result<Vec<u8>, String>) {
        let current = self.bringing.as_ref().filter(|it| it.number == number);
        let Some(bringing) = current else {
            return;
        };
        let part = match part {
            Ok(part) if !part.is_empty() => part,
            Ok(_) => return self.not_brought("This file is shorter than it was.".into()),
            Err(words) => return self.not_brought(words),
        };
        let params = json!({
            "upload": bringing.upload, "from": bringing.from, "data": crate::base64(&part),
        });
        self.ask(What::FilePart(number), "file_part", params);
    }

    fn not_brought(&mut self, words: String) {
        let Some(bringing) = self.bringing.take() else {
            return;
        };
        match bringing.goes {
            Goes::Post(number) => {
                if let Some((_, post)) = self.post_of(number) {
                    post.step = Step::Failed(words);
                }
            }
            Goes::Friend(_, number) => self.lose(number, words),
            Goes::Room => self.say(bringing.window, words),
        }
        self.bring_the_next();
    }

    /// The person stopped what this window brings.
    pub(super) fn stop(&mut self, window: u32) {
        let Some(bringing) = self.bringing.as_ref().filter(|it| it.window == window) else {
            return;
        };
        let (goes, name) = (bringing.goes.clone(), bringing.name.clone());
        match &goes {
            // Nothing was shared yet, so nothing is left of it.
            Goes::Post(number) => self.posts.retain(|_, post| post.number != *number),
            Goes::Friend(..) => {
                let name = theirs(&name);
                return self.not_brought(format!("{name} was not sent."));
            }
            Goes::Room => {}
        }
        self.stop_bringing(|it| *it == goes);
        let name = theirs(&name);
        self.say(window, format!("{name} was not sent."));
    }

    pub(super) fn stop_bringing(&mut self, which: impl Fn(&Goes) -> bool) {
        self.line.retain(|it| !which(&it.goes));
        self.bringing.take_if(|it| which(&it.goes));
        self.bring_the_next();
    }

    /// The person is done with the post of this window.
    pub(super) fn close_post(&mut self, window: u32) {
        if let Some(post) = self.posts.remove(&window) {
            self.stop_bringing(|goes| *goes == Goes::Post(post.number));
        }
    }

    /// Only Community shows the post panel. Prefer it, then an empty place.
    fn window_for_post(&self, replace_finished: bool) -> Option<u32> {
        let choices = self.windows.iter().filter_map(|(&window, it)| {
            let other = self.posts.get(&window);
            if other.is_some_and(|post| !replace_finished || !post.is_over()) {
                return None;
            }
            let shared = it.talk.as_deref() == Some(SHARED);
            Some((!shared, other.is_some(), window))
        });
        choices.min().map(|(_, _, window)| window)
    }

    /// Only a post that still waits for its person or for Home can displace
    /// a finished one. If all places are taken, a finished post stays closed.
    pub(super) fn make_room_for_post(&mut self, closed: u32) {
        let Some(post) = self.posts.get(&closed) else {
            return;
        };
        if let Some(window) = self.window_for_post(!post.is_over()) {
            self.posts.remove(&window);
        } else if post.is_over() {
            self.posts.remove(&closed);
        }
    }

    /// A post whose window closed goes on in one that has room, with its file.
    /// Until there is one it keeps its place here, and Home's answers find it.
    pub(super) fn settle_posts(&mut self) {
        let closed = |window: &u32| !self.windows.contains_key(window);
        let Some(from) = self.posts.keys().copied().find(closed) else {
            return;
        };
        let Some(to) = self.window_for_post(false) else {
            return;
        };
        if let Some(post) = self.posts.remove(&from) {
            let brings = self.bringing.iter_mut().chain(&mut self.line);
            for file in brings.filter(|it| it.goes == Goes::Post(post.number)) {
                file.window = to;
            }
            self.posts.insert(to, post);
        }
    }

    pub(super) fn file_sent(&mut self, window: u32, answer: Result<Value, No>) {
        match answer {
            Ok(_) => {
                self.go_to_end(window, SHARED);
                self.ask_for_news();
            }
            Err(no) => {
                // The window that chose the file may have closed meanwhile.
                let closed = !self.windows.contains_key(&window);
                let next = self.windows.keys().next().copied().filter(|_| closed);
                self.say(next.unwrap_or(window), no.said());
            }
        }
    }
}

/// Home's list of files that were picked in Library lacks one that comes from
/// the device, so Home refuses its name before it looks into Library. A file
/// that the person never chose cannot be read here either.
fn is_from_the_device(no: &No) -> bool {
    matches!(no.code.as_str(), "not_in_library" | "denied")
}

impl Post {
    /// Another file may take its place: nothing about it waits for its person.
    fn is_over(&self) -> bool {
        matches!(self.step, Step::Posted | Step::Failed(_) | Step::Stopped)
    }
}

fn why_not_posted(code: &str, reason: &str, words: &str) -> String {
    match (code, reason) {
        ("empty_file", _) => "Empty files can't be shared.",
        ("too_large", _) => "This file is too large to share. Files up to 8 MB can be shared.",
        ("stale_revision", _) => "This file changed. Choose it again.",
        ("unsupported", "folder") => "Folders can't be posted. Choose a file.",
        ("unsupported", "protected") => "Protected files can't be posted.",
        ("unsupported", _) => "This file can't be posted from here.",
        ("unavailable", _) => "Sharing isn't available right now. Try again.",
        ("changed_since_publish", _) => {
            "This file changed after you shared it. Stop sharing it in Library, then post it again."
        }
        ("withdrawn", _) => "Sharing of this file stopped in Library, so it was not posted.",
        ("request_id_reused", _) => "This post can't be sent again. Attach the file again.",
        ("rate_limited" | "busy", _) => "Community is busy. Wait a moment, then try again.",
        _ if words.is_empty() => "This file could not be posted. Try again.",
        _ => return theirs(words),
    }
    .into()
}
