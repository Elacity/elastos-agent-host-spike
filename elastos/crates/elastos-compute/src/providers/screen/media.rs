//! The moving pictures and the sound of a surface. Pictures reach the page in
//! order and none is lost on the way: an app that is faster than the page
//! waits, and one that nobody watches is told so.

use std::collections::{HashMap, HashSet, VecDeque};

use super::*;

type Name = (u32, String);

/// Pictures that wait for the page. Two keep it busy while the app makes the
/// next one, and do not add a delay that a person feels.
const WAITING: usize = 2;
/// An app that shows pictures to nobody goes on this slowly.
const UNWATCHED: Duration = Duration::from_secs(1);
/// A surface moves while pictures come at least this often.
const STILL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Surfaces {
    all: Mutex<Moving>,
    /// Something came for a page, or left room for an app.
    changed: Notify,
}

#[derive(Default)]
struct Moving {
    surfaces: HashMap<Name, SurfaceNow>,
    /// The bytes of the second that began then.
    second: Option<(Instant, usize)>,
}

#[derive(Default)]
struct SurfaceNow {
    waiting: VecDeque<Vec<u8>>,
    pictures: usize,
    /// When the next picture may come.
    next: Option<Instant>,
    last: Option<Instant>,
    /// A page did not get everything, so a part of a picture means nothing.
    needs_whole: bool,
    sound_until: Option<Instant>,
}

const PICTURE: u8 = 1;
const SOUND: u8 = 2;

/// One picture for the page: its kind, its place, its data.
fn packed_picture(pixels: Pixels, area: Area, data: &[u8]) -> Vec<u8> {
    let mut packed = Vec::with_capacity(12 + data.len());
    packed.push(PICTURE);
    packed.push(match pixels {
        Pixels::Rgba8 => 0,
        Pixels::Rgb565 => 1,
        Pixels::Jpeg => 2,
        Pixels::Webp => 3,
        Pixels::Png => 4,
    });
    for side in [area.x, area.y, area.width, area.height] {
        packed.extend((side as u16).to_be_bytes());
    }
    packed.extend_from_slice(data);
    packed
}

fn packed_sound(rate: u32, channels: u8, samples: &[u8]) -> Vec<u8> {
    let mut packed = Vec::with_capacity(6 + samples.len());
    packed.push(SOUND);
    packed.push(channels);
    packed.extend(rate.to_be_bytes());
    packed.extend_from_slice(samples);
    packed
}

impl Moving {
    /// Counts these bytes, or says when there is room for them.
    fn budget(&mut self, bytes: usize) -> Result<(), Instant> {
        let now = Instant::now();
        let second = Duration::from_secs(1);
        let (from, used) = match self.second {
            Some((from, used)) if now < from + second => (from, used),
            _ => (now, 0),
        };
        if used > 0 && used + bytes > MAX_FRAME_BYTES_PER_SECOND {
            return Err(from + second);
        }
        self.second = Some((from, used + bytes));
        Ok(())
    }
}

impl Surfaces {
    fn all(&self) -> MutexGuard<'_, Moving> {
        self.all.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Forgets surfaces that left the screen.
    pub fn keep(&self, shown: &HashSet<Name>) {
        self.all().surfaces.retain(|name, _| shown.contains(name));
        self.changed.notify_waiters();
    }

    pub fn close(&self) {
        self.keep(&HashSet::new());
    }

    pub fn moves(&self) -> bool {
        let all = self.all();
        let mut last = all.surfaces.values().filter_map(|surface| surface.last);
        last.any(|at| at.elapsed() < STILL)
    }

