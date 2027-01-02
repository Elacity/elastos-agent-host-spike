//! What the app does with what the person and Home tell it.
//!
//! It reads the Inbox, says no for the person, and asks Home to ask the person
//! before a yes. It never holds what a passkey approves, and it hears only
//! what became of the request.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::page;
use crate::requests::{clean, shorten, Counts, Filter, Open, Part, Request, Requests, PART};
use crate::ui::screen::{Ending, Event, Happening, WindowWidth};
use crate::ui::types::Tone;
use crate::{BusError, Element, RowsPart};

const WALLET_GONE: &str = say!("inbox.this_request_is_unavailable_go_back_to_the");
const GONE: &str = say!("inbox.that_request_is_no_longer_available_select");
const CHANGED: &str = say!("inbox.this_request_changed_after_it_was_shown_2");
/// `next-events` waits 30 seconds, so this is five minutes without a sign.
const QUIET_TURNS: u32 = 10;
/// A list that changes while it is read is read again this often.
const READS: usize = 3;
/// A press belongs to what the person read. When other buttons came under their
/// hand, those take no press for a moment: Home needs a part of it to draw them.
pub const HAND_WAIT_MS: u64 = 700;
const IN_HAND: &str = say!("inbox.home_is_doing_this_now");
const NOBODY: &str = say!("inbox.nobody_answered_in_time_nothing_was_changed");

/// What Home does for this app.
pub(crate) trait Home {
    /// The right to the Inbox, which the person gave this app or gives now.
    async fn allow(&mut self) -> Result<(), BusError>;
    async fn show(&mut self, screen: Vec<Element>) -> Result<(), BusError>;
    async fn rows(&mut self, part: RowsPart) -> Result<(), BusError>;
    /// An operation of Home's service `inbox`.
    async fn inbox(&mut self, operation: &str, params: Value) -> Result<Value, BusError>;
    /// Home asks the person. The number is good for the event `ended`.
    async fn ask_person(&mut self, params: Value) -> Result<u64, BusError>;
    /// Takes a question away that nothing can come of any more.
    async fn take_back(&mut self, task: u64);
    /// What Home said after that question.
    async fn told(&mut self, task: u64) -> Result<Value, BusError>;
    async fn open(&mut self, press: Option<u64>, app: &str, start: &Value) -> Result<(), BusError>;
    async fn badge(&mut self, count: u32) -> Result<(), BusError>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Starting,
    Refused(String),
    Ready,
}

/// What became of a request, or why nothing did.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub text: String,
    pub tone: Tone,
    /// What the person can go on with now, such as the app they allowed.
    pub then: Option<Open>,
}

impl Said {
    fn bad(text: String) -> Self {
        Self {
            text,
            tone: Tone::Bad,
            then: None,
        }
    }
}

/// What Home tells an app when its question had no yes.
const SAID_NO: &str = "the person said no";
const SAID_NOTHING: &str = "the person did not answer";

/// Home's answer to a yes or a no.
fn said_done(answer: &Value) -> Said {
    Said {
        text: some(answer["message"].as_str().unwrap_or_default(), "Done."),
        tone: Tone::Good,
        then: Open::read(&answer["opens"]),
    }
}

/// Words about a request that is not the one in front of the person.
fn about(title: &str, outside: &[String], said: &str) -> String {
    let title = page::marked(&shorten(title, 200), outside);
    format!("{title}: {}", clean(said))
}

/// The request that was open and is gone now.
#[derive(Clone, Debug, PartialEq)]
pub struct Ended {
    pub title: String,
    pub outside: Vec<String>,
    pub said: Said,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    id: String,
    pub text: &'static str,
}

impl Missing {
    fn new(id: &str) -> Self {
        let wallet = id.starts_with("wallet-approval-request:");
        Self {
            id: id.into(),
            text: if wallet { WALLET_GONE } else { GONE },
        }
    }
}

