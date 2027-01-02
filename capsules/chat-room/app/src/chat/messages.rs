//! Messages on their way to Home.

use super::*;

const WAITS: &str = "One message is still being sent. Yours waits here: press Send again.";
const NOT_SENT: &str = "What stands here is not sent yet. Press Send to send it.";
/// While nobody can send there. Why, the person reads beside it.
const STAYS: &str = "What stands here is not sent yet.";
/// Home may have got it, but it would go as another message now.
const PERHAPS: &str = "This may have arrived already. Look in the chat before you send it again.";
const UNCONFIRMED: &str = "Your message could not be confirmed. Send it again; it arrives once.";
/// The same in a later run, when a photo, a file or an answer went with it.
const WORDS_ALONE: &str =
    "This may have arrived already, with the photo, file or answer that went \
    with it. Only its words are kept here. Look in the chat before you send them.";
/// The same for a message of the conversation, which has a button of its own.
const THAT_ONE: &str =
    "That message could not be confirmed. Press the button beside it again; it arrives once.";

/// A press of Send fixes the order, the reply and the files, even if their
/// contents have yet to arrive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pending {
    pub(super) order: u64,
    pub(super) revision: u64,
    pub(super) text: String,
    answers: Option<String>,
    files: Vec<u64>,
    /// It went in an earlier run, and Home may have got it under this name.
    pub(super) request: Option<String>,
}

/// The field shows all the words again after a lost answer. Only an unchanged
/// retry may replay the submitted messages. Later typing stays in the field.
#[derive(Debug)]
pub(super) struct Recovery {
    pub(super) first: Sending,
    later: VecDeque<Pending>,
    pub(super) draft: Option<(u64, String)>,
    /// What of these words had no room in the field and waits in `more`, too.
    pub(super) spilled: Vec<String>,
    /// An earlier run sent it, and only its words are here.
    alone: bool,
    /// What stood beside the field when the answer was lost.
    pub(super) beside: Beside,
}

/// The message that is answered and the files, by the numbers of the tray.
pub(super) type Beside = (Option<String>, Vec<u64>);

impl Recovery {
    pub(super) fn queued_file(&self, number: u64) -> bool {
        self.later.iter().any(|send| send.files.contains(&number))
    }

    /// The first message and queued messages already own their words.
    pub(super) fn unsent_words(&self) -> &str {
        match &self.draft {
            Some((at, _)) if self.first.draft.is_some_and(|(_, first)| first == *at) => "",
            Some((at, _)) if self.later.iter().any(|send| send.revision == *at) => "",
            Some((_, text)) => text,
            None => "",
        }
    }
}

impl Intent {
    /// A photo, a file or an answer goes with the words.
    fn has_more(&self) -> bool {
        self.answers.is_some() || !self.files.is_empty()
    }
}

/// The words of a sent form.
fn text_of(values: Vec<FormValue>) -> Option<String> {
    values.into_iter().find_map(|value| match value.value {
        Entry::Text(text) if value.id == "text" => Some(text),
        _ => None,
    })
}

