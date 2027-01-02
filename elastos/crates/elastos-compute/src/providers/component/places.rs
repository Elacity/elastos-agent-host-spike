//! Which apps run and which rest.
//!
//! Home reserves a place for each running app and sets its growth limit before
//! it runs. An app at rest keeps its process, its memory and everything it
//! waits for, but none of its code runs and it cannot grow: it counts what it
//! holds. All apps together never count more than `most` apps that run.
//!
//! When a place is needed, Home lets another app rest: one of the person with
//! the most running apps, and there the one that was looked at the longest ago.
//! What comes first and what comes later is counted here, and never taken from
//! a clock that can be put back.
//!
//! An app that a person sees, or that is at work, is left alone. Whoever wants
//! a place then waits. One thing goes before that: a person none of whose apps
//! runs gets one place from somebody who has several. Those apps rest one at
//! a time until the new app has enough room to start.
//!
//! Nothing in [`Table`] waits, so each rule can be tested without an app.
use super::super::fuel_bucket::V2_GUEST_MEMORY;
use super::CapsuleId;
use crate::providers::screen::Work;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

/// What a process at rest counts beside the memory of its app: its own program,
/// the app's compiled program and its threads.
pub(super) const PROCESS: usize = 16 * 1024 * 1024;
/// Half a place covers a new guest and its process.
const START_MEMORY: usize = V2_GUEST_MEMORY / 2 - PROCESS;
/// How long an app that is being opened waits for a place.
const START_WAIT: Duration = Duration::from_secs(10);
/// After this another app is asked to rest as well. The first may be slow.
const INSIST: Duration = Duration::from_secs(2);
/// A page asks for the screen that it shows every 2 seconds. An app whose screen
/// nobody asked for in this time is not on a screen any more.
#[cfg(not(test))]
const SEEN: Duration = Duration::from_secs(5);
#[cfg(test)]
const SEEN: Duration = Duration::from_millis(500);
/// An app's process that has not let its app rest by then is broken. It is
/// ended, as one that does not read what Home sends.
pub(super) const REST_WAIT: Duration = Duration::from_secs(30);

type Person = Option<String>;

/// Why an app got no place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoPlace {
    /// Every app that can rest does, and there is still no room.
    Full,
    /// This person's apps hold their share already.
    Share,
    /// The apps that run are on a screen or at work, or had no time to rest yet.
    Busy,
}

enum At {
    /// It is being opened and has no place yet.
    Coming { ticket: u64, extra: usize },
    /// The place reserved by Home and the limit sent to the guest.
    Running {
        reserved: usize,
        may: usize,
        asked: bool,
        wants: Option<u64>,
    },
    /// Its code does not run. With a ticket it waits for a place.
    Resting { wants: Option<u64>, extra: usize },
}

struct Seat {
    app: CapsuleId,
    person: Person,
    /// The count at which somebody last looked at it.
    looked: u64,
    /// When that was, to know whether it is still on a screen.
    seen: Option<Instant>,
    /// What the larger screen of an app says about that itself.
    shown: Option<watch::Receiver<Work>>,
    /// It was asked to rest and said that it is at work.
    works: bool,
    /// It is to rest even so.
    now: bool,
    /// This request already asked an app on a screen or at work to rest.
    forced: bool,
    /// What it held when it last went to rest.
    holds: usize,
    /// Its guest runs, and its process knows of its place. Before that there is
    /// nothing that could rest, and a question would never be answered.
    ready: bool,
    at: At,
    refused: Option<NoPlace>,
}

impl Seat {
    fn runs(&self) -> bool {
        matches!(self.at, At::Running { .. })
    }

    /// What it counts now.
    fn counts(&self) -> usize {
        match self.at {
            At::Coming { .. } => 0,
            At::Running { reserved, .. } => reserved,
            At::Resting { .. } => self.at_rest(),
        }
    }

    /// What it counts, or would count, at rest: never more than while it runs.
    fn at_rest(&self) -> usize {
        match self.at {
            At::Coming { .. } => 0,
            _ => (PROCESS + self.holds).min(V2_GUEST_MEMORY),
        }
    }

