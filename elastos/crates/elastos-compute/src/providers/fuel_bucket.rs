//! One token bucket per v2 guest. The store's fuel is the loan this bucket
//! has lent. Wasmtime's component host-call fuel (`DEFAULT_HOSTCALL_FUEL`,
//! 128 MiB of guest bytes copied into the host) is a separate budget: this
//! bucket does not bound host allocation.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wasmtime::{ResourceLimiter, Result};

/// Capacity. On this Mac the debug build of the shipped busy loop burned
/// 1_900_589_658 fuel per second, so this is about two seconds of that burn.
/// The property test uses the constant. It does not read the machine.
pub(crate) const V2_BUCKET_CAPACITY: u64 = 3_800_000_000;
/// Refill per second of monotonic time. A resident that spends a few dozen
/// fuel every two seconds needs on the order of 32 fuel per second. This is
/// far above that and about 0.2% of the measured full burn, so a busy loop
/// still empties the bucket in about two seconds.
pub(crate) const V2_BUCKET_REFILL_PER_SEC: u64 = 4_000_000;

/// One v2 guest's linear memories and tables, summed. A dropped memory is
/// not returned: Wasmtime 48 has no drop callback, so the count only grows.
pub(crate) const V2_GUEST_MEMORY: usize = 128 * 1024 * 1024;
const V2_INSTANCES: usize = 16;
const V2_MEMORIES: usize = 4;
const V2_TABLES: usize = 32;

/// One host wait. It parks only after a tick with no guest code.
#[derive(Default)]
struct GuestWait {
    since: Option<Instant>,
    ran: bool,
}
impl GuestWait {
    fn begin(&mut self, now: Instant) {
        if self.since.is_none() {
            self.since = Some(now);
            self.ran = false;
        }
    }
    fn note(&mut self) {
        if self.since.is_some() {
            self.ran = true;
        }
    }
    fn parks(&mut self, now: Instant, tick: Duration) -> bool {
        let Some(since) = self.since.take() else {
            return false;
        };
        let ran = self.ran;
        self.ran = false;
        !ran && now.saturating_duration_since(since) > tick
    }
    fn clear(&mut self) {
        self.since = None;
        self.ran = false;
    }
}

pub(crate) struct FuelBucket {
    capacity: u64,
    balance: u64,
    pub(crate) lent: u64,
    at: Instant,
    /// This suspension was already charged. A spurious poll must not read fuel again.
    pub(crate) open: bool,
    /// The guest is suspended. [`Self::wake_from_park`] is the one place that
    /// refills `window_ticks`, and only while this is set.
    pub(crate) parked: bool,
    /// Ticks since the last wake from a parked wait. An event that arrives
    /// while the guest is executing does not refill this.
    pub(crate) window_ticks: u64,
    event_wait: GuestWait,
    sleep_wait: GuestWait,
    /// Store fuel right after a host wait armed the deadline. A tick with
    /// no burn since that arm is host or scheduler time, not guest time.
    pub(crate) host_arm: Option<u64>,
    /// Refill below one fuel unit, kept across wakes.
    remainder: u64,
    /// Refill per second. Home raises it for its own view, and while a person
    /// looks at the app's larger screen. See [`Self::refill_at`].
    rate: u64,
    /// `get_fuel` or `set_fuel` failed. The run ends with this name.
    pub(crate) fault: Option<&'static str>,
    clock_ms: u64,
    /// The latest time that the guest read. Its clock never goes back.
    seen_ms: u64,
    #[cfg(test)]
    pub(crate) wall_origin: Option<Instant>,
}

impl FuelBucket {
    pub(crate) fn full(capacity: u64, now: Instant) -> Self {
        Self {
            capacity,
            balance: capacity,
            lent: capacity,
            at: now,
            open: false,
            parked: false,
            window_ticks: 0,
            event_wait: GuestWait::default(),
            sleep_wait: GuestWait::default(),
            host_arm: None,
            remainder: 0,
            rate: V2_BUCKET_REFILL_PER_SEC,
            fault: None,
            clock_ms: 0,
            seen_ms: 0,
            #[cfg(test)]
            wall_origin: None,
        }
    }

