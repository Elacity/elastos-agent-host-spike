//! What is written and not sent. It stays with its conversation, also when the
//! window or the whole app is closed: Home keeps it until the person signs out.

use elastos_frame_rules::v3::MAX_LINES;

use super::*;
use crate::view::label;

/// How long Chat waits before it brings Home a text again.
const KEEP_AGAIN_MS: [u64; 4] = [3_000, 10_000, 30_000, 60_000];

/// Two texts for one conversation. Nothing that is written goes away for the
/// other one.
pub(super) fn both(left: &str, here: &str) -> String {
    match (left.trim().is_empty(), here.trim().is_empty()) {
        (_, true) => left.into(),
        (true, _) => here.into(),
        _ if left == here => here.into(),
        _ => format!("{left}\n{here}"),
    }
}

/// Whether these words already stand in the field, as the whole draft or as a
/// line of their own. Letters inside another word are not the same text.
pub(super) fn already_there(here: &str, words: &str) -> bool {
    here.trim() == words
        || here.starts_with(&format!("{words}\n"))
        || here.ends_with(&format!("\n{words}"))
        || here.contains(&format!("\n{words}\n"))
}

/// What Home hears of this text.
pub(crate) fn told(it: &facts::Unsent) -> Value {
    let talk = &it.conversation;
    if it.text.trim().is_empty() {
        return json!({ "conversation": talk, "text": "", "request": null });
    }
    let mut params = json!({ "conversation": talk, "text": it.text, "request": it.request });
    if let Some(tried) = &it.tried {
        params["tried"] = json!({ "text": tried.text, "rest": tried.rest });
        if !tried.between.is_empty() {
            let between = tried.between.iter();
            let between = between.map(|it| json!({ "text": it.text, "request": it.request }));
            params["tried"]["between"] = between.collect();
        }
        if let Some(next) = &tried.next {
            params["tried"]["next"] = json!(next);
        }
    }
    if it.left {
        params["left"] = json!(true);
    }
    if it.beside {
        params["beside"] = json!(true);
    }
    params
}

/// What a person hears who chose a message to answer in each of two windows.
fn one_answer(stays: &Answered, other: &Answered) -> String {
    let (stays, other) = (label(&stays.text, "Message"), label(&other.text, "Message"));
    format!(
        "In the window that closed you answered \"{other}\". A message answers only one other, and \
         this one answers \"{stays}\". To change that, press Answer at the other one."
    )
}

impl Chat {
    pub(super) fn typed(&mut self, window: u32, id: &str, text: String) {
        match id {
            "find" => self.look_for(text),
            "search" => self.search(window, text),
            "text" => {
                let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
                if let Some(talk) = talk {
                    self.begins_anew(window, &talk, text.trim().is_empty());
                    self.put_draft(window, &talk, text);
                    self.keep_text(&talk);
                }
            }
            _ => {}
        }
    }

    /// A sign from the list goes behind what is written, as a word of its own.
    pub(super) fn add_sign(&mut self, window: u32, sign: &str) {
        let mut text = self.windows[&window].draft().to_string();
        if !text.is_empty() && !text.ends_with(char::is_whitespace) {
            text.push(' ');
        }
        text.push_str(sign);
        self.typed(window, "text", text);
        self.acts.push(Act::Write(window));
    }

    pub(super) fn put_draft(&mut self, window: u32, talk: &str, text: String) {
        let text = self.with_room(window, talk, text);
        self.draft_revision += 1;
        let revision = self.draft_revision;
        let Some(it) = self.windows.get_mut(&window) else {
            return;
        };
        // Whoever writes something else has given up that try. The same words
        // later are a message of their own.
        if it.drafts.get(talk).is_none_or(|(_, old)| old != &text) {
            it.recoveries.remove(talk);
            let words = text.trim();
            self.unsure.retain(|attempt, _| match attempt {
                Attempt::Draft(of, place, intent) => {
                    *of != window || place != talk || intent.text == words
                }
                Attempt::Message(_) => true,
            });
        }
        match text.is_empty() {
            true => it.drafts.remove(talk),
            false => it.drafts.insert(talk.into(), (revision, text)),
        };
    }