/// Home's question stands in front of the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub task: u64,
    pub id: String,
    pub mark: String,
    pub answer: String,
    /// Its name, for when it leaves the list before the answer is here.
    pub title: String,
    pub outside: Vec<String>,
}

impl Waiting {
    fn is_over(&self, over: &[(String, String)]) -> bool {
        over.iter()
            .any(|(id, answer)| (id, answer) == (&self.id, &self.answer))
    }

    /// For Browser and WalletConnect, Allow on a settled decision makes a
    /// new request. Home asks about that request. Follow its mark only once.
    fn follow_renewal(&mut self, before: &Requests, now: &[Request]) {
        if self.answer != "allow" || !self.id.ends_with(":permission") {
            return;
        }
        let Some(old) = before.find(&self.id) else {
            return;
        };
        let Some(kind) = old.kind.strip_suffix("_decision") else {
            return;
        };
        let Some(new) = now.iter().find(|request| request.id == self.id) else {
            return;
        };
        if old.settled
            && old.mark == self.mark
            && new.attention
            && new.kind.strip_suffix("_request") == Some(kind)
        {
            self.mark.clone_from(&new.mark);
        }
    }
}

#[derive(Default)]
pub struct Inbox {
    pub phase: Phase,
    pub requests: Requests,
    pub loading: bool,
    /// Home gave the Inbox at least once. Before that nobody knows whether it
    /// is empty.
    pub known: bool,
    /// Over the list: it could not be read just now.
    pub unread: Option<String>,
    /// Over the list: what became of a request that is not open. It stays until
    /// the person does something else.
    pub notice: Option<(String, Tone)>,
    /// On a phone: the open request stands in front of the list.
    pub main_shown: bool,
    pub details: bool,
    /// What was said last about a request, and the content it was about.
    pub said: BTreeMap<String, (String, Said)>,
    pub ended: Option<Ended>,
    pub waiting: Option<Waiting>,
    /// The person looked at this request, or Home opened the app at it, and it
    /// is not there. When it comes, it opens.
    pub missing: Option<Missing>,
    /// The row to bring into view, for one version of the list.
    pub reveal: Option<(u64, u32)>,
    wanted: Option<String>,
    /// The one question that this window was opened for, while the person has
    /// looked at nothing else in it.
    came_for: Option<String>,
    /// That question has its answer, so the window goes.
    pub over: bool,
    /// The person chose something in this window.
    touched: bool,
    /// The list and the open request take turns: a phone, or Home's side panel.
    pub phone: bool,
    visible: bool,
    /// The person chose this list since they came to look. Until then what waits
    /// for them stands in front where the list stands alone.
    chose_list: bool,
    /// Other buttons came under the person's hand, and the wait for them has
    /// to begin.
    moved: bool,
    /// That wait goes on.
    waits_for_the_eye: bool,
    /// Something changed while nobody looked.
    stale: bool,
    quiet: u32,
    shown: Vec<Element>,
}

pub(crate) fn why(error: &BusError) -> &str {
    match error {
        BusError::Denied(why)
        | BusError::NotFound(why)
        | BusError::Invalid(why)
        | BusError::Unavailable(why)
        | BusError::Timeout(why)
        | BusError::Conflict(why)
        | BusError::Internal(why) => why,
    }
}

fn some(text: &str, otherwise: &str) -> String {
    match text.trim() {
        "" => otherwise.into(),
        text => text.into(),
    }
}

impl Inbox {
    pub(crate) async fn start(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        self.draw(home).await?;
        match home.allow().await {
            Ok(()) => self.load(home).await?,
            Err(refused) => {
                let text = some(
                    why(&refused),
                    say!("inbox.home_did_not_let_inbox_read_your_requests"),
                );
                self.phase = Phase::Refused(text);
            }
        }
        self.draw(home).await
    }