    /// Record the loan after a host wait. The next unburned tick is not guest time.
    pub(crate) fn arm_after_host(&mut self, fuel: u64) {
        self.host_arm = Some(fuel);
    }

    /// True when the deadline fired with no guest burn since [`Self::arm_after_host`].
    pub(crate) fn take_host_arm_if_unburned(&mut self, remaining: u64) -> bool {
        matches!(self.host_arm.take(), Some(armed) if remaining >= armed)
    }

    /// Charge `lent - remaining`, refill, and lend again. `None` means the
    /// loan is gone and the run is execution-bound. A parked bucket returns
    /// the loan it already wrote.
    pub(crate) fn settle(&mut self, remaining: u64, now: Instant) -> Option<u64> {
        if self.open {
            return Some(self.lent);
        }
        let burned = self.lent.saturating_sub(remaining);
        self.balance = self.balance.saturating_sub(burned);
        let elapsed = now.saturating_duration_since(self.at);
        let add = refill_at(self.rate, elapsed, &mut self.remainder).min(self.capacity);
        self.at = now;
        self.balance = self.balance.saturating_add(add).min(self.capacity);
        self.open = true;
        if self.balance == 0 {
            self.lent = 0;
            return None;
        }
        self.lent = self.balance;
        Some(self.lent)
    }

    /// The refill from now on, for a view of Home and for an app of the larger
    /// screen.
    pub(crate) fn refill_at(&mut self, per_second: u64) {
        self.rate = per_second;
    }

    /// How long this app has to pause so that its bucket is never empty: its
    /// own work goes on as fast as the bucket fills, and no call ends it.
    pub(crate) fn pause(&self) -> Duration {
        let low = self.capacity / 10;
        let missing = low.saturating_sub(self.balance);
        Duration::from_secs_f64(missing as f64 / self.rate.max(1) as f64)
    }

    /// A wait inside a call of the larger screen has ended.
    pub(crate) fn waited(&mut self) {
        self.window_ticks = 0;
    }

    /// Idle time counts only while the guest is suspended (`parked`).
    /// This is the one place a parked wait refills `window_ticks`.
    pub(crate) fn wake_from_park(&mut self) {
        if self.parked {
            self.window_ticks = 0;
        }
        self.parked = false;
    }

    pub(crate) fn resume(&mut self) {
        self.wake_from_park();
        self.open = false;
    }

    /// Take fuel for one app part out of this balance. The app keeps at least
    /// half, so a part it started cannot end the app itself. The caller has
    /// just settled, and writes the smaller [`Self::lent`] to the store.
    pub(crate) fn lend_part(&mut self, most: u64) -> u64 {
        let part = (self.balance / 2).min(most);
        self.balance -= part;
        self.lent = self.balance;
        part
    }

    /// Give back what a part did not burn. The app's next settle lends it.
    pub(crate) fn return_part(&mut self, unspent: u64) {
        self.balance = self.balance.saturating_add(unspent).min(self.capacity);
    }

    /// Charge host work that has no store at hand. The next settle lowers the loan.
    pub(crate) fn charge_host(&mut self, units: u64) {
        self.balance = self.balance.saturating_sub(units);
    }

    #[cfg(test)]
    pub(crate) fn park(&mut self) {
        self.parked = true;
    }

    pub(crate) fn begin_event_wait(&mut self, now: Instant) {
        self.event_wait.begin(now);
    }
    pub(crate) fn begin_sleep_wait(&mut self, now: Instant) {
        self.sleep_wait.clear();
        self.sleep_wait.begin(now);
    }
    pub(crate) fn note_guest_ran(&mut self) {
        self.event_wait.note();
        self.sleep_wait.note();
    }
    pub(crate) fn end_event_wait(&mut self, now: Instant, tick: Duration) {
        if self.event_wait.parks(now, tick) {
            self.parked = true;
        }
    }
    pub(crate) fn end_sleep_wait(&mut self, now: Instant, tick: Duration) {
        if self.sleep_wait.parks(now, tick) {
            self.parked = true;
        }
    }
    pub(crate) fn clear_sleep_wait(&mut self) {
        self.sleep_wait.clear();
    }