    /// Texts that come together can be longer than the field, and Home shows no
    /// field with more than it takes. The rest waits here until there is room.
    fn with_room(&mut self, window: u32, talk: &str, mut text: String) -> String {
        if text.len() <= MAX_LINES {
            return text;
        }
        // Some room stays for the person to write.
        let mut at = MAX_LINES - 4 * 1024;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        let line = text[..at].rfind('\n').filter(|line| *line > at / 2);
        let rest = text.split_off(line.unwrap_or(at));
        let rest = rest.strip_prefix('\n').unwrap_or(&rest).to_string();
        if let Some(it) = self.window(window) {
            it.more.entry(talk.into()).or_default().insert(0, rest);
        }
        let words = "This is too much for one field. The rest comes when you have sent this or \
            deleted it.";
        self.say_in(window, talk, words.into());
        text
    }

    pub(super) fn count_of_more(&self, window: u32, talk: &str) -> usize {
        let it = self.windows.get(&window).and_then(|it| it.more.get(talk));
        it.map_or(0, Vec::len)
    }

    /// What had no room since so many texts waited. The newest stand first.
    pub(super) fn spilled_since(&self, window: u32, talk: &str, waited: usize) -> Vec<String> {
        let new = self.count_of_more(window, talk).saturating_sub(waited);
        let it = self.windows.get(&window).and_then(|it| it.more.get(talk));
        it.map_or_else(Vec::new, |it| it[..new].to_vec())
    }

    /// A message that may have arrived is settled, and these words came after it.
    /// They are whole, so what of them waited for room stands there no second time.
    pub(super) fn settle(
        &mut self,
        window: u32,
        talk: &str,
        (at, text): (u64, String),
        spilled: &[String],
    ) {
        if let Some(it) = self.windows.get_mut(&window) {
            if let Some(more) = it.more.get_mut(talk) {
                for own in spilled {
                    if let Some(place) = more.iter().position(|it| it == own) {
                        more.remove(place);
                    }
                }
                if more.is_empty() {
                    it.more.remove(talk);
                }
            }
        }
        let text = self.with_room(window, talk, text);
        if !text.trim().is_empty() {
            if let Some(it) = self.windows.get_mut(&window) {
                it.drafts.insert(talk.into(), (at, text));
            }
        }
    }

    /// The field is empty, so what waited for room comes.
    fn bring_more(&mut self, talk: &str) {
        let free = self.windows.iter_mut().filter_map(|(&window, it)| {
            let more = it
                .more
                .get_mut(talk)
                .filter(|_| !it.drafts.contains_key(talk))?;
            let next = more.remove(0);
            if more.is_empty() {
                it.more.remove(talk);
            }
            Some((window, next))
        });
        for (window, text) in free.collect::<Vec<_>>() {
            // No press of Send has left this.
            self.begins_anew(window, talk, false);
            self.put_draft(window, talk, text);
        }
    }

    /// Tells Home what stands in this conversation now, in all windows.
    pub(super) fn keep_text(&mut self, talk: &str) {
        self.bring_more(talk);
        let whole = self.windows.values().fold(String::new(), |whole, it| {
            // What waits for its photo has not begun, and it ends with Chat.
            it.texts(talk).fold(whole, |whole, text| both(&whole, text))
        });
        let mut now = facts::Unsent {
            conversation: talk.into(),
            request: self.sent_as(talk, whole.trim(), None),
            text: whole,
            tried: None,
            left: false,
            beside: false,
        };
        // Written on after a message that Home may have got. Both are kept, and
        // which words went under that name.
        if let Some((request, tried)) = self.tried(talk) {
            let between = tried.between.iter().map(|it| it.text.as_str());
            let first = between.fold(tried.text.clone(), |all, it| both(&all, it));
            now.text = match already_there(&tried.rest, &first) {
                true => tried.rest.clone(),
                false => both(&first, &tried.rest),
            };
            (now.request, now.tried) = (Some(request), Some(tried));
        } else if now.text.trim().is_empty() {
            // The field is empty again, and the message before is still on its way.
            let mut going = self.sending.iter().filter(|it| it.talk == talk);
            let sent = going.find(|it| it.draft.is_some() && !it.intent.text.is_empty());
            if let Some(sent) = sent {
                now.text.clone_from(&sent.intent.text);
                now.request = Some(sent.request.clone());
            }
        }
        // One message alone under its name may have arrived: nobody calls it left.
        now.left = (now.tried.is_some() || now.request.is_none())
            && self.windows.iter().any(|(&window, it)| {
                let mut waits = it.trays.get(talk).into_iter().flat_map(|it| &it.sends);
                let waits = waits.any(|send| !send.text.is_empty() && send.request.is_none());
                waits || it.unsent.contains(talk) && self.has_more(window, talk)
            });
        let name = now.request.as_deref();
        now.beside = name.is_some_and(|name| self.went_with_more(name));
        // Until Home has said what an earlier run left, nothing replaces it.
        let Some(kept) = self.kept.as_mut().filter(|_| self.may_write) else {
            return;
        };
        let empty = now.text.trim().is_empty();
        let known = !self.unkept.contains_key(talk);
        if known && kept.get(talk) == (!empty).then_some(&now) {
            return;
        }
        let params = told(&now);
        match empty {
            true => kept.remove(talk),
            false => kept.insert(talk.into(), now),
        };
        self.ask(What::KeepText(talk.into()), "keep_text", params);
    }