    /// Its place in the line, and how many apps besides may be asked to rest
    /// for it because the ones before did not answer.
    fn waits(&self) -> Option<(u64, usize)> {
        match self.at {
            At::Coming { ticket, extra } => Some((ticket, extra)),
            At::Resting { wants, extra } => wants.map(|ticket| (ticket, extra)),
            At::Running { .. } => None,
        }
        .filter(|_| self.refused.is_none())
    }
}

/// The rules, and nothing that waits.
struct Table {
    most: usize,
    /// The time of this change. It only ever goes forward.
    now: Instant,
    seats: HashMap<u64, Seat>,
    count: u64,
}

impl Table {
    fn new(most: usize) -> Self {
        Self {
            most,
            now: Instant::now(),
            seats: HashMap::new(),
            count: 0,
        }
    }

    fn next(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    fn room(&self) -> usize {
        self.most * V2_GUEST_MEMORY
    }

    fn running_of(&self, person: &Person) -> usize {
        let of = |seat: &&Seat| seat.runs() && seat.person == *person;
        self.seats.values().filter(of).count()
    }

    /// Whether this person may open one more app. A person may keep at most half
    /// of what the others left, so there is always something for the next one. A
    /// first app is never refused for this.
    fn has_share(&self, person: &Person) -> bool {
        let (mut own, mut others) = (0, 0);
        for seat in self.seats.values() {
            let counts = match seat.at {
                At::Coming { .. } => PROCESS,
                _ => seat.at_rest(),
            };
            *(if seat.person == *person {
                &mut own
            } else {
                &mut others
            }) += counts;
        }
        // One app must always be able to run beside all that rest.
        let left = (self.room() - V2_GUEST_MEMORY).saturating_sub(others);
        own == 0 || own + PROCESS <= left / 2
    }

    fn enter(&mut self, app: CapsuleId, person: Person) -> Result<u64, NoPlace> {
        if !self.has_share(&person) {
            return Err(NoPlace::Share);
        }
        let ticket = self.next();
        let seat = Seat {
            app,
            person,
            looked: ticket,
            seen: None,
            shown: None,
            works: false,
            now: false,
            forced: false,
            holds: 0,
            ready: false,
            at: At::Coming { ticket, extra: 0 },
            refused: None,
        };
        self.seats.insert(ticket, seat);
        self.balance();
        Ok(ticket)
    }

    fn leave(&mut self, seat: u64) {
        self.seats.remove(&seat);
        self.balance();
    }

    fn looked(&mut self, app: &CapsuleId) {
        let count = self.next();
        let mut shown = Vec::new();
        for (id, seat) in self.seats.iter_mut().filter(|(_, seat)| seat.app == *app) {
            seat.looked = count;
            seat.seen = Some(self.now);
            shown.push(*id);
        }
        // What a person comes back to goes on, if it rested.
        for seat in shown {
            self.want(seat);
        }
    }

    fn on_a_screen(&self, seat: &Seat) -> bool {
        let shown = seat.shown.as_ref();
        shown.is_some_and(|shown| *shown.borrow() != Work::Hidden)
            || seat.seen.is_some_and(|seen| self.now < seen + SEEN)
    }

    /// When the next app is no longer on a screen, if nobody asks for it again.
    fn next_unseen(&self) -> Option<Instant> {
        let seen = self.seats.values().filter(|seat| self.on_a_screen(seat));
        // A larger screen tells of its end by itself, see `Place::wait`.
        let ends = seen.filter_map(|seat| Some(seat.seen? + SEEN));
        ends.filter(|end| *end > self.now).min()
    }

    /// It is at work and did not rest, or that work is done.
    fn works(&mut self, seat: u64, works: bool) {
        if let Some(seat) = self.seats.get_mut(&seat) {
            seat.works = works;
            if let (true, At::Running { asked, wants, .. }) = (works, &mut seat.at) {
                (*asked, *wants) = (false, None);
            }
        }
        self.balance();
    }

    fn ready(&mut self, seat: u64) {
        if let Some(seat) = self.seats.get_mut(&seat) {
            seat.ready = true;
        }
        self.balance();
    }

    /// Its code has stopped running. It holds this much until it has a place.
    fn rested(&mut self, seat: u64, holds: usize) {
        if let Some(seat) = self.seats.get_mut(&seat) {
            if let At::Running { may, wants, .. } = seat.at {
                seat.holds = holds.min(may);
                seat.works = false;
                seat.at = At::Resting { wants, extra: 0 };
            }
        }
        self.balance();
    }

    /// Something came for an app that rests or was asked to.
    fn want(&mut self, seat: u64) {
        let ticket = self.next();
        if let Some(seat) = self.seats.get_mut(&seat) {
            match &mut seat.at {
                At::Resting { wants, .. }
                | At::Running {
                    wants, asked: true, ..
                } => {
                    wants.get_or_insert(ticket);
                }
                _ => {}
            }
        }
        self.balance();
    }

    /// The apps that were asked have not made room in a while. If none could be
    /// asked, this only looks again.
    fn insist(&mut self, seat: u64) {
        let asked = |seat: &Seat| matches!(seat.at, At::Running { asked: true, .. });
        let asked = self.seats.values().any(asked);
        if let Some(seat) = self.seats.get_mut(&seat).filter(|_| asked) {
            if let At::Coming { extra, .. } | At::Resting { extra, .. } = &mut seat.at {
                *extra += 1;
            }
        }
        self.balance();
    }

    /// The app that gets the next place: of the person with the fewest running
    /// apps, and there the one that waits the longest.
    fn first_in_line(&self) -> Option<u64> {
        let line = self.seats.iter().filter_map(|(id, seat)| {
            let (ticket, _) = seat.waits()?;
            Some((self.running_of(&seat.person), ticket, *id))
        });
        line.min().map(|(_, _, id)| id)
    }

    /// Keep one full place for another person even if every running app
    /// grows to its limit before resting. Count the most each could then
    /// retain, including its process. When the last two places of one person
    /// would consume the reserve, split the remaining memory between them.
    fn allowance(&self, first: u64, free: usize) -> usize {
        let seat = &self.seats[&first];
        let mut left = self
            .room()
            .saturating_sub(V2_GUEST_MEMORY)
            .max(V2_GUEST_MEMORY);
        for (id, other) in &self.seats {
            if *id == first || other.person != seat.person {
                continue;
            }
            let retained = match other.at {
                At::Running { may, .. } => (PROCESS + may).min(V2_GUEST_MEMORY),
                _ => other.at_rest(),
            };
            left = left.saturating_sub(retained);
        }
        if free >= 2 * V2_GUEST_MEMORY && left < 2 * V2_GUEST_MEMORY {
            left /= 2;
        }
        let room = free.min(left);
        if room >= V2_GUEST_MEMORY {
            V2_GUEST_MEMORY
        } else {
            // A smaller place must also cover its process on the next rest.
            room.saturating_sub(PROCESS).max(seat.holds)
        }
    }

    /// The app that rests next, and whether it does so even from its work. An app
    /// of the one it makes room for goes before the app of somebody who has as
    /// many.
    fn next_to_rest(&self, room_for: &Person) -> Option<(u64, bool)> {
        let can = self
            .seats
            .iter()
            .filter(|(_, seat)| seat.ready && matches!(seat.at, At::Running { asked: false, .. }));
        let order = |(_, seat): &(&u64, &Seat)| {
            let own = seat.person == *room_for;
            let unseen = !self.on_a_screen(seat);
            let running = self.running_of(&seat.person);
            (running, own, unseen, u64::MAX - seat.looked)
        };
        let free = |(_, seat): &(&u64, &Seat)| !seat.works && !self.on_a_screen(seat);
        if let Some((id, _)) = can.clone().filter(free).max_by_key(order) {
            return Some((*id, false));
        }
        // A person without a running app gets one from somebody with several.
        let several = |(_, seat): &(&u64, &Seat)| self.running_of(&seat.person) > 1;
        let can = can.filter(|_| self.running_of(room_for) == 0);
        // Prefer the most room guaranteed by one rest, even at the guest's limit.
        can.filter(several)
            .max_by_key(|entry| {
                let frees = match entry.1.at {
                    At::Running { reserved, may, .. } => reserved.saturating_sub(may + PROCESS),
                    _ => 0,
                };
                (frees, order(entry))
            })
            .map(|(id, _)| (*id, true))
    }

    /// Gives out what is free, and asks apps to rest for what is not.
    fn balance(&mut self) {
        while let Some(first) = self.first_in_line() {
            let running = self.seats.values().filter(|seat| seat.runs()).count();
            let others = |(id, seat): (&u64, &Seat)| (*id != first).then(|| seat.counts());
            let taken: usize = self.seats.iter().filter_map(others).sum();
            let free = self.room().saturating_sub(taken);
            let seat = &self.seats[&first];
            let coming = matches!(seat.at, At::Coming { .. });
            let may = self.allowance(first, free);
            // A waking guest already has its memory and needs no room to grow.
            let fits = running < self.most && (!coming || may >= START_MEMORY);
            if !fits || free < V2_GUEST_MEMORY {
                let (waiting, extra) = self
                    .seats
                    .values()
                    .filter_map(Seat::waits)
                    .fold((0, 0), |(n, most), (_, extra)| (n + 1, most.max(extra)));
                let asked = |seat: &&Seat| matches!(seat.at, At::Running { asked: true, .. });
                let asked = self.seats.values().filter(asked).count();
                // Use spare room before interrupting a screen or work. This
                // also works when the last person has only one app left.
                let protected =
                    |s: &Seat| !s.runs() || (s.ready && (s.works || self.on_a_screen(s)));
                let partial = fits
                    && asked == 0
                    && self.running_of(&seat.person) == 0
                    && (seat.forced || self.seats.values().all(protected));
                if !partial && asked < waiting + extra {
                    let candidate = self.next_to_rest(&seat.person);
                    if let Some((rests, now)) =
                        candidate.filter(|(_, now)| !now || !seat.forced || (!fits && asked == 0))
                    {
                        self.seats.get_mut(&first).unwrap().forced |= now;
                        let seat = self.seats.get_mut(&rests).unwrap();
                        seat.now = now;
                        if let At::Running { asked, .. } = &mut seat.at {
                            *asked = true;
                        }
                        continue;
                    }
                }
                if !partial {
                    if running > 0 {
                        return;
                    }
                    if coming {
                        // A rest can reveal that this person's apps grew
                        // after admission. The reserve is still available
                        // to someone else.
                        let why = if free >= PROCESS + START_MEMORY {
                            NoPlace::Share
                        } else {
                            NoPlace::Full
                        };
                        self.seats.get_mut(&first).unwrap().refused = Some(why);
                        continue;
                    }
                }
            }
            let seat = self.seats.get_mut(&first).unwrap();
            seat.ready = false;
            seat.forced = false;
            seat.at = At::Running {
                reserved: free.min(V2_GUEST_MEMORY),
                may,
                asked: false,
                wants: None,
            };
        }
    }
}

/// The places of all apps of one provider.
pub(super) struct Places {
    table: Mutex<Table>,
    changed: Notify,
}

impl Default for Places {
    fn default() -> Self {
        Self::new(super::V2_RESIDENT_CAP_PRODUCTION)
    }
}

impl Places {
    pub fn new(most: usize) -> Self {
        Self {
            table: Mutex::new(Table::new(most)),
            changed: Notify::new(),
        }
    }