    /// Bytes from Home: the start value, also when Home opens this app again.
    pub(crate) async fn message(
        &mut self,
        home: &mut impl Home,
        bytes: &[u8],
    ) -> Result<(), BusError> {
        let start: Value = serde_json::from_slice(bytes).unwrap_or_default();
        let wanted = start["notification_id"].as_str().map(str::trim);
        if let Some(wanted) = wanted.filter(|wanted| !wanted.is_empty()) {
            // The question of an app that waits for the answer, and nothing yet
            // that the person did here.
            let first = self.phase != Phase::Ready || self.said.is_empty() && !self.touched;
            self.came_for =
                Some(wanted.to_string()).filter(|wanted| first && wanted.ends_with(":permission"));
            self.wanted = Some(wanted.into());
            self.forget_outcome();
            // The list can be older than the request.
            if self.phase == Phase::Ready {
                self.load(home).await?;
            }
        }
        self.draw(home).await
    }

    /// The person took the right back. What was on the screen goes with it.
    pub(crate) async fn right_ended(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        let (visible, phone) = (self.visible, self.phone);
        *self = Self {
            phase: Phase::Refused(say!("inbox.inbox_may_no_longer_read_your_requests").into()),
            visible,
            phone,
            ..Self::default()
        };
        self.draw(home).await
    }

    /// Whether the wait for what came under the hand begins now, or anew. An
    /// app's own clock stands still while nobody sleeps by it, so the program
    /// sleeps for this and then says [`Self::seen_by_now`].
    pub(crate) fn begins_a_wait(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }

    pub(crate) fn seen_by_now(&mut self) {
        self.waits_for_the_eye = false;
    }

    /// Half a minute without an event.
    pub(crate) async fn nothing_happened(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        self.quiet += 1;
        let due = self.stale || self.quiet >= QUIET_TURNS;
        if !due || !self.visible || self.phase != Phase::Ready {
            return Ok(());
        }
        self.load(home).await?;
        self.draw(home).await
    }

    pub(crate) async fn event(
        &mut self,
        home: &mut impl Home,
        event: Event,
    ) -> Result<(), BusError> {
        let press = event.press;
        let went_on = match &event.what {
            // The question that this window came for is no other one.
            Happening::RowOpened((_, key)) => !self.came_for_row(key),
            Happening::RowsChosen((_, keys)) => !keys.iter().all(|key| self.came_for_row(key)),
            Happening::Chosen(_) => true,
            _ => false,
        };
        if went_on {
            self.touched = true;
            self.came_for = None;
        }
        match event.what {
            Happening::RowsWanted((list, version, first, count)) if list == page::LIST => {
                if let Some(part) = page::rows(self, version, first, count) {
                    home.rows(part).await?;
                }
                return Ok(());
            }
            Happening::Pressed(id) => self.pressed(home, &id, press).await?,
            Happening::RowOpened((list, key)) if list == page::LIST => self.select(&key),
            Happening::RowsChosen((list, keys)) if list == page::LIST => {
                if let Some(key) = keys.first() {
                    self.select(key);
                }
            }
            Happening::Chosen((id, keys)) if id == page::FILTER => {
                let review = keys.first().is_some_and(|key| key == "review");
                let filter = if review { Filter::Review } else { Filter::All };
                self.notice = None;
                self.look_elsewhere();
                self.chose_list = true;
                self.requests.show(filter);
                if self.phone {
                    self.main_shown = false;
                }
            }
            Happening::Left(id) if id == page::PANES => self.main_shown = false,
            Happening::Ended((task, ending)) => self.home_answered(home, task, ending).await?,
            Happening::ServiceChanged(service) if service == "inbox" => {
                self.stale = true;
                self.look(home).await?;
            }
            Happening::WindowShown(width) => {
                let was_phone =
                    std::mem::replace(&mut self.phone, matches!(width, WindowWidth::Compact));
                let first_look = !std::mem::replace(&mut self.visible, true);
                if first_look {
                    self.stale = true;
                    self.chose_list = false;
                }
                self.requests.by_need(self.phone);
                // Beside the list there is room for a request; on a phone the
                // person chooses one.
                if !self.phone
                    && (was_phone || first_look)
                    && self.requests.opened().is_none()
                    && self.nothing_said()
                {
                    self.requests.open_first();
                }
                self.look(home).await?;
            }
            // What the person has read is not said again when they come back.
            // What comes while nobody looks waits for them.
            Happening::WindowHidden => {
                self.visible = false;
                self.forget_outcome();
            }
            _ => {}
        }
        self.quiet = 0;
        // The person may have more in front of them now.
        if self.phase == Phase::Ready {
            self.mark_read(home).await;
        }
        self.draw(home).await
    }