    /// The store-level burn sets the gap to zero so the assertion is the
    /// loan, not the scheduler.
    #[cfg(test)]
    pub(crate) fn close_the_gap(&mut self) {
        self.at = Instant::now() + Duration::from_secs(1);
    }

    pub(crate) fn now_ms(&mut self) -> u64 {
        self.seen_ms = self.clock_ms;
        self.clock_ms
    }

    pub(crate) fn clock_ms(&self) -> u64 {
        self.clock_ms
    }

    /// The wait for `deadline_ms` is over. When something else ended it early,
    /// only the time that went by counts. `from_ms` is what the clock said when
    /// the wait began. A longer wait beside it keeps the clock where it is.
    pub(crate) fn woke(&mut self, from_ms: u64, deadline_ms: u64, waited: Duration) {
        if self.clock_ms == deadline_ms {
            let waited = u64::try_from(waited.as_millis()).unwrap_or(u64::MAX);
            let now = from_ms.saturating_add(waited).max(self.seen_ms);
            self.clock_ms = now.min(deadline_ms);
        }
    }

    /// How long a `sleep-until` blocks. The wait is the gap on this guest's
    /// clock. That parked time is outside the run deadline.
    pub(crate) fn sleep_for(&mut self, deadline_ms: u64) -> Duration {
        let wait = deadline_ms.saturating_sub(self.clock_ms);
        self.clock_ms = self.clock_ms.max(deadline_ms);
        // `from_millis` panics past this. A guest that asks for the end of
        // time waits this long; the deadline itself is still recorded above.
        const MAX_SLEEP_MS: u64 = u64::MAX / 1_000_000;
        Duration::from_millis(wait.min(MAX_SLEEP_MS))
    }
}

/// Whole fuel units in `elapsed`, plus any fraction still held in `remainder`.
/// A 0.9 ms gap is 900 µs and is not dropped.
#[cfg(test)]
pub(crate) fn refill(elapsed: Duration, remainder: &mut u64) -> u64 {
    refill_at(V2_BUCKET_REFILL_PER_SEC, elapsed, remainder)
}

fn refill_at(per_second: u64, elapsed: Duration, remainder: &mut u64) -> u64 {
    let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    let acc = remainder.saturating_add(per_second.saturating_mul(us));
    *remainder = acc % 1_000_000;
    acc / 1_000_000
}

/// What one guest holds, and how much it may hold now. An app at rest may not
/// grow, and one that Home woke while it was short of room may grow less.
/// Memory held by running app parts comes out of the same total and is returned
/// when a part's store is gone.
pub(crate) struct Held {
    used: AtomicUsize,
    parts: AtomicUsize,
    may: AtomicUsize,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            used: AtomicUsize::new(0),
            parts: AtomicUsize::new(0),
            may: AtomicUsize::new(V2_GUEST_MEMORY),
        }
    }
}

impl Held {
    pub(crate) fn all(&self) -> usize {
        self.used.load(Ordering::Acquire) + self.parts.load(Ordering::Acquire)
    }

    /// No app ever gets more than one app may hold.
    pub(crate) fn allow(&self, bytes: usize) {
        self.may
            .store(bytes.min(V2_GUEST_MEMORY), Ordering::Release);
    }
}

#[derive(Default)]
pub(crate) struct GuestMemory {
    held: Arc<Held>,
}

/// One running part's share of its app's memory. Dropping it returns the share.
pub(crate) struct PartMemory {
    held: Arc<Held>,
    bytes: usize,
}