    #[cfg(test)]
    pub fn set_most(&self, most: usize) {
        self.table().most = most;
    }

    /// As many small apps of this person rest here, so that a test need not open them.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn rest_for_test(&self, person: &str, count: usize) {
        self.change(|table| {
            for number in 0..count {
                let looked = table.next();
                let seat = Seat {
                    app: CapsuleId::new(format!("at-rest-{looked}-{number}")),
                    person: Some(person.into()),
                    looked,
                    seen: None,
                    shown: None,
                    works: false,
                    now: false,
                    forced: false,
                    holds: 0,
                    ready: true,
                    at: At::Resting {
                        wants: None,
                        extra: 0,
                    },
                    refused: None,
                };
                table.seats.insert(looked, seat);
            }
        });
    }

    /// Whether this app rests now.
    #[cfg(test)]
    pub fn rests(&self, app: &CapsuleId) -> bool {
        let rests = |seat: &Seat| seat.app == *app && matches!(seat.at, At::Resting { .. });
        self.table().seats.values().any(rests)
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut Table) -> T) -> T {
        let changed = {
            let mut table = self.table();
            table.now = Instant::now();
            change(&mut table)
        };
        self.changed.notify_waiters();
        changed
    }

    /// Somebody looked at this app's screen. If it rests, it goes on.
    pub fn looked(&self, app: &CapsuleId) {
        self.change(|table| table.looked(app));
    }

    /// Whether this person has to end an app before one more can be opened.
    pub fn refuses(&self, person: &Person) -> bool {
        !self.table().has_share(person)
    }

    /// A place for an app that is being opened. It rests others if it must.
    pub async fn open(self: &Arc<Self>, app: CapsuleId, person: Person) -> Result<Place, NoPlace> {
        let seat = self.change(|table| table.enter(app, person))?;
        // A caller that is gone gives the place back with this.
        let place = Place {
            places: self.clone(),
            seat,
        };
        let waited = tokio::time::timeout(START_WAIT, place.wait()).await;
        waited.unwrap_or(Err(NoPlace::Busy)).map(|_| place)
    }
}

