//! What a person does and what Home answers.

use super::*;

impl Chat {
    // -- what a person does --------------------------------------------------

    pub fn hear(&mut self, event: Event) {
        let Event {
            window,
            press,
            what,
        } = event;
        if !self.windows.contains_key(&window) && !matches!(what, Happening::Ended(..)) {
            return;
        }
        let hers = !matches!(
            what,
            Happening::WindowHidden | Happening::WindowClosed | Happening::RowsWanted(..)
        );
        if hers && self.windows.contains_key(&window) {
            self.recent = window;
        }
        match what {
            Happening::WindowShown(width) => {
                let it = self.window(window).expect("checked above");
                let looked = it.looks();
                it.visible = true;
                it.width = Some(width);
                if it.looks() != looked {
                    self.try_pictures_again();
                    self.ask_for_news();
                }
            }
            Happening::WindowHidden => {
                self.window(window).expect("checked above").visible = false;
                self.ask_for_news();
            }
            Happening::WindowClosed => {
                self.drop_old_marks();
                if self.windows.len() == 1 {
                    self.keep_the_last();
                }
                let closed = self.windows.remove(&window);
                if let Some(&next) = self.windows.keys().next() {
                    // Keep the controls reachable after their window closes.
                    let brings = self.bringing.iter_mut().chain(&mut self.line);
                    let owners = brings.map(|it| &mut it.window);
                    let owners = owners.chain(self.saving.as_mut().map(|it| &mut it.window));
                    for owner in owners.filter(|owner| **owner == window) {
                        *owner = next;
                    }
                    self.make_room_for_post(window);
                    if let Some(closed) = closed {
                        self.hand_over(window, closed, next);
                    }
                    if self.is_over() {
                        self.keep_the_last();
                    }
                    self.keep_talks();
                    self.ask_for_news();
                }
            }
            Happening::RowOpened(list, key) => self.row_opened(window, &list, key),
            Happening::RowsChosen(list, keys) => {
                if let Some(key) = keys.into_iter().next() {
                    match Which::named(&list) {
                        Some(Which::Chats) => self.show_talk(window, key, Some(SETTLE_MS)),
                        _ => self.row_opened(window, &list, key),
                    }
                }
            }
            Happening::RowPressed(list, key, item) => {
                self.row_pressed(window, press, &list, &key, &item);
            }
            Happening::Typed(id, text) => self.typed(window, &id, text),
            Happening::FormSent(id, values) => self.form_sent(window, &id, values),
            Happening::Pressed(id) => self.pressed(window, press, &id),
            Happening::PageShown(id, page) if id == "pages" => {
                let page = [Page::Talk, Page::People, Page::Access]
                    .into_iter()
                    .find(|known| known.id() == page);
                let it = self.window(window).expect("checked above");
                it.page = page.unwrap_or_default();
                self.ask_for_news();
            }
            Happening::Toggled(id, on) => self.toggled(window, &id, on),
            Happening::Confirmed(id) => self.confirmed(window, press, &id),
            Happening::Left(id) => self.left(window, &id),
            Happening::Chosen(id, keys) => self.chose(window, &id, &keys),
            Happening::FilesChosen(id, files) => self.choose(window, &id, files),
            Happening::DroppedOn(id, _, Dropped::Files(files)) => self.choose(window, &id, files),
            Happening::FilesRefused(_, words) => self.say(window, words),
            Happening::Ended(save, ending) => self.save_ended(save, ending),
            _ => {}
        }
        // Whatever happened may have made room for a post without a window.
        self.settle_posts();
    }

    pub(super) fn row_opened(&mut self, window: u32, list: &str, key: String) {
        match Which::named(list) {
            Some(Which::Chats) => self.open_talk(window, key),
            Some(Which::Found) => self.open_hit(window, &key, false),
            Some(Which::Hits) => self.open_hit(window, &key, true),
            Some(Which::People) => {
                if let Some(person) = self.people.find(&key).cloned() {
                    self.show_person(window, person);
                }
            }
            _ => {}
        }
    }

    pub(super) fn show_person(&mut self, window: u32, person: Person) {
        let card = Front::Person {
            person,
            busy: false,
            said: String::new(),
        };
        self.put_front(window, card);
    }

