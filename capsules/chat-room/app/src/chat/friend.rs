//! A chat with a contact, and what is looked for in all chats: answers, marks,
//! deleting for oneself, quiet hours, and a message that was found.

use super::*;

/// Messages with the words that somebody looks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub words: String,
    pub state: Looks,
    /// How many there are, also when the list is shorter.
    pub all: u32,
    pub hits: Vec<Hit>,
    /// Another one for each change, for the list on the screen.
    pub version: u64,
    turn: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Looks {
    #[default]
    Nothing,
    Looking,
    Done,
    Failed,
}

/// The question about quiet hours while it stands there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hours {
    pub from: u16,
    pub to: u16,
    pub busy: bool,
    pub said: String,
}

impl Hit {
    /// The row of the list, whatever the ids of conversations look like.
    pub fn row(at: usize) -> String {
        format!("hit-{at}")
    }
}

impl Chat {
    /// The words in the field above the list: names and messages.
    pub(super) fn look_for(&mut self, text: String) {
        let text = text.trim().to_string();
        if text == self.find {
            return;
        }
        self.find.clone_from(&text);
        let version = self.next_version();
        self.chats = List::new(version);
        self.ask_for_news();
        self.found = self.begin_to_find(text, None, None);
    }

    /// The words in the field of one conversation.
    pub(super) fn search(&mut self, window: u32, text: String) {
        let text = text.trim().to_string();
        let it = self.windows.get(&window);
        let (Some(talk), Some(old)) = (
            it.and_then(|it| it.talk.clone()),
            it.and_then(|it| it.search.as_ref()),
        ) else {
            return;
        };
        if old.words == text && old.state != Looks::Failed {
            return;
        }
        let found = self.begin_to_find(text, Some(window), Some(talk));
        if let Some(it) = self.window(window) {
            it.search = Some(found);
        }
    }

    /// What was listed for other words goes at once.
    fn begin_to_find(&mut self, words: String, window: Option<u32>, talk: Option<String>) -> Found {
        let turn = self.next_number();
        let version = self.next_version();
        let state = match words.is_empty() {
            true => Looks::Nothing,
            false => {
                let params = json!({ "text": words, "conversation": talk });
                self.ask(What::Find { window, turn }, "find", params);
                Looks::Looking
            }
        };
        Found {
            words,
            state,
            version,
            turn,
            ..Found::default()
        }
    }

    pub(super) fn hits_came(&mut self, window: Option<u32>, turn: u64, answer: Result<Value, No>) {
        let version = self.next_version();
        let found = match window {
            None => Some(&mut self.found),
            Some(window) => self
                .windows
                .get_mut(&window)
                .and_then(|it| it.search.as_mut()),
        };
        let Some(found) = found.filter(|found| found.turn == turn) else {
            return;
        };
        found.version = version;
        let came = answer.ok().and_then(|mut answer| {
            let all = answer["found"].as_u64()? as u32;
            let hits = serde_json::from_value(answer["messages"].take()).ok()?;
            Some((all, hits))
        });
        match came {
            Some((all, hits)) => {
                (found.all, found.hits) = (all, hits);
                found.state = Looks::Done;
            }
            None => found.state = Looks::Failed,
        }
    }

    /// Opens the conversation of a message that was found, and shows it there.
    pub(super) fn open_hit(&mut self, window: u32, key: &str, here: bool) {
        let found = match here {
            true => self.windows.get(&window).and_then(|it| it.search.as_ref()),
            false => Some(&self.found),
        };
        let mut hits = found
            .into_iter()
            .flat_map(|found| found.hits.iter().enumerate());
        let Some((_, hit)) = hits.find(|(at, _)| Hit::row(*at) == key) else {
            return;
        };
        let hit = hit.clone();
        if let Some(it) = self.window(window) {
            it.search = None;
        }
        self.open_talk(window, hit.conversation.clone());
        self.go_to(window, hit.conversation, hit.key);
    }

    /// Asks where the message stands. A conversation can have thousands.
    pub fn go_to(&mut self, window: u32, talk: String, key: String) {
        let params = json!({ "conversation": talk, "message": key });
        if let Some(it) = self.windows.get_mut(&window) {
            it.seeks = Some(key.clone());
        }
        let what = What::Place { window, talk, key };
        self.ask(what, "place", params);
    }

    pub(super) fn placed(
        &mut self,
        window: u32,
        talk: &str,
        key: String,
        answer: Result<Value, No>,
    ) {
        // Somebody may have gone on to another message or conversation.
        let seeks = |it: &&mut Window| {
            it.talk.as_deref() == Some(talk) && it.seeks.as_deref() == Some(&key)
        };
        let Some(it) = self.windows.get_mut(&window).filter(seeks) else {
            return;
        };
        it.seeks = None;
        let at = match answer {
            Ok(answer) => answer["at"].as_u64().map(|at| at as u32),
            Err(no) => return self.say(window, no.said()),
        };
        let before = it.found.replace(key.clone());
        self.show_row(window, talk, at);
        // Its row says that it is the one, and the one before no longer does.
        for key in before.into_iter().chain([key]) {
            self.tell_again(&key);
        }
    }

    // -- one message -------------------------------------------------------------