    /// Takes the next picture when it is time for it. `false`: nobody saw it,
    /// and the next one has to be whole.
    pub async fn show(
        &self,
        name: Name,
        surface: &Surface,
        pixels: Pixels,
        area: Area,
        data: Vec<u8>,
        looked_at: bool,
    ) -> Answered<bool> {
        let whole = area.width == surface.width && area.height == surface.height;
        let mut packed = Some(packed_picture(pixels, area, &data));
        drop(data);
        let give_up = Instant::now() + UNWATCHED;
        self.all().surfaces.entry(name.clone()).or_default();
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let wait_until = {
                let mut all = self.all();
                let now = Instant::now();
                if now >= give_up {
                    if let Some(surface) = all.surfaces.get_mut(&name) {
                        surface.waiting.clear();
                        surface.pictures = 0;
                        surface.needs_whole = true;
                        surface.last = None;
                    }
                    return Ok(false);
                }
                let Some(now_there) = all.surfaces.get(&name) else {
                    return Err(Refused::not_found("this surface left the screen"));
                };
                let due = now_there.next.filter(|next| *next > now);
                if looked_at && now_there.needs_whole && !whole {
                    return Ok(false);
                }
                if !looked_at || now_there.pictures >= WAITING {
                    give_up
                } else if let Some(due) = due {
                    due
                } else {
                    let bytes = packed.as_ref().map_or(0, Vec::len);
                    match all.budget(bytes) {
                        Err(room) => room.min(give_up),
                        Ok(()) => {
                            let step = Duration::from_secs(1) / FRAMES_PER_SECOND;
                            let there = all.surfaces.get_mut(&name).expect("a surface");
                            // Keep the beat when a picture comes a little late.
                            let beat = there.next.filter(|next| now < *next + step);
                            there.next = Some(beat.unwrap_or(now) + step);
                            there.last = Some(now);
                            there.needs_whole = false;
                            there.pictures += 1;
                            there.waiting.extend(packed.take());
                            drop(all);
                            self.changed.notify_waiters();
                            return Ok(true);
                        }
                    }
                }
            };
            let _ = tokio::time::timeout_at(wait_until, changed).await;
        }
    }

    pub fn play(&self, name: Name, rate: u32, channels: u8, samples: Vec<u8>) -> Answered<u32> {
        let frames = samples.len() as u64 / (2 * u64::from(channels));
        let length = Duration::from_micros(frames * 1_000_000 / u64::from(rate));
        let mut all = self.all();
        let now = Instant::now();
        let surface = all.surfaces.entry(name).or_default();
        let until = surface.sound_until.filter(|until| *until > now);
        let until = until.unwrap_or(now) + length;
        let waits = (until - now).as_millis() as u32;
        if waits > MAX_WAITING_SOUND_MS {
            return Err(Refused::unavailable(format!(
                "{MAX_WAITING_SOUND_MS} milliseconds of sound already wait"
            )));
        }
        surface.sound_until = Some(until);
        surface
            .waiting
            .push_back(packed_sound(rate, channels, &samples));
        // Without a page nobody takes it; the oldest sound is worth least.
        while surface.waiting.len() > 64 {
            let Some(at) = surface.waiting.iter().position(|it| it[0] == SOUND) else {
                break;
            };
            surface.waiting.remove(at);
        }
        drop(all);
        self.changed.notify_waiters();
        Ok(waits)
    }

    /// The next thing for the page, or `None` when the surface has left the
    /// screen. Waits at most as long as a page looks.
    pub async fn next(&self, name: Name) -> Option<Vec<u8>> {
        let until = Instant::now() + LONGEST_LOOK;
        self.all().surfaces.entry(name.clone()).or_default();
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut all = self.all();
                let surface = all.surfaces.get_mut(&name)?;
                if let Some(next) = surface.waiting.pop_front() {
                    if next[0] == PICTURE {
                        surface.pictures -= 1;
                        self.changed.notify_waiters();
                    }
                    return Some(next);
                }
            }
            if tokio::time::timeout_at(until, changed).await.is_err() {
                return Some(Vec::new());
            }
        }
    }

    /// A page begins to watch: what it missed cannot be put together again.
    pub fn begin(&self, name: &Name) {
        if let Some(surface) = self.all().surfaces.get_mut(name) {
            surface.waiting.clear();
            surface.pictures = 0;
            surface.needs_whole = true;
        }
        self.changed.notify_waiters();
    }
}