    pub(super) fn message(&self, window: u32, key: &str) -> Option<&Message> {
        let talk = self.windows.get(&window)?.talk.as_ref()?;
        self.talks.get(talk)?.find(key)
    }

    pub(super) fn row_pressed(
        &mut self,
        window: u32,
        press: Option<u64>,
        list: &str,
        key: &str,
        item: &str,
    ) {
        let who = |id: &str| json!({ "request": id });
        match (Which::named(list), item) {
            (Some(Which::Waiting), "refuse") => {
                self.ask(What::AccessDone { window }, "refuse_guest", who(key));
            }
            (Some(Which::Waiting), "answer") => {
                let start = json!({ "notification_id": format!("room-access-request:{key}") });
                self.open_app(window, press, "inbox", start);
            }
            (Some(Which::Guests), "remove") => {
                let guests = self.access.iter().flat_map(|access| &access.guests);
                let name = guests.filter(|guest| guest.id == key);
                let name = name.map(|guest| guest.name.clone()).next();
                let front = Front::RemoveGuest {
                    id: key.into(),
                    name: name.unwrap_or_default(),
                };
                self.put_front(window, front);
            }
            (Some(Which::Invites), "cancel") => {
                let invite = json!({ "invite": key });
                self.ask(What::AccessDone { window }, "cancel_invite", invite);
            }
            (Some(Which::Talk), item) => {
                if let Some(message) = self.message(window, key).cloned() {
                    self.message_pressed(window, press, message, item);
                }
            }
            _ => {}
        }
    }

    pub(super) fn message_pressed(
        &mut self,
        window: u32,
        press: Option<u64>,
        message: Message,
        item: &str,
    ) {
        let numbered = |name: &str| item.strip_prefix(name)?.parse::<usize>().ok();
        if let Some(at) = numbered("lead-") {
            return self.follow(window, press, &message, at);
        }
        if self.friend_pressed(window, &message, item) {
            return;
        }
        match (item, press) {
            ("retry", _) => self.send_again(window, &message, true),
            ("again", _) => self.send_again(window, &message, false),
            ("copy", Some(press)) => {
                if let Some(text) = message.text.or(message.emoji) {
                    self.acts.push(Act::Copy {
                        window,
                        press,
                        text,
                    });
                    // Home says when the clipboard has it.
                    self.say(window, "");
                }
            }
            ("who-wrote", _) => self.who_wrote(window, message),
            ("leads", _) => self.put_front(window, Front::Leads(message)),
            ("files", _) => {
                self.try_pictures_again();
                self.put_front(window, Front::Files { message });
            }
            ("open" | "keep" | "save", press) => {
                self.file_pressed(window, press, &message, 0, item);
            }
            _ => {}
        }
    }

    pub(super) fn who_wrote(&mut self, window: u32, message: Message) {
        let Some(wanted) = message.person else {
            return self.say(window, "There is nothing more about this person.");
        };
        let known = {
            let mut people = self.people.rows();
            people
                .find(|person| person.person.as_ref() == Some(&wanted))
                .cloned()
        };
        if let Some(person) = known {
            return self.show_person(window, person);
        }
        // They are further down in the list than what is here now.
        let person = Person {
            key: wanted.clone(),
            person: Some(wanted.clone()),
            name: message.who.unwrap_or_default(),
            you: message.own,
            ..Person::default()
        };
        self.show_person(window, person);
        self.in_front(window, |busy, _| *busy = true);
        let params = json!({ "list": "people", "block": 0, "more": 0, "find": wanted });
        let what = What::Person {
            window,
            person: wanted,
        };
        self.ask(what, "rows", params);
    }

    /// Home says more about somebody whose card stands there already.
    pub(super) fn person_came(&mut self, window: u32, wanted: String, answer: Result<Value, No>) {
        let found = answer.ok().and_then(|answer| {
            let row = answer["blocks"][0]["rows"][0].clone();
            serde_json::from_value::<Person>(row).ok()
        });
        let front = self.window(window).and_then(|it| it.front.as_mut());
        let front = front.filter(|front| front.is_of(&Some(wanted)));
        if let Some(Front::Person { person, busy, .. }) = front {
            *busy = false;
            if let Some(found) = found {
                *person = found;
            }
        }
    }