    pub(super) fn friend_pressed(&mut self, window: u32, message: &Message, item: &str) -> bool {
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        let Some(talk) = talk.filter(|talk| talk != SHARED) else {
            return false;
        };
        match item {
            "answer" => {
                if let Err(why) = self.writes(&talk) {
                    self.say(window, why);
                    return true;
                }
                let answered = Answered {
                    message: message.key.clone(),
                    own: message.own,
                    text: message.in_short(),
                };
                if let Some(tray) = self.tray(window, &talk) {
                    tray.answers = Some(answered);
                }
                self.acts.push(Act::Write(window));
            }
            "quote" => {
                let answers = message.answers.as_ref();
                if let Some(key) = answers.and_then(|it| it.message.clone()) {
                    self.go_to(window, talk, key);
                }
            }
            "unread" => {
                // First the note here: the next look may read nothing.
                if let Some(it) = self.window(window) {
                    it.opened = false;
                }
                self.ask_for_news();
                let key = message.key.clone();
                let params = json!({ "conversation": talk, "message": key });
                let what = What::MarkUnread { window, talk, key };
                self.ask(what, "mark_unread", params);
            }
            "delete" => self.put_front(window, Front::Delete(message.clone())),
            "arrival" => self.put_front(window, Front::State(message.clone())),
            _ => return false,
        }
        true
    }

    pub(super) fn put_front(&mut self, window: u32, front: Front) {
        let it = self.window(window);
        if let Some(it) = it.filter(|it| it.front.as_ref() != Some(&front)) {
            it.asked += 1;
            it.front = Some(front);
        }
    }

    pub(super) fn marked(
        &mut self,
        window: u32,
        talk: &str,
        key: String,
        answer: Result<Value, No>,
    ) {
        let shows = |it: &&mut Window| it.talk.as_deref() == Some(talk);
        let Some(it) = self.window(window).filter(shows) else {
            return;
        };
        match answer {
            Ok(_) => {
                it.said = "Marked unread until you open this chat again.".into();
                it.new_from = Some(key.clone());
                self.tell_again(&key);
            }
            Err(no) => it.said = no.said(),
        }
        self.ask_for_news();
    }

    pub(super) fn delete(&mut self, window: u32, message: &Message) {
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        self.close_front(window);
        let Some(talk) = talk else {
            return;
        };
        let key = message.key.clone();
        let params = json!({ "conversation": talk, "message": key });
        self.ask(What::Delete { window, talk, key }, "delete_message", params);
    }

    pub(super) fn deleted(
        &mut self,
        window: u32,
        talk: &str,
        key: &str,
        answer: Result<Value, No>,
    ) {
        let words = match answer {
            Ok(_) => {
                for it in self.windows.values_mut() {
                    // Nobody can answer it any more.
                    if let Some(tray) = it.trays.get_mut(talk) {
                        tray.answers.take_if(|answers| answers.message == key);
                    }
                }
                "Deleted on your Home.".to_string()
            }
            Err(no) => no.said(),
        };
        if self.windows.get(&window).and_then(|it| it.talk.as_deref()) == Some(talk) {
            self.say(window, words);
        }
        self.ask_for_news();
    }

    // -- quiet hours ---------------------------------------------------------------

    pub(super) fn ask_quiet_hours(&mut self, window: u32) {
        let hours = self.news.as_ref().and_then(|news| news.quiet);
        let (from, to) = hours.map_or((22 * 60, 7 * 60), |hours| (hours.from, hours.to));
        let (busy, said) = (false, String::new());
        let hours = Hours {
            from,
            to,
            busy,
            said,
        };
        self.put_front(window, Front::Quiet(hours));
    }

    pub(super) fn chose(&mut self, window: u32, id: &str, keys: &[String]) {
        let front = self.window(window).and_then(|it| it.front.as_mut());
        let Some(Front::Quiet(hours)) = front else {
            return;
        };
        let minute = keys.first().and_then(|key| key.parse().ok());
        match (id, minute) {
            ("quiet-from", Some(minute)) => hours.from = minute,
            ("quiet-to", Some(minute)) => hours.to = minute,
            _ => {}
        }
        hours.said.clear();
    }

    pub(super) fn keep_quiet_hours(&mut self, window: u32, on: bool) {
        let front = self.window(window).and_then(|it| it.front.as_mut());
        let Some(Front::Quiet(hours)) = front.filter(|front| !front.is_busy()) else {
            return;
        };
        if on && hours.from == hours.to {
            hours.said = "Choose two different times.".into();
            return;
        }
        hours.busy = true;
        hours.said.clear();
        let params = match on {
            true => json!({ "from": hours.from, "to": hours.to }),
            false => json!({}),
        };
        self.ask(What::QuietHours { window }, "quiet_hours", params);
    }

    pub(super) fn quiet_hours_kept(&mut self, window: u32, answer: Result<Value, No>) {
        let front = self.window(window).and_then(|it| it.front.as_mut());
        let hours = match front {
            Some(Front::Quiet(hours)) if hours.busy => Some(hours),
            _ => None,
        };
        match (answer, hours) {
            (Ok(kept), hours) => {
                if hours.is_some() {
                    self.close_front(window);
                }
                let quiet = serde_json::from_value(kept["quiet"].clone());
                let quiet: Option<Quiet> = quiet.unwrap_or_default();
                self.say(
                    window,
                    match quiet {
                        Some(Quiet { from, to }) => {
                            let (from, to) = (crate::view::clock(from), crate::view::clock(to));
                            format!("Quiet from {from} until {to}.")
                        }
                        None => "Quiet hours are off.".into(),
                    },
                );
                if let Some(news) = &mut self.news {
                    news.quiet = quiet;
                }
            }
            (Err(_), Some(hours)) => {
                hours.busy = false;
                hours.said = "This could not be saved. Try again.".into();
            }
            (Err(no), None) => self.say(window, no.said()),
        }
    }
}