    fn came_for_row(&self, key: &str) -> bool {
        let row = self.requests.by_key(key).map(|request| &request.id);
        row.is_some() && row == self.came_for.as_ref()
    }

    /// What became of earlier answers goes, and with it the pane that a phone
    /// showed only for that.
    fn forget_outcome(&mut self) {
        self.notice = None;
        if self.ended.take().is_some() {
            self.main_shown = false;
        }
    }

    fn nothing_said(&self) -> bool {
        self.ended.is_none() && self.missing.is_none()
    }

    /// Reads again when something changed and somebody looks.
    async fn look(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        if self.stale && self.visible && self.phase == Phase::Ready {
            self.load(home).await?;
        }
        Ok(())
    }

    /// Reads the whole Inbox, in parts. When Home cannot give it, what is on
    /// the screen stays, with the reason.
    async fn load(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        self.load_for(home, None).await
    }

    async fn load_for(
        &mut self,
        home: &mut impl Home,
        unanswered: Option<&mut Waiting>,
    ) -> Result<(), BusError> {
        self.quiet = 0;
        self.loading = true;
        let read = read_all(home).await;
        self.loading = false;
        let (all, counts, over) = match read {
            Ok(read) => read,
            Err(refused) => {
                self.phase = Phase::Ready;
                let why = some(why(&refused), say!("inbox.could_not_refresh_inbox"));
                self.unread = Some(clean(&why));
                return Ok(());
            }
        };
        let first = !std::mem::replace(&mut self.known, true);
        let hand = self.under_the_hand();
        self.phase = Phase::Ready;
        self.stale = false;
        self.unread = None;
        let open = self.requests.open_id().map(str::to_string);
        // Its last words, for when it leaves with this look.
        let was = open.as_deref().and_then(|open| self.requests.find(open));
        let was = was.map(|was| (was.title.clone(), was.outside.clone()));
        if let Some(waiting) = unanswered.or(self.waiting.as_mut()) {
            if !waiting.is_over(&over) {
                waiting.follow_renewal(&self.requests, &all);
            }
        }
        self.requests.take(all, counts);
        let known = &self.requests;
        let mut left = BTreeMap::new();
        for (id, (mark, said)) in std::mem::take(&mut self.said) {
            match known.find(&id) {
                // It was said about this content and about no other.
                Some(request) if request.mark == mark => {
                    self.said.insert(id, (mark, said));
                }
                Some(_) => {}
                None => {
                    left.insert(id, said);
                }
            }
        }
        let over = self.take_back_what_is_over(home, &over).await;
        let pinned = self.missing.as_ref().map(|missing| missing.id.clone());
        let ended = open.filter(|open| self.requests.find(open).is_none());
        if let Some(wanted) = self.wanted.take() {
            self.open_wanted(&wanted);
        } else if let Some(pinned) = pinned {
            // It is only looked for again. A person who went on to the list of
            // a phone stays there.
            let main_shown = self.main_shown;
            self.open_wanted(&pinned);
            self.main_shown = main_shown;
        } else if let Some(ended) = ended {
            self.requests.close();
            let waits = self.waiting.as_ref().filter(|waits| waits.id == ended);
            let said = left.remove(&ended).or(waits.map(|_| Said {
                text: IN_HAND.into(),
                tone: Tone::Neutral,
                then: None,
            }));
            match said.zip(was) {
                // It had its answer, and that is what the person hears of it.
                Some((said, (title, outside))) => {
                    self.ended = Some(Ended {
                        title,
                        outside,
                        said,
                    })
                }
                None => self.missing = Some(Missing::new(&ended)),
            }
        } else if first && !self.phone {
            self.requests.open_first();
        }
        if self.list_alone() && !self.chose_list {
            self.requests.show(match self.requests.counts.attention {
                0 => Filter::All,
                _ => Filter::Review,
            });
        }
        if let Some(over) = over {
            self.say_why_it_went(over);
        }
        if self.under_the_hand() != hand {
            (self.moved, self.waits_for_the_eye) = (true, true);
        }
        let count = u32::try_from(self.requests.counts.attention).unwrap_or(u32::MAX);
        // A badge is an extra: Inbox works without it.
        let _ = home.badge(count.min(9_999)).await;
        self.mark_read(home).await;
        Ok(())
    }