    pub(super) fn pressed(&mut self, window: u32, press: Option<u64>, id: &str) {
        if let Some(sign) = id.strip_prefix("emoji-") {
            let sign = crate::view::EMOJI.iter().find(|(name, ..)| *name == sign);
            if let Some((_, sign, _)) = sign {
                self.add_sign(window, sign);
            }
            return;
        }
        // The buttons of a card: which file or link of its message, and what
        // is done with it.
        let numbered = |name: &str| id.strip_prefix(name)?.parse::<usize>().ok();
        let front = self.windows.get(&window).and_then(|it| it.front.clone());
        match front {
            Some(Front::Leads(message)) => {
                if let Some(at) = numbered("lead-") {
                    return self.follow(window, press, &message, at);
                }
            }
            Some(Front::Files { message }) => {
                for does in ["open", "keep", "save"] {
                    if let Some(at) = numbered(&format!("{does}-")) {
                        return self.file_pressed(window, press, &message, at, does);
                    }
                }
            }
            _ => {}
        }
        if let Some(number) = numbered("take-out-") {
            return self.take_out(window, number as u64);
        }
        match (id, press) {
            ("again", _) => {
                self.failures = 0;
                self.ask_for_news();
            }
            ("read-again", _) => self.read_again(window),
            ("find-again", _) => {
                let words = std::mem::take(&mut self.find);
                self.look_for(words);
            }
            ("newer-go", _) => {
                let talk = self.windows.get(&window).and_then(|it| it.talk.as_deref());
                if let Some(newest) = talk.and_then(|talk| self.newest_window(talk)) {
                    self.acts.push(Act::Focus(newest, "chat"));
                }
            }
            ("search-open", _) => {
                self.open_search(window);
                self.acts.push(Act::Focus(window, "search"));
            }
            ("search-again", _) => {
                let it = self.windows.get(&window).and_then(|it| it.search.as_ref());
                let words = it.map(|it| it.words.clone()).unwrap_or_default();
                self.search(window, words);
            }
            ("search-close", _) => {
                if let Some(it) = self.window(window) {
                    it.search = None;
                }
            }
            ("answer-drop", _) => {
                let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
                if let Some(talk) = talk {
                    if let Some(tray) = self.tray(window, &talk) {
                        tray.answers = None;
                    }
                }
                self.acts.push(Act::Write(window));
            }
            ("invite" | "start-invite", press) => self.open_app(window, press, "people", json!({})),
            ("keeps", _) => self.put_front(window, Front::Keeps),
            ("quiet", _) => self.ask_quiet_hours(window),
            ("quiet-off", _) => self.keep_quiet_hours(window, false),
            ("window", _) => {
                let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
                match (talk, self.windows.len() < 8) {
                    (Some(talk), true) => self.acts.push(Act::OpenWindow { window, talk }),
                    (Some(_), false) => self.say(window, "Close a window of Chat first."),
                    (None, _) => {}
                }
            }
            ("show-me", _) => self.ask(What::ShowMe { window, press }, "show_me", json!({})),
            ("inbox", _) => self.open_app(window, press, "inbox", presence_question()),
            ("copy-id", Some(press)) => {
                let front = self.windows.get(&window).and_then(|it| it.front.as_ref());
                if let Some(Front::Person { person, .. }) = front {
                    let person = person.person.clone();
                    let who = json!({ "person": person });
                    let what = What::PersonId {
                        window,
                        press,
                        person,
                    };
                    self.ask(what, "person_id", who);
                }
            }
            ("post-retry", _) => self.do_post(window),
            ("post-close", _) => self.close_post(window),
            ("post-library", _) => {
                let folder = self.posts.get(&window).and_then(|post| post.folder.clone());
                let start = folder.map_or(json!({}), |folder| json!({ "uri": folder }));
                self.open_app(window, press, "library", start);
            }
            _ => {}
        }
    }

    pub(super) fn toggled(&mut self, window: u32, id: &str, on: bool) {
        let Some(access) = &mut self.access else {
            return;
        };
        match id {
            "web-door" => {
                access.door = on;
                let open = json!({ "open": on });
                return self.ask(What::AccessDone { window }, "web_door", open);
            }
            "guests-ask" => access.guests_ask = on,
            "members-invite" => access.members_invite = on,
            "members-host" => access.members_host = on,
            _ => return,
        }
        let policy = json!({
            "guests": access.guests_ask, "members": access.members_invite,
            "hosts": access.members_host,
        });
        self.ask(What::AccessDone { window }, "access_change", policy);
    }