/// One app's place. It goes back when this is dropped, after the app's process
/// has ended.
pub(super) struct Place {
    places: Arc<Places>,
    seat: u64,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.places.change(|table| table.leave(self.seat));
    }
}

impl Place {
    async fn until<T>(&self, found: impl Fn(&Seat) -> Option<T>) -> T {
        loop {
            let changed = self.places.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(found) = found(&self.places.table().seats[&self.seat]) {
                return found;
            }
            changed.await;
        }
    }

    /// Returns what the app may hold once it runs.
    async fn wait(&self) -> Result<usize, NoPlace> {
        let answer = self.until(|seat| match (&seat.at, seat.refused) {
            (_, Some(why)) => Some(Err(why)),
            (
                At::Running {
                    may, asked: false, ..
                },
                _,
            ) => Some(Ok(*may)),
            _ => None,
        });
        tokio::pin!(answer);
        let mut insist = Instant::now() + INSIST;
        loop {
            // An app that has left the screen may make room at once.
            let unseen = self.places.table().next_unseen();
            let until = unseen.map_or(insist, |at| at.min(insist));
            if let Ok(answer) = tokio::time::timeout_at(until, &mut answer).await {
                return answer;
            }
            if Instant::now() < insist {
                self.places.change(Table::balance);
            } else {
                insist = Instant::now() + INSIST;
                self.places.change(|table| table.insist(self.seat));
            }
        }
    }