impl Chat {
    /// People can reopen a conversation after its one-time notice was read.
    pub fn retry_notice(&self, it: &Window) -> Option<&'static str> {
        let talk = it.talk.as_deref()?;
        (it.page == Page::Talk && it.may_retry(talk) && self.writes(talk).is_ok() && !self.silent)
            .then(|| match it.recoveries[talk].alone {
                true => WORDS_ALONE,
                false => UNCONFIRMED,
            })
    }

    /// What Chat said last, while it is true. That a message arrives once holds for
    /// that message alone, and only while it can be sent.
    pub fn still_said<'a>(&self, it: &'a Window, list: bool) -> &'a str {
        let talk = it.talk.as_deref().unwrap_or_default();
        let sends = || self.writes(talk).is_ok() && !self.silent;
        let holds = match it.said.as_str() {
            UNCONFIRMED | WORDS_ALONE => {
                (list || it.page == Page::Talk) && it.may_retry(talk) && sends()
            }
            THAT_ONE => self.waits_in_a_row(talk) && !self.is_sending(talk) && sends(),
            _ => true,
        };
        match holds {
            true => &it.said,
            false => "",
        }
    }

    /// A message of this conversation was sent once more, nobody heard whether Home
    /// got it, and the conversation does not show that it did.
    fn waits_in_a_row(&self, talk: &str) -> bool {
        let Some(list) = self.talks.get(talk) else {
            return false;
        };
        let waits = |row: &Message| matches!(row.state.as_str(), "pending" | "expired");
        let has = |name: &String| list.rows().any(|row| row.request.as_ref() == Some(name));
        let mut rows = list.rows().filter(|row| waits(row));
        rows.any(|row| {
            let name = row.request.clone().map(Attempt::Message);
            let sent = name.and_then(|name| self.unsure.get(&name));
            // Under its own name it is this very row. Another name is a new one.
            sent.is_some_and(|sent| row.request.as_ref() == Some(sent) || !has(sent))
        })
    }

    /// The message of this conversation that Home may have got while the person
    /// wrote on, with its name and what is written after it. Only its words are
    /// kept for a later run. Home knows it by its name, also without the photo or
    /// the answer that went with it.
    pub(super) fn tried(&self, talk: &str) -> Option<(String, facts::Tried)> {
        let none = VecDeque::new();
        let recovery = |it: &Window| {
            let it = it.recoveries.get(talk)?;
            self.with_the_rest(&it.first, &it.later, it.draft.as_ref(), &it.spilled)
        };
        let mut going = self.sending.iter().filter(|it| it.talk == talk);
        self.windows.values().find_map(recovery).or_else(|| {
            going.find_map(|sent| {
                let it = self.windows.get(&sent.draft?.0)?;
                let waiting = it.trays.get(talk).map_or(&none, |tray| &tray.sends);
                self.with_the_rest(sent, waiting, it.drafts.get(talk), &[])
            })
        })
    }

    /// `waiting` goes after `sent`, and `field` is what stands in its window.
    fn with_the_rest(
        &self,
        sent: &Sending,
        waiting: &VecDeque<Pending>,
        field: Option<&(u64, String)>,
        spilled: &[String],
    ) -> Option<(String, facts::Tried)> {
        let (window, revision) = sent.draft?;
        let text = sent.intent.text.clone();
        if text.is_empty() {
            return None;
        }
        let submitted = |at| at == revision || waiting.iter().any(|send| send.revision == at);
        let field = field.filter(|(at, _)| !submitted(*at));
        // Others on their way, whose words stand in no field any more. In Community
        // nobody waits for the one before.
        let stands = |it: &&Sending| {
            let (of, at) = it.draft.unwrap_or_default();
            let mut fields = self.windows.iter();
            fields.any(|(id, window)| {
                let field = window.drafts.get(&sent.talk);
                field.is_some_and(|(now, field)| {
                    (*id, *now) == (of, at) || drafts::already_there(field, &it.intent.text)
                })
            })
        };
        let going = self.sending.iter().filter(|it| it.talk == sent.talk);
        let going = going.filter(|it| it.request != sent.request && it.draft.is_some());
        let going = going.filter(|it| !stands(it));
        let going = going.filter(|it| !it.intent.text.is_empty());
        let going = going.map(|it| facts::Between {
            text: it.intent.text.clone(),
            request: it.request.clone(),
        });
        // And those of an earlier run that wait for the first one.
        let named = waiting.iter().map_while(|send| {
            Some(facts::Between {
                text: send.text.clone(),
                request: send.request.clone()?,
            })
        });
        let mut between: Vec<_> = going.chain(named).collect();
        let others = self.windows.iter().filter(|(id, _)| **id != window);
        let others = others.flat_map(|(_, it)| it.texts(&sent.talk));
        let others: Vec<&str> = others.collect();
        let more = self.windows.get(&window).into_iter();
        let more = more.flat_map(|it| it.waits_for_room(&sent.talk));
        let more: Vec<&str> = more
            .filter(|it| !spilled.iter().any(|own| own == it))
            .collect();
        let whole = |field: Option<&str>| {
            let waiting = waiting.iter().skip_while(|send| send.request.is_some());
            let words = waiting.map(|send| send.text.as_str());
            let words = words
                .chain(field)
                .chain(more.iter().chain(&others).copied());
            words.fold(String::new(), |whole, text| drafts::both(&whole, text))
        };
        let field = field.map(|(_, text)| text.as_str());
        let rest = whole(field);
        let request = sent.request.clone();
        let next = self.sent_as(&sent.talk, rest.trim(), Some(&request));
        // Whoever wrote on in this field has the words that went still before it.
        // Another window can begin with the same words and mean something else.
        let rest = match field.filter(|_| next.is_none()) {
            Some(field) => {
                let sent = between.iter().map(|it| it.text.as_str());
                let sent = std::iter::once(text.as_str()).chain(sent);
                whole(Some(sent.fold(field, |field, sent| {
                    let more = field.trim_start().strip_prefix(sent);
                    let more = more.filter(|more| more.starts_with(char::is_whitespace));
                    more.map_or(field, str::trim_start)
                })))
            }
            None => rest,
        };
        let (rest, next) = match rest.trim().is_empty() {
            true => between.pop().map(|it| (it.text, Some(it.request)))?,
            false => (rest, next),
        };
        let tried = facts::Tried {
            text,
            between,
            rest,
            next,
        };
        Some((request, tried))
    }

    /// An earlier run did not hear whether Home got the first of these words.
    /// They go out under their old name, and what was written since stays.
    /// `spilled` had no room in the field. `alone`: more than words went with them.
    pub(super) fn recover(
        &mut self,
        (window, talk): (u32, &str),
        request: String,
        it: facts::Tried,
        (spilled, alone): (Vec<String>, bool),
    ) {
        let first = Sending {
            request,
            window,
            draft: Some((window, self.draft_revision)),
            talk: talk.into(),
            intent: Intent::words(&it.text),
            of: None,
            retry: false,
            shown: false,
        };
        let mut later = VecDeque::new();
        for facts::Between { text, request } in it.between {
            self.draft_revision += 1;
            later.push_back(Pending {
                order: self.next_number(),
                revision: self.draft_revision,
                text,
                answers: None,
                files: Vec::new(),
                request: Some(request),
            });
        }
        self.draft_revision += 1;
        let draft = Some((self.draft_revision, it.rest));
        let retry = Recovery {
            first,
            later,
            draft: draft.filter(|(_, rest)| !rest.is_empty()),
            spilled,
            alone,
            beside: Beside::default(),
        };
        if let Some(it) = self.windows.get_mut(&window) {
            it.recoveries.insert(talk.into(), retry);
        }
        let words = if alone { WORDS_ALONE } else { UNCONFIRMED };
        self.say_in(window, talk, words.into());
    }

    /// Whether more than words went under this name, or may have.
    pub(super) fn went_with_more(&self, request: &str) -> bool {
        let sending = self.sending.iter().filter(|it| it.request == request);
        let mut sending = sending.map(|it| &it.intent);
        let mut unsure = self.unsure.iter().filter(|(_, id)| *id == request);
        let mut retries = self.windows.values().flat_map(|it| it.recoveries.values());
        sending.any(Intent::has_more)
            || unsure.any(|(it, _)| matches!(it, Attempt::Draft(_, _, it) if it.has_more()))
            || retries
                .any(|it| it.first.request == request && (it.alone || it.first.intent.has_more()))
    }

    /// Whether this window has to wait before it can send here again.
    pub fn is_going(&self, window: u32, talk: &str) -> bool {
        let it = self.windows.get(&window);
        let tray = it.and_then(|it| it.trays.get(talk));
        if tray.is_some_and(|tray| !tray.sends.is_empty()) {
            return true;
        }
        // The very same text goes once. Another one can follow it.
        // A photo with no words has no draft, and that send is revision 0.
        let revision = it
            .and_then(|it| it.drafts.get(talk))
            .map_or(0, |(at, _)| *at);
        let mut going = self.sending.iter().filter(|it| it.talk == talk);
        going.any(|it| {
            it.draft
                .is_some_and(|(of, at)| of == window && at == revision)
        })
    }

    /// Whether these words are of a message on its way, which has them.
    fn is_submitted(&self, window: u32, talk: &str, at: u64) -> bool {
        let tray = self.windows[&window].trays.get(talk);
        let mut going = self.sending.iter().filter(|it| it.talk == talk);
        going.any(|it| it.draft == Some((window, at)))
            || tray.is_some_and(|tray| tray.sends.iter().any(|send| send.revision == at))
    }

    fn on_its_way(&self, talk: &str) -> bool {
        let mut trays = self.windows.values().filter_map(|it| it.trays.get(talk));
        self.is_sending(talk) || trays.any(|tray| !tray.sends.is_empty())
    }

    /// Something stands in the field of this conversation, or beside it.
    pub(super) fn stands(&self, window: u32, talk: &str) -> bool {
        let it = &self.windows[&window];
        let words = it.drafts.get(talk).map_or("", |(_, text)| text.trim());
        !words.is_empty() || it.trays.get(talk).is_some_and(|it| !it.files.is_empty())
    }

    /// Something stands there that no message on its way has. The same press once
    /// more leaves nothing.
    pub(super) fn has_more(&self, window: u32, talk: &str) -> bool {
        let it = &self.windows[&window];
        let retry = it.recoveries.get(talk);
        let going = |file: &Put| {
            let mut sends = it.trays[talk].sends.iter();
            let mut sending = self.sending.iter().chain(retry.map(|retry| &retry.first));
            sends.any(|send| send.files.contains(&file.number))
                || file
                    .kept
                    .as_ref()
                    .is_some_and(|id| sending.any(|sent| sent.intent.files.contains(id)))
        };
        let files = it.trays.get(talk).map_or(&[][..], |tray| &tray.files);
        if files.iter().any(|file| !going(file)) {
            return true;
        }
        // Home may have got a part of it, and that part is not called unsent.
        if let Some(retry) = retry {
            return !retry.unsent_words().trim().is_empty();
        }
        let draft = it.drafts.get(talk);
        let draft = draft.filter(|(at, _)| !self.is_submitted(window, talk, *at));
        draft.is_some_and(|(_, text)| !text.trim().is_empty())
    }

    /// Where a press of Send left nothing, what the person puts there now is new.
    pub(super) fn begins_anew(&mut self, window: u32, talk: &str, empty: bool) {
        if empty || !self.has_more(window, talk) {
            self.windows.get_mut(&window).unwrap().unsent.remove(talk);
        }
    }

    /// Before the words of two windows come together: a mark goes over to the
    /// other one only with something that was left there.
    pub(super) fn drop_old_marks(&mut self) {
        let marks = self.windows.iter();
        let marks = marks.flat_map(|(id, it)| it.unsent.iter().map(|talk| (*id, talk.clone())));
        for (window, talk) in marks.collect::<Vec<_>>() {
            self.begins_anew(window, &talk, false);
        }
    }

    /// What a press of Send left in a field is not sent. The person reads so for as
    /// long as it stands there: in that conversation, and from anywhere else.
    pub fn unsent_notice(&self, window: u32, list: bool) -> Option<String> {
        let it = &self.windows[&window];
        let here = it.talk.as_deref();
        let here = here.filter(|_| !list && it.page == Page::Talk);
        if here.is_some_and(|talk| it.recoveries.contains_key(talk)) {
            return Some(PERHAPS.into());
        }
        let sure = |talk: &str| {
            let retry = it.recoveries.get(talk);
            retry.is_none_or(|retry| !retry.unsent_words().trim().is_empty())
        };
        let left = it.unsent.iter();
        let mut left = left.filter(|talk| self.stands(window, talk) && sure(talk));
        if here.is_some_and(|talk| left.clone().any(|left| left == talk)) {
            let why = here.and_then(|talk| too_long(talk, it.draft().trim()));
            if let Some(why) = why {
                return Some(why.into());
            }
            let ready = here.is_some_and(|talk| self.writes(talk).is_ok()) && !self.silent;
            let going = here.is_some_and(|talk| self.on_its_way(talk));
            let words = match (ready, going) {
                (false, _) => STAYS,
                (true, true) => WAITS,
                (true, false) => NOT_SENT,
            };
            return Some(words.into());
        }
        let talk = left.next()?;
        let name = match self.whose(talk) {
            Some(chat) => chat.name.as_str(),
            None if talk != SHARED => "",
            None if self.community() => "Community",
            None => "Chat",
        };
        let name = crate::view::label(name, "this contact");
        Some(format!(
            "Your message to {name} is not sent yet. It waits in that chat."
        ))
    }

    fn left_unsent(&mut self, window: u32, talk: &str) {
        if let Some(it) = self.window(window) {
            it.unsent.insert(talk.into());
            self.keep_text(talk);
        }
    }

    /// A press of Send on a screen that has changed since: the button said
    /// "Sending" by then, or another chat was open. Nobody knows whether it is the
    /// same press once more, so nothing goes out. The words stand in the field of
    /// the chat that they were written for, below others that stand there.
    pub fn late(&mut self, event: Event) {
        if let Happening::FormSent(id, values) = event.what {
            self.leave_words(event.window, &id, text_of(values));
        }
    }

    fn leave_words(&mut self, window: u32, id: &str, text: Option<String>) {
        let window = match self.windows.contains_key(&window) {
            true => Some(window),
            false => self.windows.keys().next().copied(),
        };
        let (Some(text), Some(talk), Some(window)) = (text, self.talk_of_form(id), window) else {
            return;
        };
        let (words, it) = (text.trim(), &self.windows[&window]);
        let here = it.drafts.get(&talk);
        let here = here.filter(|(at, old)| old == &text || !self.is_submitted(window, &talk, *at));
        let here = here.map_or("", |(_, old)| old.trim());
        if words.is_empty() || drafts::already_there(here, words) {
            return self.left_unsent(window, &talk);
        }
        let whole = drafts::both(here, &text);
        let retry = self
            .windows
            .get_mut(&window)
            .unwrap()
            .recoveries
            .remove(&talk);
        let waited = self.count_of_more(window, &talk);
        self.put_draft(window, &talk, whole);
        if let Some(mut retry) = retry {
            // The message that Home may have got keeps its name.
            let rest = drafts::both(retry.unsent_words(), &text);
            retry.draft = Some((self.draft_revision, rest));
            retry
                .spilled
                .extend(self.spilled_since(window, &talk, waited));
            let it = self.windows.get_mut(&window).unwrap();
            it.recoveries.insert(talk.clone(), retry);
        }
        self.left_unsent(window, &talk);
    }

    pub(super) fn form_sent(&mut self, window: u32, id: &str, values: Vec<FormValue>) {
        let text = text_of(values);
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        let (Some(text), Some(talk)) = (text, talk) else {
            return;
        };
        if id != self.write_id(&talk) {
            return self.leave_words(window, id, Some(text));
        }
        if self.windows[&window].draft() != text {
            self.typed(window, "text", text.clone());
        }
        let words = text.trim();
        let files = self.windows[&window].trays.get(&talk);
        let files = files.is_some_and(|tray| !tray.files.is_empty());
        if words.is_empty() && !files {
            return;
        }
        if self.is_going(window, &talk) {
            return self.left_unsent(window, &talk);
        }
        if let Err(why) = self.writes(&talk) {
            let why = match why {
                "" => "Not connected. Your message stays here.",
                why => why,
            };
            return self.say(window, why);
        }
        // Another answer or another file beside the words is another message.
        // Whoever takes that back sends the uncertain one once more.
        if self.windows[&window].may_retry(&talk) {
            if self.is_sending(&talk) {
                return self.say(
                    window,
                    "Wait for the other message to finish sending, then try again.",
                );
            }
            return self.resume_retry(window, &talk);
        }
        if let Some(why) = too_long(&talk, words) {
            return self.say(window, why);
        }
        self.say(window, "");
        self.windows.get_mut(&window).unwrap().unsent.remove(&talk);
        let it = &self.windows[&window];
        let revision = it.drafts.get(&talk).map_or(0, |(at, _)| *at);
        if talk == SHARED {
            return self.submit(window, talk, Intent::words(words), revision, None);
        }
        let tray = it.trays.get(&talk);
        let sending = || {
            self.sending
                .iter()
                .filter(|sent| sent.draft.is_some() && sent.window == window && sent.talk == talk)
        };
        let answers = tray
            .and_then(|it| it.answers.as_ref())
            .filter(|answer| {
                !sending().any(|sent| sent.intent.answers.as_ref() == Some(&answer.message))
            })
            .map(|it| it.message.clone());
        let files = tray
            .into_iter()
            .flat_map(|tray| &tray.files)
            .filter(|file| {
                !sending().any(|sent| {
                    file.kept
                        .as_ref()
                        .is_some_and(|id| sent.intent.files.contains(id))
                })
            })
            .map(|file| file.number)
            .collect::<Vec<_>>();
        if files.is_empty() && words.is_empty() {
            return;
        }
        let pending = Pending {
            order: self.next_number(),
            text: words.into(),
            revision,
            answers,
            files,
            request: None,
        };
        if let Some(tray) = self.tray(window, &talk) {
            tray.sends.push_back(pending);
        }
        self.resume_sends(&talk);
        // While it waits for its photo, only this Chat knows that it is to go.
        self.keep_text(&talk);
    }

    pub(super) fn resume_sends(&mut self, talk: &str) {
        if self.is_sending(talk) {
            return;
        }
        loop {
            let next = self.windows.iter().filter_map(|(&window, it)| {
                let tray = it.trays.get(talk)?;
                Some((tray.sends.front()?.order, window))
            });
            let Some((_, window)) = next.min() else {
                return;
            };
            if let Err(why) = self.writes(talk) {
                self.return_waiting(window, talk);
                self.say_in(window, talk, why.into());
                continue;
            }
            let Some(tray) = self.tray(window, talk) else {
                return;
            };
            let Some(pending) = tray.sends.front() else {
                return;
            };
            let ready = pending.files.iter().map(|number| {
                let file = tray.files.iter().find(|file| file.number == *number)?;
                file.kept.clone()
            });
            let Some(files) = ready.collect::<Option<Vec<_>>>() else {
                return;
            };
            let intent = Intent {
                text: pending.text.clone(),
                answers: pending.answers.clone(),
                files,
            };
            let (revision, request) = (pending.revision, pending.request.clone());
            tray.sends.pop_front();
            return self.submit(window, talk.into(), intent, revision, request);
        }
    }

    fn resume_retry(&mut self, window: u32, talk: &str) {
        let Some(it) = self.windows.get_mut(&window) else {
            return;
        };
        let Some(retry) = it.recoveries.remove(talk) else {
            return;
        };
        it.said.clear();
        // One message goes. What came after it stays in the field.
        it.unsent.remove(talk);
        if !retry.unsent_words().trim().is_empty() {
            it.unsent.insert(talk.into());
        }
        it.drafts.remove(talk);
        if !retry.later.is_empty() {
            it.trays.entry(talk.into()).or_default().sends = retry.later;
        }
        if let Some((at, text)) = retry.draft {
            self.settle(window, talk, (at, text), &retry.spilled);
        }
        self.send(retry.first);
        self.keep_text(talk);
    }

    fn submit(
        &mut self,
        window: u32,
        talk: String,
        intent: Intent,
        revision: u64,
        name: Option<String>,
    ) {
        // Only a ready replacement supersedes a retry. A file can still be
        // refused while the message waits in the tray.
        if let Some(it) = self.windows.get_mut(&window) {
            it.recoveries.remove(&talk);
        }
        // The same message that may have arrived goes under the same name, so
        // it cannot arrive twice.
        let attempt = Attempt::Draft(window, talk.clone(), intent.clone());
        let request = match name.or_else(|| self.unsure.get(&attempt).cloned()) {
            Some(request) => request,
            None => self.new_name("chat-message"),
        };
        self.send(Sending {
            request,
            window,
            draft: Some((window, revision)),
            talk: talk.clone(),
            intent,
            of: None,
            retry: false,
            shown: false,
        });
        // An app that ends before the answer comes knows it by this name.
        self.keep_text(&talk);
    }

    pub(super) fn send_again(&mut self, window: u32, message: &Message, retry: bool) {
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        let (Some(talk), Some(of), Some(text)) = (talk, &message.request, &message.text) else {
            return;
        };
        // Retry can use the original message. A new one would lose the files.
        if !message.files.is_empty() && !retry {
            return;
        }
        // One that ended is sent as a new message, and only that one.
        let ended = self.ended(message).is_some();
        if self.writes(&talk).is_err() || self.is_sending(&talk) || ended == retry {
            return;
        }
        let known = self.unsure.get(&Attempt::Message(of.clone())).cloned();
        let request = match (retry, known) {
            (true, _) => of.clone(),
            (false, Some(request)) => request,
            (false, None) => self.new_name("chat-message"),
        };
        // A new message still answers what the old one answered.
        let answers = message.answers.as_ref().filter(|_| !retry);
        let intent = Intent {
            text: text.clone(),
            answers: answers.and_then(|it| it.message.clone()),
            files: Vec::new(),
        };
        self.send(Sending {
            request,
            window,
            draft: None,
            talk,
            intent,
            of: Some(of.clone()),
            retry,
            shown: false,
        });
        self.tell_again(&message.key);
    }

    fn send(&mut self, sending: Sending) {
        let Intent {
            text,
            answers,
            files,
        } = &sending.intent;
        let params = json!({
            "conversation": sending.talk, "text": text, "request": sending.request,
            "again": sending.retry, "answers": answers, "files": files,
        });
        let what = What::Send(sending.request.clone());
        self.sending.push(sending);
        self.ask(what, "send", params);
    }

    /// Home's rows can show a message before Home answers its send. Its words
    /// leave the field then, so they do not stand in both places.
    pub(crate) fn home_has(&mut self, talk: &str, rows: &[Message]) {
        let shown = |it: &&mut Sending| {
            it.talk == talk
                && rows
                    .iter()
                    .any(|row| row.request.as_ref() == Some(&it.request))
        };
        let mut cleared = false;
        for sending in self.sending.iter_mut().filter(shown) {
            // Home has it, so its draft is settled before the answer comes.
            if let Some((window, revision)) = sending.draft.take() {
                sending.shown = true;
                let mut field = "";
                if let Some(window) = self.windows.get_mut(&window) {
                    window.clear_sent(talk, revision);
                    window.clear_tray(talk, &sending.intent);
                    field = window.words_in(talk);
                }
                self.unsure.retain(|attempt, id| {
                    *id != sending.request && !attempt.is_over(window, talk, field)
                });
                cleared = true;
            }
        }
        let mut settled = Vec::new();
        for (&id, window) in &mut self.windows {
            let shown = |retry: &Recovery| {
                let name = Some(&retry.first.request);
                rows.iter().any(|row| row.request.as_ref() == name)
            };
            // With another photo or answer beside it, it is another message by now.
            // Its sentence says that this one may have arrived.
            let same = window.may_retry(talk);
            let Some(retry) = window.recoveries.get(talk).filter(|it| same && shown(it)) else {
                continue;
            };
            // It has arrived after all. What came after it stays in the field.
            let later = retry.later.iter().map(|send| send.text.as_str());
            let rest = later.chain([retry.unsent_words()]);
            let rest = rest.fold(String::new(), |whole, text| drafts::both(&whole, text));
            let first = retry.first.clone();
            // Send was pressed for these too.
            if !retry.later.is_empty() {
                window.unsent.insert(talk.into());
            }
            let retry = window.recoveries.remove(talk).expect("it was there");
            self.unsure.retain(|_, id| *id != first.request);
            cleared = true;
            window.clear_tray(talk, &first.intent);
            self.draft_revision += 1;
            window.drafts.remove(talk);
            settled.push((id, (self.draft_revision, rest), retry.spilled));
        }
        for (window, draft, spilled) in settled {
            self.settle(window, talk, draft, &spilled);
        }
        // An earlier run sent it, and these words are still that message alone.
        let here = |window: &u32, intent: &Intent| {
            self.windows.get(window).is_some_and(|it| {
                let words = it.drafts.get(talk).map_or("", |(_, text)| text.trim());
                intent.is(words) && it.beside(talk) == Beside::default()
            })
        };
        let there = self.unsure.iter().filter_map(|(attempt, name)| {
            let shown = || rows.iter().any(|row| row.request.as_ref() == Some(name));
            match attempt {
                Attempt::Draft(window, place, intent) if place == talk => {
                    (here(window, intent) && shown()).then(|| (*window, attempt.clone()))
                }
                _ => None,
            }
        });
        for (window, attempt) in there.collect::<Vec<_>>() {
            self.unsure.remove(&attempt);
            if let Some(it) = self.windows.get_mut(&window) {
                it.drafts.remove(talk);
                cleared = true;
            }
        }
        // Without a window its answer says what stays.
        if cleared && !self.windows.is_empty() {
            self.keep_text(talk);
        }
    }

    pub(super) fn sent(&mut self, request: &str, answer: Result<Value, No>) {
        let Some(at) = self.sending.iter().position(|it| it.request == request) else {
            return;
        };
        let sending = self.sending.remove(at);
        let talk = sending.talk.clone();
        // Home's rows showed this draft already, so it is sent whatever the
        // answer says, unless Chat may ask no more.
        let answer = match answer {
            Err(no) if sending.shown && no.code != "denied" => Ok(Value::Null),
            answer => answer,
        };
        let gone = answer.is_ok();
        match answer {
            Ok(answer) => {
                self.unsure.retain(|_, id| id.as_str() != request);
                if let Some((window, revision)) = sending.draft {
                    let mut field = "";
                    if let Some(window) = self.windows.get_mut(&window) {
                        window.clear_sent(&talk, revision);
                        window.clear_tray(&talk, &sending.intent);
                        field = window.words_in(&talk);
                    }
                    // The same words later are a message of their own.
                    self.unsure
                        .retain(|attempt, _| !attempt.is_over(window, &talk, field));
                    let text = sending.intent.in_short();
                    let taken = (talk.clone(), request.to_string(), text);
                    // Home says yes to the same name again, and it stands there once.
                    if !self.taken.iter().any(|it| it.1 == request) {
                        self.taken.push(taken);
                    }
                } else if let Some(of) = sending.of.as_ref().filter(|_| sending.retry) {
                    self.tried.insert(of.clone(), answer["at"].as_u64());
                }
                if !sending.retry {
                    self.go_to_end(sending.window, &talk);
                }
                self.ask_for_news();
            }
            Err(no) => {
                let window = sending.window;
                let recovery = self.windows.get(&window).and_then(|it| {
                    // Even an unchanged field can receive another window's draft later.
                    sending.draft?;
                    let uncertain =
                        matches!(no.code.as_str(), "silent" | "timeout" | "unavailable");
                    uncertain.then(|| Recovery {
                        first: sending.clone(),
                        later: it
                            .trays
                            .get(&talk)
                            .map(|tray| tray.sends.clone())
                            .unwrap_or_default(),
                        draft: it.drafts.get(&talk).cloned(),
                        spilled: Vec::new(),
                        alone: false,
                        beside: it.beside(&talk),
                    })
                });
                let waited = self.count_of_more(window, &talk);
                self.return_waiting(window, &talk);
                self.not_sent(&sending, no);
                let spilled = self.spilled_since(window, &talk, waited);
                if let (Some(mut retry), Some(it)) = (recovery, self.windows.get_mut(&window)) {
                    retry.spilled = spilled;
                    it.recoveries.insert(talk.clone(), retry);
                }
            }
        }
        match self.windows.is_empty() {
            true => self.keep_what_waits(&talk, request, gone),
            false => self.keep_text(&talk),
        }
        self.resume_sends(&talk);
        let key = sending.of.as_ref().and_then(|of| {
            let mut rows = self.talks.get(&talk)?.rows();
            rows.find(|row| row.request.as_ref() == Some(of))
        });
        if let Some(key) = key.map(|row| row.key.clone()) {
            self.tell_again(&key);
        }
    }

    /// A file or the message before failed while the person was writing on.
    pub(super) fn return_waiting(&mut self, window: u32, talk: &str) {
        let tray = self
            .windows
            .get_mut(&window)
            .and_then(|it| it.trays.get_mut(talk));
        if let Some(tray) = tray.filter(|tray| !tray.sends.is_empty()) {
            for pending in std::mem::take(&mut tray.sends).into_iter().rev() {
                self.put_back(window, talk, &pending.text);
            }
            self.keep_text(talk);
        }
    }

    fn put_back(&mut self, window: u32, talk: &str, words: &str) {
        if words.is_empty() {
            return;
        }
        let Some(it) = self.window(window) else {
            return;
        };
        let draft = it.drafts.get(talk);
        let here = draft.map_or("", |(_, here)| here.as_str());
        if !drafts::already_there(here, words) {
            let whole = drafts::both(words, here);
            self.put_draft(window, talk, whole);
        } else if let Some(retry) = it.recoveries.get_mut(talk) {
            // A send from the other window can fail after the windows merge.
            if retry.draft.is_none()
                && retry.first.intent.text.is_empty()
                && retry.later.iter().all(|send| send.text.is_empty())
            {
                retry.draft = draft.cloned();
            }
        }
    }

    fn not_sent(&mut self, sending: &Sending, no: No) {
        let (request, talk) = (&sending.request, &sending.talk);
        let window = match self.windows.contains_key(&sending.window) {
            true => sending.window,
            false => match self.windows.keys().next() {
                Some(&window) => window,
                None => return,
            },
        };
        if sending.draft.is_some() {
            self.put_back(window, talk, &sending.intent.text);
        }
        let more = sending.intent.answers.is_some() || !sending.intent.files.is_empty();
        let words = match no.code.as_str() {
            "denied" => {
                self.trouble = OVER.into();
                return;
            }
            "retry_expired" | "retry_unavailable" => {
                self.unsure.retain(|_, id| id != request);
                let why = match no.code.as_str() {
                    "retry_expired" => EXPIRED,
                    _ => NOT_TRIED,
                };
                self.ended.insert(request.clone(), why);
                String::new()
            }
            "gone" => NO_LONGER_THERE.into(),
            // Home may have got it.
            "silent" | "timeout" | "unavailable" => {
                if sending.draft.is_some() {
                    let drafts = self.windows.get(&window).map(|it| &it.drafts);
                    let now = drafts.and_then(|it| it.get(talk));
                    let now = now.map_or("", |(_, text)| text.trim());
                    // Whoever wrote on meanwhile sends something else.
                    if now == sending.intent.text || sending.intent.text.is_empty() {
                        let intent = sending.intent.clone();
                        let attempt = Attempt::Draft(window, talk.clone(), intent);
                        self.unsure.insert(attempt, request.clone());
                    }
                } else if let Some(of) = &sending.of {
                    let attempt = Attempt::Message(of.clone());
                    self.unsure.insert(attempt, request.clone());
                }
                match sending.draft {
                    Some(_) => UNCONFIRMED.into(),
                    None => THAT_ONE.into(),
                }
            }
            "refused" | "invalid" if more => "Home did not take this message as it is. The \
                message that it answers, or a file, may be gone. Take that out and send it again."
                .into(),
            _ => no.said(),
        };
        // Whoever sent it hears it, and only there.
        if !words.is_empty() {
            self.say_in(window, talk, words);
        }
    }

    /// The person's own message comes into view, wherever they had read. Other
    /// windows of this conversation stay where they are.
    pub(super) fn go_to_end(&mut self, window: u32, talk: &str) {
        let Some(list) = self.talks.get(talk) else {
            return;
        };
        let (version, newest) = (list.version, list.total.checked_sub(1));
        let Some(it) = self.windows.get(&window) else {
            return;
        };
        // It went there before, so the new message is not in the list yet.
        let same = newest.is_some() && self.opens_at(it, talk, version) == newest;
        if let Some(it) = self.windows.get_mut(&window) {
            it.follows = same;
            if !same {
                it.shows = Some((version, newest));
            }
        }
    }

    /// This window goes to this message. The rows stay as they are: with a new
    /// version of the list, Home would go back to where the person had read.
    /// Only for the same row again there is no other way.
    pub(super) fn show_row(&mut self, window: u32, talk: &str, at: Option<u32>) {
        let shown = self.windows.get(&window);
        let known = self.talks.get(talk).map(|list| list.version);
        let (Some(it), Some(mut version)) = (shown, known) else {
            return;
        };
        if at.is_some() && self.opens_at(it, talk, version) == at {
            version = self.next_version();
            let list = self.talks.get_mut(talk).expect("it was there");
            list.renew(version);
        }
        if let Some(it) = self.windows.get_mut(&window) {
            it.shows = Some((version, at));
        }
    }
}