    /// The content that each button on the screen belongs to, in their order.
    fn under_the_hand(&self) -> Vec<String> {
        if self.list_alone() {
            return page::cards(self).map(Request::tag).collect();
        }
        let shown = self.nothing_said().then(|| self.requests.opened());
        shown.flatten().map(Request::tag).into_iter().collect()
    }

    /// Home's question stands in front of the person, and its request is gone
    /// or another one by now: nothing would come of their answer.
    async fn take_back_what_is_over(
        &mut self,
        home: &mut impl Home,
        over: &[(String, String)],
    ) -> Option<Waiting> {
        let waits = self.waiting.take_if(|waits| waits.is_over(over))?;
        home.take_back(waits.task).await;
        Some(waits)
    }

    /// Says it at the request, or over what the person sees in its place.
    fn say_why_it_went(&mut self, over: Waiting) {
        let (why, tone, seen) = if let Some(request) = self.requests.find(&over.id) {
            let changed = (request.mark.clone(), Said::bad(CHANGED.into()));
            self.said.insert(over.id.clone(), changed);
            (CHANGED, Tone::Bad, self.stands_here(&over.id))
        } else {
            let gone = Missing::new(&over.id);
            let seen = !self.list_alone() && self.missing.as_ref() == Some(&gone);
            (gone.text, Tone::Warning, seen)
        };
        if !seen {
            self.notice = Some((about(&over.title, &over.outside, why), tone));
        }
    }

    /// On a phone the list and the open request take turns.
    fn list_alone(&self) -> bool {
        self.phone && !self.main_shown
    }

    /// Whether the person sees this request with what is said about it.
    fn stands_here(&self, id: &str) -> bool {
        if self.list_alone() {
            return page::cards(self).any(|card| card.id == id);
        }
        self.requests.opened().is_some_and(|open| open.id == id)
    }

    /// Home opened this app at one request.
    fn open_wanted(&mut self, wanted: &str) {
        self.look_elsewhere();
        self.main_shown = true;
        if self.requests.find(wanted).is_none() {
            self.requests.close();
            self.missing = Some(Missing::new(wanted));
            return;
        }
        self.requests.open(wanted);
        if self.requests.place_of_open().is_none() {
            self.requests.show(Filter::All);
            self.requests.open(wanted);
        }
        let place = self
            .requests
            .place_of_open()
            .and_then(|place| u32::try_from(place).ok());
        self.reveal = place.map(|place| (self.requests.version, place));
    }