    /// What this app may hold while it runs.
    pub(super) fn may(&self) -> usize {
        match self
            .places
            .table()
            .seats
            .get(&self.seat)
            .map(|seat| &seat.at)
        {
            Some(At::Running { may, .. }) => *may,
            _ => V2_GUEST_MEMORY,
        }
    }

    /// This app has a larger screen, which knows who looks at it.
    pub fn shown_by(&self, work: watch::Receiver<Work>) {
        self.places.change(|table| {
            if let Some(seat) = table.seats.get_mut(&self.seat) {
                seat.shown = Some(work);
            }
        });
    }

    /// The guest runs now, so it can be asked to rest.
    pub fn ready(&self) {
        self.places.change(|table| table.ready(self.seat));
    }

    /// Returns when this app is to rest, and whether also from its work.
    pub async fn asked_to_rest(&self) -> bool {
        self.until(|seat| matches!(seat.at, At::Running { asked: true, .. }).then_some(seat.now))
            .await
    }

    pub fn works(&self, works: bool) {
        self.places.change(|table| table.works(self.seat, works));
    }

    pub fn rested(&self, holds: usize) {
        self.places.change(|table| table.rested(self.seat, holds));
    }

    pub fn want(&self) {
        self.places.change(|table| table.want(self.seat));
    }

    /// Returns what the app may hold, once it has a place again.
    pub async fn given(&self) -> usize {
        // While nothing comes for it, it waits for nothing and hurries nobody.
        self.until(|seat| (!matches!(seat.at, At::Resting { wants: None, .. })).then_some(()))
            .await;
        // Only an app that is being opened is ever refused.
        let Ok(may) = self.wait().await else {
            return std::future::pending().await;
        };
        // The caller has the answer in this same step.
        self.ready();
        may
    }
}

#[cfg(test)]
#[path = "places_tests.rs"]
mod tests;