    /// The last window closed before the answer came, and its field with it. What
    /// was written after a message that has gone stays with Home.
    pub(super) fn keep_what_waits(&mut self, talk: &str, request: &str, gone: bool) {
        let kept = self.kept.as_mut().and_then(|kept| kept.get_mut(talk));
        let Some(kept) = kept.filter(|_| gone) else {
            return;
        };
        if !kept.arrived(request) {
            return;
        }
        let params = told(kept);
        self.ask(What::KeepText(talk.into()), "keep_text", params);
    }

    /// The name under which Home may have got these words: as they are, or else
    /// with a photo or an answer. When Home takes that one, they are not left.
    /// `but` is the name of other words.
    pub(super) fn sent_as(&self, talk: &str, words: &str, but: Option<&str>) -> Option<String> {
        let going = self.sending.iter().filter(|it| it.talk == talk);
        let going = going.filter(|it| it.draft.is_some());
        let going = going.map(|it| (&it.intent, &it.request));
        let unsure = self.unsure.iter();
        let unsure = unsure.filter_map(|(attempt, request)| match attempt {
            Attempt::Draft(_, place, intent) if place == talk => Some((intent, request)),
            _ => None,
        });
        let known = going.chain(unsure).filter(|(it, _)| it.text == words);
        let mut known = known.filter(|(_, name)| Some(name.as_str()) != but);
        let exact = known.clone().find(|(it, _)| it.is(words));
        exact.or_else(|| known.next()).map(|(_, name)| name.clone())
    }

    /// What Home did not keep is not called kept: Chat says so, and brings it
    /// again by itself. After a no it waits for another letter.
    pub(super) fn text_kept(&mut self, talk: &str, answer: Result<Value, No>) {
        let again = Later::KeepText(talk.into());
        self.later.retain(|(_, what)| *what != again);
        let Err(no) = answer else {
            self.unkept.remove(talk);
            return;
        };
        let tries = self.unkept.entry(talk.into()).or_default();
        let wait = KEEP_AGAIN_MS[(*tries).min(KEEP_AGAIN_MS.len() - 1)];
        *tries += 1;
        if no.passes() && !self.windows.is_empty() {
            self.later.push((wait, again));
        }
    }

    /// The words in the field of this window are not with Home.
    pub fn is_unkept(&self, it: &Window) -> bool {
        let talk = it.talk.as_deref().unwrap_or_default();
        let nothing = self.kept.is_none() && self.unsent_failed;
        !it.draft().trim().is_empty() && (nothing || self.unkept.contains_key(talk))
    }

    /// The first window is closed. Home ends Chat then, and the other windows
    /// close with it.
    pub fn is_over(&self) -> bool {
        !self.windows.contains_key(&0)
    }

    /// Chat ends, so there is no later for what Home did not keep.
    pub(super) fn keep_the_last(&mut self) {
        let asked = |talk: &String| {
            let mut acts = self.acts.iter();
            acts.any(|act| matches!(act, Act::Ask { what: What::KeepText(it), .. } if it == talk))
        };
        let talks = self.unkept.keys().filter(|talk| !asked(talk));
        for talk in talks.cloned().collect::<Vec<_>>() {
            self.keep_text(&talk);
        }
    }

    /// Chat ends with this window, and Home has not said yet what an earlier run
    /// left. Without that nothing of this one is kept.
    pub fn closes_too_early(&self, window: u32) -> bool {
        let mut texts = self.windows.values().flat_map(|it| it.drafts.values());
        let written = texts.any(|(_, text)| !text.trim().is_empty());
        let ends = window == 0 || self.windows.len() == 1;
        ends && self.kept.is_none() && self.may_write && written
    }