impl Drop for PartMemory {
    fn drop(&mut self) {
        self.held.parts.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

impl ResourceLimiter for GuestMemory {
    fn memory_growing(&mut self, current: usize, desired: usize, _: Option<usize>) -> Result<bool> {
        self.grow(desired.saturating_sub(current))
    }

    fn table_growing(&mut self, current: usize, desired: usize, _: Option<usize>) -> Result<bool> {
        let bytes = desired
            .saturating_sub(current)
            .saturating_mul(std::mem::size_of::<usize>());
        self.grow(bytes)
    }

    fn instances(&self) -> usize {
        V2_INSTANCES
    }

    fn memories(&self) -> usize {
        V2_MEMORIES
    }

    fn tables(&self) -> usize {
        V2_TABLES
    }
}

impl GuestMemory {
    pub(crate) fn held(&self) -> Arc<Held> {
        self.held.clone()
    }

    fn has_room(&self, bytes: usize) -> bool {
        let held = self.held.all().checked_add(bytes);
        held.is_some_and(|held| held <= self.held.may.load(Ordering::Acquire))
    }

    fn grow(&mut self, bytes: usize) -> Result<bool> {
        let fits = self.has_room(bytes);
        if fits {
            self.held.used.fetch_add(bytes, Ordering::AcqRel);
        }
        Ok(fits)
    }

    /// Only the guest's own thread grows or reserves; other threads only return.
    pub(crate) fn reserve_part(&mut self, bytes: usize) -> Option<PartMemory> {
        self.has_room(bytes).then(|| {
            self.held.parts.fetch_add(bytes, Ordering::AcqRel);
            PartMemory {
                held: self.held.clone(),
                bytes,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_that_ends_early_counts_only_the_time_that_went_by() {
        let ms = Duration::from_millis;
        let mut bucket = FuelBucket::full(V2_BUCKET_CAPACITY, Instant::now());
        // Something came after 200 ms of a minute.
        assert_eq!(bucket.sleep_for(60_000), ms(60_000));
        bucket.woke(0, 60_000, ms(200));
        assert_eq!(bucket.now_ms(), 200);
        // The next wait is as long as it says, and ends where it was to end.
        assert_eq!(bucket.sleep_for(1_200), ms(1_000));
        bucket.woke(200, 1_200, ms(1_003));
        assert_eq!(bucket.now_ms(), 1_200);
        // A longer wait beside it goes on, and its end is not taken back.
        bucket.sleep_for(1_500);
        bucket.sleep_for(9_000);
        bucket.woke(1_200, 1_500, ms(300));
        assert_eq!(bucket.clock_ms(), 9_000);
        // What the guest has read stays true.
        assert_eq!(bucket.now_ms(), 9_000);
        bucket.woke(1_500, 9_000, ms(10));
        assert_eq!(bucket.now_ms(), 9_000);
        // A wait without an end leaves a clock that goes on.
        bucket.sleep_for(u64::MAX);
        bucket.woke(9_000, u64::MAX, ms(5));
        assert_eq!(bucket.now_ms(), 9_005);
    }

    /// What an app may hold follows its place. It keeps what it has, and what
    /// it asks for beyond that fails as it does at the limit of every app.
    #[test]
    fn an_app_grows_only_as_far_as_its_place_allows() {
        let mut memory = GuestMemory::default();
        let page = 64 * 1024;
        assert!(memory.memory_growing(0, page, None).unwrap());
        memory.held().allow(memory.held().all());
        assert!(!memory.memory_growing(page, 2 * page, None).unwrap());
        assert!(memory.reserve_part(1).is_none());
        assert_eq!(memory.held().all(), page);
        memory.held().allow(2 * page);
        assert!(memory.memory_growing(page, 2 * page, None).unwrap());
        assert!(!memory.memory_growing(2 * page, 3 * page, None).unwrap());
        memory.held().allow(usize::MAX);
        assert!(!memory.memory_growing(0, V2_GUEST_MEMORY, None).unwrap());
        assert!(memory
            .memory_growing(2 * page, V2_GUEST_MEMORY, None)
            .unwrap());
    }

    fn model(steps: &[(u64, u64)]) -> (u64, bool, u64) {
        let mut balance = V2_BUCKET_CAPACITY;
        let mut lent = V2_BUCKET_CAPACITY;
        let mut spent = 0u64;
        let mut alive = true;
        let mut remainder = 0u64;
        for &(burn, ms) in steps {
            if !alive {
                break;
            }
            let burn = burn.min(lent);
            spent += burn;
            balance = balance.saturating_sub(burn);
            let add = refill(Duration::from_millis(ms), &mut remainder);
            balance = balance.saturating_add(add).min(V2_BUCKET_CAPACITY);
            if balance == 0 {
                alive = false;
                lent = 0;
            } else {
                lent = balance;
            }
        }
        (spent, alive, lent)
    }

    fn drive(steps: &[(u64, u64)]) -> (u64, bool, u64) {
        let mut now = Instant::now();
        let mut bucket = FuelBucket::full(V2_BUCKET_CAPACITY, now);
        let mut spent = 0u64;
        let mut alive = true;
        for &(burn, ms) in steps {
            if !alive {
                break;
            }
            now += Duration::from_millis(ms);
            bucket.resume();
            let burn = burn.min(bucket.lent);
            let remaining = bucket.lent - burn;
            spent += burn;
            if bucket.settle(remaining, now).is_none() {
                alive = false;
            }
        }
        (spent, alive, bucket.lent)
    }

    fn assert_bound(steps: &[(u64, u64)]) {
        let (spent, alive, lent) = drive(steps);
        let (model_spent, model_alive, model_lent) = model(steps);
        assert_eq!((spent, alive, lent), (model_spent, model_alive, model_lent));
        let window: u64 = steps.iter().map(|(_, ms)| *ms).sum();
        let cap = V2_BUCKET_CAPACITY
            .saturating_add(V2_BUCKET_REFILL_PER_SEC.saturating_mul(window) / 1_000);
        assert!(spent <= cap, "spent {spent} over {window} ms, bound {cap}");
    }

    #[test]
    fn spend_stays_inside_the_bucket_for_every_listed_shape() {
        let b = V2_BUCKET_CAPACITY;
        assert_bound(&[(1_000, 10); 40]);
        assert_bound(
            &[(400, 5), (700, 5)]
                .into_iter()
                .cycle()
                .take(40)
                .collect::<Vec<_>>(),
        );
        assert_bound(&(1..=80).map(|i| (i * 1_000, 2)).collect::<Vec<_>>());
        assert_bound(&[(u64::MAX, 0); 4]);
        let exact = V2_BUCKET_REFILL_PER_SEC / 10;
        assert_bound(&[(exact, 100); 20]);
        assert_bound(&[(u64::MAX, 0)]);
        assert_bound(&[(32, 0); 200]);
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut random = Vec::new();
        for _ in 0..48 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let burn = state % (b / 8 + 1);
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let ms = state % 40;
            random.push((burn, ms));
        }
        assert_bound(&random);
    }

    #[test]
    fn an_idle_resident_survives_ten_thousand_wakes() {
        let steps = vec![(64, 0); 10_000];
        let (spent, alive, _) = drive(&steps);
        assert!(alive, "10,000 wakes of 64 fuel spent {spent}");
        assert_eq!(spent, 64 * 10_000);
    }

    #[test]
    fn a_sub_millisecond_gap_keeps_its_fraction() {
        let mut now = Instant::now();
        let mut bucket = FuelBucket::full(100_000, now);
        now += Duration::from_micros(900);
        let lend = bucket.settle(10_000, now).unwrap();
        assert_eq!(lend, 13_600, "0.9 ms must credit refill, not zero");
    }

    #[test]
    fn a_parked_bucket_does_not_lend_twice() {
        let now = Instant::now();
        let mut bucket = FuelBucket::full(V2_BUCKET_CAPACITY, now);
        let first = bucket.settle(V2_BUCKET_CAPACITY / 2, now).unwrap();
        let second = bucket.settle(V2_BUCKET_CAPACITY / 2, now).unwrap();
        assert_eq!(first, V2_BUCKET_CAPACITY / 2);
        assert_eq!(
            second, first,
            "a second read while parked must keep the same loan"
        );
    }

    #[test]
    fn dropped_memory_stays_counted_and_four_memories_share_the_total() {
        let mut memory = GuestMemory::default();
        let page = 64 * 1024;
        for _ in 0..4 {
            assert!(memory.memory_growing(0, page, None).unwrap());
        }
        assert!(!memory.memory_growing(0, V2_GUEST_MEMORY, None).unwrap());
        let mut filled = GuestMemory::default();
        assert!(filled.memory_growing(0, V2_GUEST_MEMORY, None).unwrap());
        assert!(
            !filled.memory_growing(0, page, None).unwrap(),
            "a drop is not returned"
        );
        assert_eq!(memory.memories(), 4);
        assert_eq!(memory.instances(), 16);
    }

    #[test]
    fn a_parked_wake_refills_the_window_and_a_burn_does_not() {
        let mut bucket = FuelBucket::full(10, Instant::now());
        for _ in 0..2_000 {
            bucket.window_ticks = 9;
            bucket.park();
            bucket.wake_from_park();
            assert_eq!(bucket.window_ticks, 0);
            assert!(!bucket.parked);
        }
        bucket.window_ticks = 9;
        bucket.wake_from_park();
        assert_eq!(bucket.window_ticks, 9, "an executing guest keeps its ticks");
    }

    #[test]
    fn an_unburned_arm_after_a_host_wait_is_not_guest_time() {
        let mut bucket = FuelBucket::full(10_000, Instant::now());
        bucket.window_ticks = 9;
        bucket.arm_after_host(10_000);
        assert!(
            bucket.take_host_arm_if_unburned(10_000),
            "no burn since the arm is not a guest tick"
        );
        assert!(bucket.host_arm.is_none());
        assert_eq!(bucket.window_ticks, 9);

        bucket.arm_after_host(10_000);
        assert!(
            !bucket.take_host_arm_if_unburned(9_000),
            "a burn since the arm is guest time"
        );
        assert!(bucket.host_arm.is_none());
    }

    #[test]
    fn a_wait_parks_only_after_a_quiet_tick() {
        let tick = Duration::from_millis(10);
        let start = Instant::now();
        let mut bucket = FuelBucket::full(10, start);
        bucket.window_ticks = 9;
        bucket.begin_sleep_wait(start);
        assert!(!bucket.parked, "starting a sleep is not a park");
        bucket.clear_sleep_wait();
        bucket.wake_from_park();
        assert_eq!(bucket.window_ticks, 9, "a cancelled sleep keeps its ticks");

        bucket.begin_sleep_wait(start);
        bucket.end_sleep_wait(start + Duration::from_millis(1), tick);
        bucket.wake_from_park();
        assert_eq!(bucket.window_ticks, 9, "a short sleep keeps its ticks");

        bucket.begin_sleep_wait(start);
        bucket.note_guest_ran();
        bucket.end_sleep_wait(start + Duration::from_secs(1), tick);
        bucket.wake_from_park();
        assert_eq!(
            bucket.window_ticks, 9,
            "guest code during the sleep keeps its ticks"
        );

        bucket.begin_event_wait(start);
        bucket.end_event_wait(start + Duration::from_millis(1), tick);
        bucket.wake_from_park();
        assert_eq!(bucket.window_ticks, 9, "a short event read keeps its ticks");

        bucket.begin_sleep_wait(start);
        bucket.end_sleep_wait(start + tick + Duration::from_millis(1), tick);
        assert!(bucket.parked);
        bucket.wake_from_park();
        assert_eq!(
            bucket.window_ticks, 0,
            "a quiet sleep longer than a tick refills"
        );

        bucket.window_ticks = 9;
        bucket.begin_event_wait(start);
        bucket.note_guest_ran();
        bucket.end_event_wait(start + tick + Duration::from_millis(1), tick);
        bucket.wake_from_park();
        assert_eq!(
            bucket.window_ticks, 9,
            "guest code during the read keeps its ticks"
        );
        bucket.begin_event_wait(start);
        bucket.end_event_wait(start + tick + Duration::from_millis(1), tick);
        bucket.wake_from_park();
        assert_eq!(
            bucket.window_ticks, 0,
            "a quiet event read longer than a tick refills"
        );
    }
}