    /// News is read once it was shown. A failure only leaves it new.
    async fn mark_read(&mut self, home: &mut impl Home) {
        if !self.visible {
            return;
        }
        let news = if self.list_alone() && self.requests.filter == Filter::Review {
            Requests::unread_news(page::cards(self))
        } else {
            self.requests.to_mark_read(self.phone && self.main_shown)
        };
        for part in news.chunks(PART) {
            let (ids, marks): (Vec<_>, Vec<_>) = part
                .iter()
                .map(|(id, mark)| (id.as_str(), mark.as_str()))
                .unzip();
            let done = home.inbox("seen", json!({ "ids": ids, "marks": marks }));
            let Ok(done) = done.await else {
                return;
            };
            // A newer message took the place of the one that was shown. It
            // stays new, and this app reads it at its next look.
            let changed: Vec<_> = done["changed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            self.stale |= !changed.is_empty();
            let read = ids.iter().copied().filter(|id| !changed.contains(id));
            self.requests.were_read(read);
        }
    }

    fn select(&mut self, key: &str) {
        let Some(id) = self.requests.by_key(key).map(|request| request.id.clone()) else {
            return;
        };
        self.notice = None;
        self.look_elsewhere();
        self.requests.open(&id);
        self.main_shown = true;
    }

    /// The person goes on from what stands in the pane.
    fn look_elsewhere(&mut self) {
        self.ended = None;
        self.missing = None;
        self.details = false;
    }

    async fn pressed(
        &mut self,
        home: &mut impl Home,
        id: &str,
        press: Option<u64>,
    ) -> Result<(), BusError> {
        match id {
            page::REFRESH => {
                self.notice = None;
                self.requests.forget_new();
                return self.load(home).await;
            }
            page::RETRY => return Box::pin(self.start(home)).await,
            page::THEN => return self.go_on(home, press).await,
            page::DETAILS => {
                self.details = !self.details;
                return Ok(());
            }
            _ => {}
        }
        // On a phone each request that waits has its buttons in the list too.
        let mut name = id.strip_prefix("card.").unwrap_or(id).splitn(3, '.');
        let (what, tag) = (
            name.next().unwrap_or_default(),
            name.next().unwrap_or_default(),
        );
        let rest = name.next().unwrap_or_default();
        if !["open", "answer", "dismiss", "all"].contains(&what) || self.waiting.is_some() {
            return Ok(());
        }
        // The press belongs to the request that the person read.
        let Some(request) = self.requests.by_tag(tag).cloned() else {
            match self.requests.opened() {
                Some(now) if !self.phone || self.main_shown => {
                    let changed = (now.mark.clone(), Said::bad(CHANGED.into()));
                    self.said.insert(now.id.clone(), changed);
                }
                _ => self.notice = Some((CHANGED.into(), Tone::Bad)),
            }
            return Ok(());
        };
        if what == "all" {
            self.select(&request.key());
            return Ok(());
        }
        if self.waits_for_the_eye {
            return Ok(());
        }
        self.notice = None;
        self.said.remove(&request.id);
        match what {
            "open" => self.open_app(home, &request, rest, press).await,
            "dismiss" => {
                let params = json!({ "id": request.id, "mark": request.mark });
                let done = home.inbox("dismiss", params).await;
                if let Err(error) = done {
                    return self.done(home, &request, Err(error), false).await;
                }
                self.load(home).await?;
                self.close_if_answered(&request.id);
                let current = self.requests.find(&request.id);
                if current.is_none_or(|now| now.mark == request.mark) {
                    self.report(&request, said_done(&json!({ "message": "Dismissed." })));
                }
                Ok(())
            }
            _ => self.answer(home, &request, rest).await,
        }
    }

    /// Opens what the last answer allowed.
    async fn go_on(&mut self, home: &mut impl Home, press: Option<u64>) -> Result<(), BusError> {
        let of_open = self
            .requests
            .opened()
            .and_then(|request| self.said.get_mut(&request.id))
            .map(|(_, said)| said);
        let said = self.ended.as_mut().map(|ended| &mut ended.said).or(of_open);
        let Some((said, then)) = said.and_then(|said| said.then.clone().map(|then| (said, then)))
        else {
            return Ok(());
        };
        if let Err(refused) = home.open(press, &then.app, &then.start).await {
            *said = Said {
                then: Some(then),
                ..Said::bad(some(
                    why(&refused),
                    say!("inbox.home_could_not_open_this_app"),
                ))
            };
        }
        Ok(())
    }

    async fn open_app(
        &mut self,
        home: &mut impl Home,
        request: &Request,
        place: &str,
        press: Option<u64>,
    ) -> Result<(), BusError> {
        let open = place
            .parse::<usize>()
            .ok()
            .and_then(|place| request.opens.get(place));
        let Some(open) = open else {
            return Ok(());
        };
        if let Err(refused) = home.open(press, &open.app, &open.start).await {
            let text = some(why(&refused), say!("inbox.home_could_not_open_this_app"));
            let said = (request.mark.clone(), Said::bad(text));
            self.said.insert(request.id.clone(), said);
        }
        Ok(())
    }

    async fn answer(
        &mut self,
        home: &mut impl Home,
        request: &Request,
        answer: &str,
    ) -> Result<(), BusError> {
        let Some(answer) = request.answers.iter().find(|known| known.id == answer) else {
            return Ok(());
        };
        let params = json!({ "id": request.id, "answer": answer.id, "mark": request.mark });
        if !answer.asks {
            let done = home.inbox("refuse", params).await;
            let gone = request.kind == "wallet_approval_request";
            let done = done.map(|done| said_done(&done));
            return self.done(home, request, done, gone).await;
        }
        match home.ask_person(params).await {
            Ok(task) => {
                self.waiting = Some(Waiting {
                    task,
                    id: request.id.clone(),
                    mark: request.mark.clone(),
                    answer: answer.id.clone(),
                    title: request.title.clone(),
                    outside: request.outside.clone(),
                });
                Ok(())
            }
            Err(refused) => self.done(home, request, Err(refused), false).await,
        }
    }

    /// Home's question has its answer, or ended without one.
    async fn home_answered(
        &mut self,
        home: &mut impl Home,
        task: u64,
        ending: Ending,
    ) -> Result<(), BusError> {
        let Some(waiting) = self.waiting.take_if(|waiting| waiting.task == task) else {
            return Ok(());
        };
        let nothing = say!("inbox.nothing_was_changed");
        let done = match ending {
            Ending::Done(_) => home.told(task).await.map(|done| said_done(&done)),
            // The person knows their own no.
            Ending::Failed(BusError::Denied(why)) if why == SAID_NO => {
                return self.unanswered(home, waiting, nothing).await;
            }
            Ending::Failed(BusError::Timeout(why)) if why == SAID_NOTHING => {
                return self.unanswered(home, waiting, NOBODY).await;
            }
            Ending::Failed(refused) => Err(refused),
            Ending::Cancelled => return self.unanswered(home, waiting, nothing).await,
        };
        let request = self.requests.find(&waiting.id).cloned();
        let request = request.unwrap_or_else(|| Request {
            id: waiting.id,
            title: waiting.title,
            outside: waiting.outside,
            ..Request::default()
        });
        self.done(home, &request, done, false).await
    }

    /// The request may have changed while Home was asking, even if the
    /// person left the question unanswered.
    async fn unanswered(
        &mut self,
        home: &mut impl Home,
        mut waiting: Waiting,
        text: &str,
    ) -> Result<(), BusError> {
        self.ended = None;
        self.load_for(home, Some(&mut waiting)).await?;
        if self.unread.is_some() {
            return Ok(());
        }
        let now = self.requests.find(&waiting.id);
        let Some(request) = now.filter(|request| request.mark == waiting.mark).cloned() else {
            if now.is_none() && !self.list_alone() && self.requests.opened().is_none() {
                self.missing = Some(Missing::new(&waiting.id));
            }
            self.close_if_answered(&waiting.id);
            self.say_why_it_went(waiting);
            return Ok(());
        };
        let said = Said {
            text: text.into(),
            tone: Tone::Neutral,
            then: None,
        };
        self.report(&request, said);
        Ok(())
    }

    /// A window opened for one question closes when it stops waiting for an answer.
    fn close_if_answered(&mut self, id: &str) {
        let still = self.requests.find(id);
        let asked = still.is_some_and(|request| request.attention);
        self.over |= self.came_for.as_deref() == Some(id) && !asked;
    }

    /// Reads the Inbox again and says what became of this request. `gone`:
    /// it does not come back, although Home may still list it for a moment.
    async fn done(
        &mut self,
        home: &mut impl Home,
        request: &Request,
        done: Result<Said, BusError>,
        gone: bool,
    ) -> Result<(), BusError> {
        let said = match done {
            Ok(said) => {
                if gone {
                    self.requests.is_gone(&request.id);
                }
                self.load(home).await?;
                self.close_if_answered(&request.id);
                said
            }
            Err(refused) => {
                // The request can be another one by now, or be gone. After no
                // answer in time it can have been done.
                if matches!(
                    refused,
                    BusError::Conflict(_)
                        | BusError::NotFound(_)
                        | BusError::Unavailable(_)
                        | BusError::Timeout(_)
                ) {
                    self.load(home).await?;
                }
                Said::bad(some(
                    why(&refused),
                    say!("inbox.inbox_action_could_not_be_completed"),
                ))
            }
        };
        self.report(request, said);
        Ok(())
    }

    fn report(&mut self, request: &Request, said: Said) {
        // An answer can move a request out of the list that stands here: what
        // became of it is said all the same.
        let mut stands_here = false;
        if let Some(now) = self.requests.find(&request.id) {
            let said = (now.mark.clone(), said.clone());
            self.said.insert(now.id.clone(), said);
            stands_here = self.stands_here(&request.id);
        }
        let free = match self.list_alone() {
            true => said.then.is_some(),
            false => self.requests.opened().is_none(),
        };
        if stands_here {
            return;
        }
        if free {
            // No other request takes its place under the person's hand.
            self.requests.close();
            self.missing = None;
            self.main_shown = true;
            self.ended = Some(Ended {
                title: some(&request.title, say!("inbox.request")),
                outside: request.outside.clone(),
                said,
            });
        } else {
            // The person reads another request by now, or the list. What stands
            // behind it is older than this.
            self.ended = None;
            let title = some(&request.title, say!("inbox.request"));
            let text = about(&title, &request.outside, &said.text);
            self.notice = Some((text, said.tone));
        }
    }

    async fn draw(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        let screen = page::screen(self);
        if screen != self.shown {
            self.shown.clone_from(&screen);
            home.show(screen).await?;
        }
        Ok(())
    }
}

/// Every entry, how many of them count, and the questions that are over.
type Look = (Vec<Request>, Counts, Vec<(String, String)>);

/// Every entry of one look at the Inbox.
async fn read_all(home: &mut impl Home) -> Result<Look, BusError> {
    let mut changed = 0;
    'look: loop {
        let mut all = Vec::new();
        let mut params = json!({ "max": PART });
        loop {
            let part = match home.inbox("list", params).await {
                Err(BusError::Conflict(_)) if changed + 1 < READS => {
                    changed += 1;
                    continue 'look;
                }
                part => Part::read(&part?),
            };
            all.extend(part.requests);
            let (counts, over) = (part.counts, part.over);
            // A part that does not go on would ask for the same one for ever.
            let next = part
                .next
                .filter(|next| *next >= all.len() as u64 && !part.at.is_empty());
            match next {
                Some(next) => params = json!({ "from": next, "max": PART, "at": part.at }),
                None => return Ok((all, counts, over)),
            }
        }
    }
}