    pub(super) fn ask_for_unsent(&mut self) {
        if self.kept.is_none() && !self.asks_unsent && self.trouble.is_empty() {
            self.asks_unsent = true;
            self.ask(What::Unsent, "unsent", json!({}));
        }
    }

    /// What an earlier run left goes back where it was written.
    pub(super) fn unsent_came(&mut self, answer: Result<Value, No>) {
        self.asks_unsent = false;
        let left = answer.ok().and_then(|mut answer| {
            serde_json::from_value::<Vec<facts::Unsent>>(answer["texts"].take()).ok()
        });
        // Without an answer Chat asks again with the next news.
        self.unsent_failed = left.is_none();
        let Some(left) = left else {
            return;
        };
        let kept = left.iter().map(|it| (it.conversation.clone(), it.clone()));
        self.kept = Some(kept.collect());
        let Some(&window) = self.windows.keys().next() else {
            return;
        };
        for facts::Unsent {
            conversation: talk,
            text,
            request,
            tried,
            left,
            beside,
        } in left
        {
            let here = self.windows[&window].drafts.get(&talk);
            let here = here.map_or("", |(_, here)| here.as_str());
            let whole = both(&text, here);
            if let Some(request) = request {
                // A late read can meet new typing. Only the old message went
                // under this request, even when the field now shows both.
                let tried = if whole == text {
                    tried
                } else {
                    let mut parts = tried.unwrap_or_else(|| facts::Tried {
                        text: text.trim().into(),
                        ..Default::default()
                    });
                    (parts.rest, parts.next) = (both(&parts.rest, here), None);
                    Some(parts)
                };
                let intent = Intent::words(text.trim());
                let attempt = Attempt::Draft(window, talk.clone(), intent);
                let waited = self.count_of_more(window, &talk);
                self.put_draft(window, &talk, whole);
                let spilled = self.spilled_since(window, &talk, waited);
                // Words that went with more are never offered as the whole message.
                let tried = tried.or_else(|| {
                    beside.then(|| {
                        self.unsure.insert(attempt.clone(), request.clone());
                        let text = text.trim().into();
                        facts::Tried {
                            text,
                            ..Default::default()
                        }
                    })
                });
                match tried {
                    Some(tried) => {
                        if let Some(next) = tried.next.clone() {
                            let intent = Intent::words(tried.rest.trim());
                            let attempt = Attempt::Draft(window, talk.clone(), intent);
                            self.unsure.insert(attempt, next);
                        }
                        self.recover((window, &talk), request, tried, (spilled, beside));
                    }
                    None => _ = self.unsure.insert(attempt, request),
                }
            } else {
                self.put_draft(window, &talk, whole);
            }
            if let Some(it) = self.windows.get_mut(&window).filter(|_| left) {
                it.unsent.insert(talk);
            }
        }
        let talks: BTreeSet<String> = self
            .windows
            .values()
            .flat_map(|it| it.drafts.keys().cloned())
            .collect();
        for talk in talks {
            self.keep_text(&talk);
        }
    }