    pub(super) fn confirmed(&mut self, window: u32, press: Option<u64>, id: &str) {
        if id == "post" {
            return self.do_post(window);
        }
        let Some(front) = self.windows.get(&window).and_then(|it| it.front.clone()) else {
            return;
        };
        match front {
            Front::Person { person, .. } => {
                let relationship = person.relationship.as_deref();
                match (relationship, person.chat) {
                    (Some("contact"), Some(chat)) => self.open_talk(window, chat),
                    (Some("pending"), _) => {
                        self.open_app(window, press, "inbox", json!({}));
                        self.close_front(window);
                    }
                    _ if person.can_add => {
                        self.in_front(window, |busy, said| {
                            *busy = true;
                            said.clear();
                        });
                        let person = person.person;
                        let who = json!({ "person": person });
                        self.ask(What::AddContact { window, person }, "add_contact", who);
                    }
                    _ => {}
                }
            }
            Front::Shared(shared) => self.go_on_with_shared(window, press, shared),
            Front::Picture(Shows { file, from }) => {
                if let Some(press) = press {
                    self.save(window, press, file, from, false);
                }
                self.close_front(window);
            }
            Front::Delete(message) => self.delete(window, &message),
            Front::Quiet(_) => self.keep_quiet_hours(window, true),
            Front::Leads(_) | Front::Files { .. } | Front::State(_) | Front::Keeps => {
                self.close_front(window);
            }
            Front::RemoveGuest { id, .. } => {
                self.close_front(window);
                let guest = json!({ "session": id });
                self.ask(What::AccessDone { window }, "remove_guest", guest);
            }
        }
    }

    pub(super) fn close_front(&mut self, window: u32) {
        if let Some(it) = self.window(window) {
            it.front = None;
        }
    }

    /// The same, while it is the card of this person.
    pub(super) fn in_front_of(
        &mut self,
        window: u32,
        person: &Option<String>,
        change: impl FnOnce(&mut bool, &mut String),
    ) -> bool {
        let front = self.windows.get(&window).and_then(|it| it.front.as_ref());
        let theirs = front.is_some_and(|front| front.is_of(person));
        if theirs {
            self.in_front(window, change);
        }
        theirs
    }

    /// Changes the card of a person while it is still there.
    pub(super) fn in_front(&mut self, window: u32, change: impl FnOnce(&mut bool, &mut String)) {
        if let Some(Front::Person { busy, said, .. }) =
            self.window(window).and_then(|it| it.front.as_mut())
        {
            change(busy, said);
        }
    }

    pub(super) fn left(&mut self, window: u32, id: &str) {
        match id {
            "chat" => {
                self.window(window).expect("the caller checked it").main = false;
                self.ask_for_news();
            }
            "post" => self.close_post(window),
            "bringing" => self.stop(window),
            "saving" => self.stop_saving(),
            _ => {
                // Home stops waiting for a file that nobody waits for.
                let front = self.windows.get(&window).and_then(|it| it.front.as_ref());
                if let Some(Front::Shared(shared)) = front.filter(|_| id == "shared") {
                    if shared.state == "getting" {
                        let link = shared.link.clone();
                        self.acts.push(Act::Stop(What::SharedGet {
                            window,
                            link,
                            press: None,
                        }));
                    }
                }
                self.close_front(window);
            }
        }
    }

    // -- answers -------------------------------------------------------------