    /// A window closed. What was written in it goes to one that is still open.
    pub(super) fn hand_over(&mut self, source: u32, mut from: Window, to: u32) {
        // Keep the request name with the draft. put_draft drops it if the
        // two windows' words combine into a different message.
        for (mut attempt, request) in std::mem::take(&mut self.unsure) {
            if let Attempt::Draft(window, ..) = &mut attempt {
                if *window == source {
                    *window = to;
                }
            }
            self.unsure.insert(attempt, request);
        }
        for sending in self.sending.iter_mut().filter(|it| it.window == source) {
            sending.window = to;
            if let Some((owner, _)) = &mut sending.draft {
                *owner = to;
            }
        }
        // Merging drafts can move a retry out of either window. Check its
        // original tray first, giving the receiving window's retry precedence.
        let here = &self.windows[&to];
        let retries: BTreeSet<String> = here
            .recoveries
            .keys()
            .chain(from.recoveries.keys())
            .filter(|talk| match here.recoveries.contains_key(*talk) {
                true => here.may_retry(talk),
                false => from.may_retry(talk),
            })
            .cloned()
            .collect();
        // Submitted words already travel with their send. On failure
        // put_back restores them beside whatever was written since.
        let submitted = |sending: &[Sending], talk: &str, tray: Option<&Tray>, at| {
            sending
                .iter()
                .any(|sent| sent.talk == talk && sent.draft == Some((to, at)))
                || tray.is_some_and(|tray| tray.sends.iter().any(|send| send.revision == at))
        };
        // A photo-only retry has no field of its own to merge below.
        for (talk, retry) in &mut from.recoveries {
            if !from.drafts.contains_key(talk) {
                retry.draft = here
                    .drafts
                    .get(talk)
                    .filter(|(at, _)| !submitted(&self.sending, talk, here.trays.get(talk), *at))
                    .cloned();
            }
        }
        let mut changed = Vec::new();
        for (talk, (revision, text)) in from.drafts {
            let Some(it) = self.windows.get_mut(&to) else {
                return;
            };
            let here = it.drafts.get(&talk);
            let sent = submitted(&self.sending, &talk, from.trays.get(&talk), revision);
            if here.is_some() && sent {
                continue;
            }
            if let Some((_, here)) =
                here.filter(|(at, _)| !submitted(&self.sending, &talk, it.trays.get(&talk), *at))
            {
                let whole = both(&text, here);
                if let Some(mut retry) = it.recoveries.remove(&talk) {
                    retry.draft =
                        Some((self.draft_revision + 1, both(&text, retry.unsent_words())));
                    from.recoveries.insert(talk.clone(), retry);
                } else if let Some(retry) = from.recoveries.get_mut(&talk) {
                    retry.draft = Some((self.draft_revision + 1, both(retry.unsent_words(), here)));
                }
                let waited = self.count_of_more(to, &talk);
                self.put_draft(to, &talk, whole);
                let spilled = self.spilled_since(to, &talk, waited);
                if let Some(retry) = from.recoveries.get_mut(&talk) {
                    retry.spilled.extend(spilled);
                }
            } else {
                // Preserve the revision so an answer clears only its own words.
                if here.is_none() && !sent {
                    if let Some(retry) = it.recoveries.get_mut(&talk) {
                        retry.draft = Some((revision, text.clone()));
                    }
                }
                it.drafts.insert(talk.clone(), (revision, text));
            }
            changed.push(talk);
        }
        let mut told = from.waiting_words;
        if let Some(it) = self.windows.get_mut(&to) {
            it.unsent.append(&mut from.unsent);
            for (talk, texts) in from.more {
                it.more.entry(talk.clone()).or_default().extend(texts);
                changed.push(talk);
            }
            for (talk, mut retry) in from.recoveries {
                retry.first.window = to;
                if let Some((owner, _)) = &mut retry.first.draft {
                    *owner = to;
                }
                it.recoveries.entry(talk).or_insert(retry);
            }
            for (talk, mut tray) in from.trays {
                // One message answers one other. The one that is on its way has
                // its answer already. Whoever chose two hears which one stays.
                let on_its_way = |one: &Answered| {
                    let mut going = self.sending.iter().filter(|it| it.talk == talk);
                    going.any(|it| it.intent.answers.as_ref() == Some(&one.message))
                };
                let here = it.trays.entry(talk.clone()).or_default();
                here.answers = match (here.answers.take(), tray.answers.take()) {
                    (Some(stays), Some(other)) if on_its_way(&stays) => Some(other),
                    (Some(stays), Some(other)) => {
                        if stays.message != other.message && !on_its_way(&other) {
                            let words = one_answer(&stays, &other);
                            let before = told.remove(&talk);
                            let words = before.map_or(words.clone(), |it| format!("{it} {words}"));
                            told.insert(talk, words);
                        }
                        Some(stays)
                    }
                    (stays, other) => stays.or(other),
                };
                here.files.append(&mut tray.files);
                here.sends.append(&mut tray.sends);
                here.sends.make_contiguous().sort_by_key(|send| send.order);
            }
            for talk in retries {
                let beside = it.beside(&talk);
                if let Some(retry) = it.recoveries.get_mut(&talk) {
                    retry.beside = beside;
                }
            }
        }
        for (talk, words) in told {
            self.say_in(to, &talk, words);
        }
        // Home needs the retry and its queue along with the merged words.
        for talk in changed {
            self.keep_text(&talk);
        }
    }
}