    pub fn answered(&mut self, what: What, answer: Result<Value, No>) {
        match what {
            What::News(which) if self.asking == Some(which) => match answer {
                Ok(news) => {
                    self.asking = None;
                    self.take_news(news);
                }
                Err(no) => self.no_news(no),
            },
            What::News(_) | What::Nothing => {}
            What::Rows { list, block, more } => self.rows_came(list, block, more, answer),
            What::Send(request) => self.sent(&request, answer),
            What::Unsent => self.unsent_came(answer),
            What::KeepText(talk) => self.text_kept(&talk, answer),
            What::Find { window, turn } => self.hits_came(window, turn, answer),
            What::Place { window, talk, key } => self.placed(window, &talk, key, answer),
            What::MarkUnread { window, talk, key } => self.marked(window, &talk, key, answer),
            What::Delete { window, talk, key } => self.deleted(window, &talk, &key, answer),
            What::QuietHours { window } => self.quiet_hours_kept(window, answer),
            What::Person { window, person } => self.person_came(window, person, answer),
            What::AddContact {
                window,
                person: asked,
            } => {
                let (words, status) = match answer {
                    Ok(done) => (
                        theirs(done["message"].as_str().unwrap_or_default()),
                        done["status"].as_str().unwrap_or_default().to_string(),
                    ),
                    Err(no) => (no.said(), String::new()),
                };
                let now_is = match status.as_str() {
                    "requested" | "already_requested" => Some("requested"),
                    "already_contact" => Some("contact"),
                    "pending_from_them" => Some("pending"),
                    "own_profile" => Some("you"),
                    _ => None,
                };
                // The card may be of somebody else by now.
                let front = self.window(window).and_then(|it| it.front.as_mut());
                let front = front.filter(|front| front.is_of(&asked));
                if let Some(Front::Person { person, busy, said }) = front {
                    (*busy, *said) = (false, words);
                    if let Some(now_is) = now_is {
                        person.relationship = Some(now_is.into());
                        person.can_add = false;
                    }
                }
            }
            What::PersonId {
                window,
                press,
                person,
            } => match answer {
                Ok(found) => {
                    // What is copied is of whoever stands there now.
                    let theirs = self.in_front_of(window, &person, |_, said| said.clear());
                    if let Some(id) = found["id"].as_str().filter(|_| theirs) {
                        let text = id.to_string();
                        self.acts.push(Act::Copy {
                            window,
                            press,
                            text,
                        });
                    }
                }
                Err(no) => {
                    self.in_front_of(window, &person, |_, said| *said = no.said());
                }
            },
            What::ShowMe { window, press } => {
                match (answer, press) {
                    // The same press leads to the question.
                    (Ok(_), Some(press)) => self.acts.push(Act::OpenApp {
                        window,
                        press,
                        app: "inbox",
                        start: presence_question(),
                        otherwise: Some("The question is in your Inbox."),
                    }),
                    (Ok(_), None) => self.say(window, "The question is in your Inbox."),
                    (Err(no), _) => self.say(window, no.said()),
                }
                self.ask_for_news();
            }
            What::Access => {
                if let Ok(found) = answer {
                    if let Ok(access) = serde_json::from_value::<Access>(found) {
                        self.access_version = self.next_version();
                        self.access = Some(access);
                    }
                }
            }
            What::AccessDone { window } => {
                if let Err(no) = answer {
                    self.say(window, no.said());
                }
                // What Home has now, whether it took the change or not.
                self.ask(What::Access, "access", json!({}));
            }
            What::FileLook(number) => self.looked(number, answer),
            What::FileStart(number) => self.brought(number, true, answer),
            What::FilePart(number) => self.brought(number, false, answer),
            What::FileSend { window } => self.file_sent(window, answer),
            What::FriendFile(number) => self.friend_file(number, answer),
            What::FileKeep { window, press } => self.file_is_kept(window, press, answer),
            What::FilePost(number) => {
                self.posted(number, answer);
                self.ask_for_news();
            }
            What::SharedLook { window, link } => self.shared_came(window, &link, None, answer),
            What::SharedGet {
                window,
                link,
                press,
            } => self.shared_came(window, &link, Some(press), answer),
            What::Picture => self.picture_came(answer),
            What::SavePart(number) => self.part_to_save(number, answer),
        }
    }

    /// Home opened another app, or said why not.
    pub fn app_opened(
        &mut self,
        window: u32,
        refused: Option<String>,
        otherwise: Option<&'static str>,
    ) {
        match (refused, otherwise) {
            (Some(why), None) => self.say(window, why),
            // Something else on the screen says what to do.
            (Some(_), Some("")) => {}
            (Some(_), Some(words)) => self.say(window, words),
            // What stood in front has led there.
            (None, Some("")) => self.close_front(window),
            (None, _) => {}
        }
    }

    /// A copy or another app did not work out.
    pub fn did_not_work(&mut self, window: u32, words: String) {
        self.say(window, words);
    }
}
