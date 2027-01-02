//! The steps of a work: one call to Home, and what follows from its answer.

mod batch;
mod upload;

use std::time::Duration;

use elastos_capsule_os::v3::words::{check_media_type, MAX_PART, MAX_TEXT};
use elastos_capsule_os::v3::{Ending, FileRef, Home, NewFile, Refused, Target, Why, WindowWidth};
use serde_json::{json, Value};

use crate::app::{handed, plan, App, Right};
use crate::find::{Next, Taken};
use crate::folder::MOST_SHOWN;
use crate::home::{ask, ended, let_go, result, start, FILES};
use crate::names::{self, count, cut, quoted, within};
use crate::object::{
    in_spaces, in_trash, is_photos, is_trash, Can, Item, Look, Object, Place, PlaceKind, Sharing,
};
use crate::window::{Dialog, Shows, Told};
use crate::words::{
    no_room, person_said_no, reason, unknown_operation, wants_a_press, TRASH_IS_EMPTY,
};
use crate::work::{
    Ask, Batch, Deed, Job, Load, Pack, Phase, PhotoNews, Preview, Save, Since, Source, Swap, Then,
    There, Upload, Waits, Work,
};

use batch::{links, links_stayed};
pub use upload::not_kept;

/// How long Library leaves a busy Home alone, and how often it asks again.
/// Together a little more than the minute for which Home counts calls. It rests
/// a second at a time, so it still hears the person.
const REST: Duration = Duration::from_secs(5);
const MOST_TRIES: u8 = 13;
/// How long Library goes on when its first window has closed, and how often it
/// looks. Home waits 20 seconds.
const LAST_WORK_MS: u64 = 15_000;
/// And for a file that took the place of another one and has no name yet.
const LAST_NAME_MS: u64 = 3_000;
const LAST_LOOK: Duration = Duration::from_millis(250);
/// So many of what did not go stand in the line for messages. The rest is one
/// press away.
const NAMED: usize = 3;

/// What a step leads to.
enum Went {
    On,
    /// Home works. Its `ended` brings the next step.
    For(u64),
    Person,
    Done,
}

fn number(answer: &Value, keys: &[&str]) -> u64 {
    keys.iter()
        .filter_map(|key| answer.get(*key).and_then(Value::as_u64))
        .sum()
}

fn text<'a>(answer: &'a Value, key: &str) -> Option<&'a str> {
    answer
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

impl App {
    /// Whether there is something to do without a word of the person.
    pub fn has_work(&self) -> bool {
        let goes = |job: &Job| job.waits == Waits::Rest || self.goes_on(job);
        self.jobs.iter().any(goes) || self.windows.values().any(|window| window.focus.is_some())
    }

    /// Whether the next step of this work can be done now. An upload that waits
    /// for the person asks as soon as nothing stands in front of its window:
    /// one question at a time, and no question is lost.
    fn goes_on(&self, job: &Job) -> bool {
        let window = self.windows.get(&job.window);
        let free = || window.is_none_or(|window| window.dialog.is_none());
        match (job.waits, &job.work) {
            (Waits::No, work) => job.stop || !self.waits_for_name(work),
            (Waits::Person, Work::Upload(upload)) => {
                job.stop || (upload.no_room.is_none() && free())
            }
            _ => false,
        }
    }

    /// A row can still show the old file while it is in Trash. Even when
    /// the upload waits for room, the next call for that row needs its name.
    /// Work with an open file or a task already under way can continue.
    fn waits_for_name(&self, work: &Work) -> bool {
        self.jobs.iter().any(|job| {
            let Work::Upload(upload) = &job.work else {
                return false;
            };
            if !matches!(upload.swap, Swap::Alone(..)) {
                return false;
            }
            let (name, old) = &upload.plan[upload.at];
            let missing = |id: &str| {
                old.as_ref().is_some_and(|item| item.id == id)
                    || (names::parent(id) == upload.to && names::last_part(id) == name)
            };
            match work {
                Work::Preview(preview) => preview.file.is_none() && missing(&preview.object.id),
                Work::Save(Save {
                    from: Source::Library(item),
                    file: None,
                    ..
                }) => missing(&item.id),
                Work::Pack(pack) if pack.task.is_none() => {
                    pack.items.iter().any(|item| missing(&item.id))
                }
                Work::Batch(batch) if batch.task.is_none() => batch
                    .items
                    .iter()
                    .skip(batch.at)
                    .any(|item| missing(&item.id)),
                Work::Ask(ask) => text(&ask.params, "id").is_some_and(missing),
                Work::Whole(whole) => whole.ids.get(whole.at).is_some_and(|id| missing(id)),
                _ => false,
            }
        })
    }

    /// Do one step, or rest for a moment when Home has no time.
    pub async fn go_on(&mut self, home: &impl Home) {
        for (number, window) in &mut self.windows {
            match &mut window.focus {
                // The field is on the screen only after the next drawing.
                Some((_, drawn)) if !*drawn => {
                    *drawn = true;
                    return;
                }
                Some((id, _)) => {
                    let _ = home.focus(*number, id).await;
                    window.focus = None;
                    return;
                }
                None => {}
            }
        }
        if self.step(home, |_| true).await {
            return;
        }
        self.rest(home, Duration::from_secs(1)).await;
    }

    async fn rest(&mut self, home: &impl Home, time: Duration) {
        home.sleep(time.as_millis() as u64).await;
        self.rested += time;
        if self.rested >= REST {
            self.rested = Duration::ZERO;
            for job in self.jobs.iter_mut().filter(|job| job.waits == Waits::Rest) {
                job.waits = Waits::No;
            }
        }
    }

    /// The first window has closed, and Home ends Library as soon as it asks for
    /// more. What changes files gets to its end before that, as far as the time
    /// goes, so no file stays halfway. A download needs the window.
    pub async fn finish(&mut self, home: &impl Home) {
        let until = home.now() + LAST_WORK_MS;
        loop {
            let goes_on = match home.now() {
                now if now < until => Work::changes_files,
                // The old file is in Trash, so the name is free: nothing new
                // begins, and the new file still takes it.
                now if now < until + LAST_NAME_MS => Work::lacks_its_name,
                _ => return,
            };
            // The news of these tasks come with the events, so Library looks.
            for job in &mut self.jobs {
                if let (Waits::For(task), true) = (job.waits, goes_on(&job.work)) {
                    job.ended = ended(home, task).await;
                    if job.ended.is_some() {
                        job.waits = Waits::No;
                    }
                }
            }
            if self.step(home, goes_on).await {
                continue;
            }
            let goes = |job: &Job| matches!(job.waits, Waits::For(_) | Waits::Rest);
            let mut jobs = self.jobs.iter();
            if !jobs.any(|job| goes(job) && goes_on(&job.work)) {
                return;
            }
            self.rest(home, LAST_LOOK).await;
            if home.now() >= until {
                // The usual pause is longer than what is left.
                let mut jobs = self.jobs.iter_mut();
                let paused = jobs.find(|job| job.waits == Waits::Rest && job.work.lacks_its_name());
                if let Some(job) = paused {
                    job.waits = Waits::No;
                }
            }
        }
    }

    /// Do the next step of the work that comes first. Says whether there was one.
    async fn step(&mut self, home: &impl Home, wanted: impl Fn(&Work) -> bool) -> bool {
        let ready = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| wanted(&job.work) && self.goes_on(job));
        let Some((at, _)) = ready.min_by_key(|(_, job)| job.work.rank()) else {
            return false;
        };
        let mut job = self.jobs.remove(at);
        let went = self.step_of(home, &mut job).await;
        job.waits = match went {
            Ok(Went::Done) => return true,
            Ok(Went::On) => {
                job.tries = 0;
                Waits::No
            }
            // Only its end says whether Home had the time for it.
            Ok(Went::For(task)) => Waits::For(task),
            Ok(Went::Person) => Waits::Person,
            Err(refused) => {
                let later = refused.why == Why::Unavailable && job.work.patient() && !job.stop;
                if !later || job.tries == MOST_TRIES {
                    // What has begun to come out of Home does not stay there half.
                    if let Work::Save(Save {
                        number: Some(save), ..
                    }) = &job.work
                    {
                        let _ = home.cancel_save(*save).await;
                    }
                    self.failed(job, &refused);
                    return true;
                }
                job.tries += 1;
                Waits::Rest
            }
        };
        self.jobs.push(job);
        true
    }

    async fn step_of(&mut self, home: &impl Home, job: &mut Job) -> Result<Went, Refused> {
        let Job {
            window: number,
            work,
            ended,
            stop,
            since,
            ..
        } = job;
        let (number, since) = (*number, *since);
        let late = self.is_late(number, since);
        match work {
            Work::Right => {
                self.ask_for_the_right(home).await;
                Ok(Went::Done)
            }
            Work::Places(places, asked) => self.places_step(home, places, asked).await,
            Work::Load(load) => self.load_step(home, number, load).await,
            Work::Ask(asked) => self.ask_step(home, (job.id, since), number, asked).await,
            Work::Batch(batch) => {
                self.batch_step(home, number, batch, ended.take(), *stop, since)
                    .await
            }
            Work::Upload(upload) => {
                let job = (job.id, since);
                self.upload_step(home, job, number, upload, ended.take(), *stop)
                    .await
            }
            Work::Pack(pack) => {
                self.pack_step(home, number, pack, ended.take(), *stop)
                    .await
            }
            Work::Save(save) => {
                self.save_step(home, number, save, ended.take(), *stop)
                    .await
            }
            Work::Preview(preview) if *stop || (late && preview.file.is_none()) => Ok(Went::Done),
            Work::Preview(preview) => self.preview_step(home, number, preview, since).await,
            Work::OpenWindow(window) => {
                let title = "Library".to_string();
                let opened = home.open_window(&title, WindowWidth::Medium).await?;
                self.windows.insert(opened, std::mem::take(window));
                if matches!(self.right, Right::Given { .. }) && self.places_version > 0 {
                    self.first_look(opened);
                }
                Ok(Went::Done)
            }
            Work::CopyLink { press, link } => {
                home.copy(*press, link).await?;
                // Home says when the clipboard has it, or asks for one press more.
                self.hush(number);
                Ok(Went::Done)
            }
            Work::Changes => self.changes_step(home).await,
            Work::PhotoNews(news) => self.news_step(home, number, news, ended.take()).await,
            Work::Find(find) => Ok(
                match self.find_step(home, number, find, ended.take()).await? {
                    Next::For(task) => Went::For(task),
                    Next::Again => Went::On,
                    Next::Done => Went::Done,
                },
            ),
            Work::Whole(whole) => Ok(match self.whole_step(home, number, whole, late).await? {
                true => Went::Done,
                false => Went::On,
            }),
        }
    }

    // -- photos ------------------------------------------------------------

    /// Photos come newest first, for one order that Home has a number for. It
    /// is asked first how many there are and whether it is still looking.
    async fn photos_step(
        &mut self,
        home: &impl Home,
        number: u32,
        load: &mut Load,
    ) -> Result<Went, Refused> {
        let Some((at, made)) = load.order else {
            let answer = ask(home, "photo-months", json!({})).await?;
            load.order = Some((
                self::number(&answer, &["at"]),
                self::number(&answer, &["made"]),
            ));
            self.draws_heic = answer.get("heic") == Some(&Value::Bool(true));
            if let Some(window) = self.windows.get_mut(&number) {
                window.looking = answer.get("looked") != Some(&Value::Bool(true));
                window.months = months(&answer);
            }
            return Ok(Went::On);
        };
        let params = json!({"at": at, "from": load.from, "max": Load::PART});
        let answer = match ask(home, "photos", params).await {
            // They are in another order by now.
            Err(refused) if refused.why == Why::Conflict => {
                *load = Load::of(&load.folder, true);
                return Ok(Went::On);
            }
            answer => answer?,
        };
        let sent = answer.get("photos").and_then(Value::as_array);
        let sent = sent.map_or(&[][..], Vec::as_slice);
        load.found.extend(sent.iter().filter_map(Object::photo));
        load.from += sent.len();
        let total = self::number(&answer, &["total"]) as usize;
        let mut last = sent.is_empty() || load.from >= total.min(MOST_SHOWN);
        let Some(window) = self
            .windows
            .get_mut(&number)
            .filter(|window| window.photos())
        else {
            return Ok(Went::Done);
        };
        if load.renews && !last {
            let waits = |object: &Object| object.more().waits;
            // Home makes the pictures first that it was asked for last, and has
            // news again while some of this part wait. So the next part comes
            // when this one is whole, from its first photo without a picture.
            let mut after = window.folder.all().iter().skip(load.from);
            match after.position(waits) {
                Some(more) if !load.found.iter().any(waits) => load.from += more,
                _ => last = true,
            }
        }
        if !last {
            if !load.quiet {
                window.loading = Some((load.from, total));
            }
            return Ok(Went::On);
        }
        let found = std::mem::take(&mut load.found);
        if load.renews {
            if window.folder.renew(found) {
                window.arrange();
            }
        } else if !window.folder.same(&found) || !load.quiet {
            let chosen = std::mem::take(&mut window.chosen);
            window.folder.clear();
            window.folder.add(found);
            window.chosen = chosen;
            window.arrange();
        }
        window.loading = None;
        window.trouble = None;
        window.more_than_shown = (total > MOST_SHOWN).then_some(total);
        window.let_go_of_missing();
        let stale = std::mem::take(&mut window.stale);
        self.do_after(number);
        let waits = |job: &Job| job.window == number && matches!(job.work, Work::PhotoNews(_));
        if stale {
            self.read_again(number);
        } else if !self.jobs.iter().any(waits) {
            let news = PhotoNews {
                at,
                made,
                task: None,
            };
            self.work(number, Work::PhotoNews(news));
        }
        Ok(Went::Done)
    }

    /// Home answers when it found photos or made pictures, or after 25 seconds
    /// without news. Nobody waits for that in a window that nobody looks at.
    async fn news_step(
        &mut self,
        home: &impl Home,
        number: u32,
        news: &mut PhotoNews,
        ended: Option<Ending>,
    ) -> Result<Went, Refused> {
        let window = self.windows.get_mut(&number);
        let Some(window) = window.filter(|window| window.photos()) else {
            let_go(home, news.task.take(), ended).await;
            return Ok(Went::Done);
        };
        let Some(task) = news.task.take() else {
            if !window.looked_at {
                window.stale = true;
                return Ok(Went::Done);
            }
            let params = json!({"at": news.at, "made": news.made});
            let task = start(home, "photo-months", params).await?;
            news.task = Some(task);
            return Ok(Went::For(task));
        };
        match ended {
            Some(Ending::Done(_)) => {}
            Some(Ending::Failed(refused)) => return Err(refused),
            Some(Ending::Cancelled) | None => return Ok(Went::Done),
        }
        let answer = result(home, task).await?;
        let now = (
            self::number(&answer, &["at"]),
            self::number(&answer, &["made"]),
        );
        window.looking = answer.get("looked") != Some(&Value::Bool(true));
        window.months = months(&answer);
        self.draws_heic = answer.get("heic") == Some(&Value::Bool(true));
        if now == (news.at, news.made) {
            return Ok(Went::On);
        }
        // The same photos with more pictures: only where some were missing.
        let missing = |object: &Object| object.more().waits;
        let missing = window.folder.all().iter().position(missing);
        let load = match missing.filter(|_| now.0 == news.at) {
            Some(from) => Load::renewed(&window.here, from),
            None => Load::of(&window.here, true),
        };
        self.work(number, Work::Load(load));
        Ok(Went::Done)
    }

    /// Two rights, one after the other: to look, and then to change.
    async fn ask_for_the_right(&mut self, home: &impl Home) {
        self.rights.clear();
        let looks = home
            .allow(FILES, "read", "Show your folders and files.")
            .await;
        match looks {
            Ok(right) => self.rights.push(right.id),
            Err(refused) => {
                self.right = Right::Refused(match refused.why {
                    Why::Denied => "Library may not look at your files.".into(),
                    _ => reason(&refused),
                });
                return;
            }
        }
        let because =
            "Move, rename, delete and share your files when you say so, and keep new ones.";
        let changes = home.allow(FILES, "write", because).await;
        self.right = Right::Given {
            change: changes.is_ok(),
        };
        self.rights.extend(changes.ok().map(|right| right.id));
        self.look_at_places();
    }

    async fn places_step(
        &mut self,
        home: &impl Home,
        places: &mut Vec<Place>,
        asked: &mut bool,
    ) -> Result<Went, Refused> {
        if !*asked {
            let answer = ask(home, "places", json!({})).await?;
            let all = answer.get("places").and_then(Value::as_array);
            *places = all.into_iter().flatten().filter_map(Place::read).collect();
            *asked = true;
            return Ok(Went::On);
        }
        let unknown = |place: &&mut Place| {
            matches!(place.kind, PlaceKind::Public | PlaceKind::Trash) && place.empty.is_none()
        };
        if let Some(place) = places.iter_mut().find(unknown) {
            place.empty = match ask(home, "list", json!({"id": place.id, "max": 1})).await {
                Ok(answer) => Some(number(&answer, &["total"]) == 0),
                Err(refused) if refused.why == Why::Unavailable => return Err(refused),
                // What was known stays, and what never was is not shown as full.
                Err(_) => {
                    let mut known = self.places.iter();
                    let known = known.find(|known| known.id == place.id);
                    Some(known.and_then(|known| known.empty).unwrap_or(true))
                }
            };
            return Ok(Went::On);
        }
        self.set_places(std::mem::take(places));
        Ok(Went::Done)
    }

    async fn load_step(
        &mut self,
        home: &impl Home,
        number: u32,
        load: &mut Load,
    ) -> Result<Went, Refused> {
        let Some(window) = self
            .windows
            .get_mut(&number)
            .filter(|window| window.here == load.folder)
        else {
            return Ok(Went::Done);
        };
        if is_photos(&load.folder) {
            return self.photos_step(home, number, load).await;
        }
        // A Space may be only for reading. Its folder says so.
        if in_spaces(&load.folder) && window.own.is_none() && !load.looked {
            load.looked = true;
            let answer = ask(home, "look", json!({"id": load.folder})).await;
            window.own = answer
                .ok()
                .as_ref()
                .and_then(|answer| Object::read(answer.get("object")?));
            return Ok(Went::On);
        }
        let params = json!({"id": load.folder, "from": load.from, "max": load.part});
        let answer = match ask(home, "list", params).await {
            // The names in this folder are long, so fewer of them fit an answer.
            Err(refused) if refused.why == Why::Invalid && load.part > 20 => {
                load.part /= 2;
                return Ok(Went::On);
            }
            answer => answer?,
        };
        let sent = answer
            .get("objects")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let total = answer
            .get("total")
            .and_then(Value::as_u64)
            .map_or(load.from + sent.len(), |total| total as usize);
        let mut objects: Vec<_> = sent.iter().filter_map(Object::read).collect();
        load.from += sent.len();
        if answer.get("unsure").is_some() {
            load.unsure = true;
            for object in &mut objects {
                object.unsure(window.folder.known_as(&object.id.clone()));
            }
        }
        let last = sent.is_empty() || load.from >= total || load.from >= MOST_SHOWN;
        if load.quiet {
            load.found.extend(objects);
            if !last {
                return Ok(Went::On);
            }
            let mut found = std::mem::take(&mut load.found);
            found.truncate(MOST_SHOWN);
            if !window.folder.same(&found) {
                let chosen = window.chosen.clone();
                window.folder.clear();
                window.folder.add(found);
                window.chosen = chosen;
                window.arrange();
            }
        } else {
            window.folder.add(objects);
            // Not after every part: a folder of 100,000 has 200 of them.
            if last || window.folder.known() >= load.next {
                window.arrange();
                load.next = window.folder.known() * 2;
            }
            window.loading = (!last).then(|| (window.folder.known(), total));
            if !last {
                return Ok(Went::On);
            }
        }
        window.trouble = None;
        window.listed = true;
        window.unsure = load.unsure;
        window.let_go_of_missing();
        window.more_than_shown = (total > MOST_SHOWN).then_some(total);
        let stale = std::mem::take(&mut window.stale);
        self.keep(number);
        self.do_after(number);
        if stale {
            self.read_again(number);
        }
        // Something changed while words stand in the search field, or the
        // window began with them.
        self.look_everywhere(number, true);
        Ok(Went::Done)
    }

    async fn ask_step(
        &mut self,
        home: &impl Home,
        (job, since): (u32, Since),
        number: u32,
        asked: &mut Ask,
    ) -> Result<Went, Refused> {
        let answer = ask(home, asked.operation, asked.params.clone()).await?;
        // Something else was asked for meanwhile. That stands there now.
        let late = self.is_late(number, since);
        if let Then::Draws(photo) = &asked.then {
            self.draws_heic = answer.get("heic") == Some(&Value::Bool(true));
            if !late {
                self.show_or_offer(number, (**photo).clone());
            }
            return Ok(Went::Done);
        }
        let Some(window) = self.windows.get_mut(&number) else {
            return Ok(Went::Done);
        };
        let id = asked.params.get("id").and_then(Value::as_str);
        let known = id.and_then(|id| window.folder.known_as(id));
        let object = Object::looked_at(&answer, known);
        match &asked.then {
            Then::Made(name) | Then::Written(name) => {
                let written = matches!(asked.then, Then::Written(_));
                window.name_answered(job);
                let hint = match written {
                    true => " Home cannot write in it yet: download it, edit it on your computer and add it again.",
                    false => "",
                };
                window.say(format!(
                    "Made {}.{hint}",
                    quoted(object.as_ref().map_or(name, |object| &object.name))
                ));
                window.show_later(object.map(|object| object.id.into()), since);
                self.after_change(false);
            }
            Then::Renamed(from, to) => {
                window.name_answered(job);
                let links = links_stayed(links(&answer));
                window.say(format!(
                    "Renamed {} to {}.{links}",
                    quoted(from),
                    quoted(to)
                ));
                window.show_later(object.map(|object| object.id.into()), since);
                self.after_change(false);
            }
            Then::Properties
            | Then::Status(_)
            | Then::Archive(_)
            | Then::Creator(_)
            | Then::Opened(_)
                if late => {}
            Then::Properties => match object {
                Some(object) => window.put_front(Dialog::Properties {
                    object: Box::new(object),
                    details: false,
                }),
                None => window.complain("Home does not know more about this item."),
            },
            Then::Status(name) => {
                let lines = answer
                    .get("lines")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten();
                let lines = lines.filter_map(|line| {
                    let at_ms = line.get("at").and_then(Value::as_u64).unwrap_or(0);
                    let value = text(line, "value").unwrap_or_default();
                    (at_ms > 0 || !value.is_empty()).then_some(Told {
                        label: text(line, "label")?.into(),
                        value: value.into(),
                        at_ms,
                    })
                });
                let (name, lines) = (name.clone(), lines.take(64).collect());
                window.put_front(Dialog::Status { name, lines });
            }
            Then::Turned => {
                let turned = answer.get("photo").and_then(Object::photo);
                if let Some(turned) = turned {
                    // It stands in front still, unless the person looks at another.
                    if let Some(Dialog::Preview { object, .. }) = &mut window.dialog {
                        if object.id == turned.id {
                            **object = turned.clone();
                        }
                    }
                    if window.folder.renew(vec![turned]) {
                        window.arrange();
                    }
                }
            }
            Then::Archive(_) => window.hush(),
            Then::Creator(name) => window.say(format!(
                "Go on in Creator: protect {} there and list it.",
                quoted(name)
            )),
            Then::Opened(_) | Then::Draws(_) => window.hush(),
        }
        Ok(Went::Done)
    }

    // -- files out ---------------------------------------------------------

    async fn pack_step(
        &mut self,
        home: &impl Home,
        number: u32,
        pack: &mut Pack,
        ended: Option<Ending>,
        stop: bool,
    ) -> Result<Went, Refused> {
        if let Some(task) = pack.task {
            let Some(ended) = ended else {
                let _ = home.cancel_task(task).await;
                return Ok(Went::For(task));
            };
            pack.task = None;
            match ended {
                Ending::Done(_) => {
                    let answer = result(home, task).await?;
                    let nothing =
                        || Refused::new(Why::Internal, "Home did not give the packed file");
                    let mut save = match pack.beside {
                        true => {
                            let object = answer
                                .get("object")
                                .and_then(Object::read)
                                .ok_or_else(nothing)?;
                            self.after_change(false);
                            Save::of(Source::Library(object.item()), None, pack.press)
                        }
                        false => {
                            let file = handed(home, &answer).await?.ok_or_else(nothing)?;
                            Save::of(Source::Given, Some(file), pack.press)
                        }
                    };
                    if pack.beside {
                        save.note = " It also stays in this folder.".into();
                    }
                    self.work(number, Work::Save(save));
                    return Ok(Went::Done);
                }
                Ending::Cancelled => {
                    self.say(number, "Stopped. Nothing was downloaded.");
                    return Ok(Went::Done);
                }
                Ending::Failed(refused) => self.pack_refused(pack, refused)?,
            }
            return Ok(Went::On);
        }
        if stop {
            self.say(number, "Stopped. Nothing was downloaded.");
            return Ok(Went::Done);
        }
        pack.beside |= self.lacks.contains("pack");
        if pack.beside && !self.may_change() {
            return Err(Refused::new(
                Why::Denied,
                "Library may not make a ZIP in this folder",
            ));
        }
        let ids: Vec<&str> = pack.items.iter().map(|item| item.id.as_str()).collect();
        let started = match (pack.beside, pack.zip) {
            (true, _) => start(home, "compress", json!({"ids": ids})).await,
            (_, true) => start(home, "pack", json!({"ids": ids, "as": "zip"})).await,
            (_, false) => start(home, "pack", json!({"ids": ids, "as": "tar.gz"})).await,
        };
        match started {
            Ok(task) => {
                pack.task = Some(task);
                Ok(Went::For(task))
            }
            Err(refused) => {
                self.pack_refused(pack, refused)?;
                Ok(Went::On)
            }
        }
    }

    /// A Home that cannot pack for a download makes a ZIP in the folder.
    fn pack_refused(&mut self, pack: &mut Pack, refused: Refused) -> Result<(), Refused> {
        if pack.beside || !unknown_operation(&refused) {
            return Err(refused);
        }
        self.lacks.insert("pack");
        pack.beside = true;
        Ok(())
    }

    async fn save_step(
        &mut self,
        home: &impl Home,
        number: u32,
        save: &mut Save,
        ended: Option<Ending>,
        stop: bool,
    ) -> Result<Went, Refused> {
        let name = quoted(save.name());
        match ended {
            Some(Ending::Done(_)) => {
                let done = if save.to_device { "Downloaded" } else { "Kept" };
                self.say(number, format!("{done} {name}.{}", save.note));
                if !save.to_device {
                    self.after_change(false);
                }
                return Ok(Went::Done);
            }
            Some(Ending::Cancelled) => {
                self.say(number, format!("Stopped. {name} was not saved."));
                return Ok(Went::Done);
            }
            Some(Ending::Failed(refused)) => {
                // Another try is another save, with another press.
                (save.number, save.at) = (None, 0);
                return Err(refused);
            }
            None => {}
        }
        if stop {
            if let Some(save) = save.number {
                let _ = home.cancel_save(save).await;
            }
            self.say(number, format!("Stopped. {name} was not saved."));
            return Ok(Went::Done);
        }
        // Home opens a file once the person has pressed: it holds only a few.
        if save.file.is_none() && save.press.is_none() {
            return Ok(Went::Person);
        }
        let Some(file) = &save.file else {
            let Source::Library(item) = &save.from else {
                return Err(Refused::new(Why::NotFound, ""));
            };
            let answer = ask(home, "open", json!({"id": item.id})).await?;
            let file = handed(home, &answer).await?.ok_or_else(not_opened)?;
            let name = item.name.clone();
            save.file = Some(FileRef { name, ..file });
            return Ok(Went::On);
        };
        let Some(running) = save.number else {
            if save.press.is_none() {
                return Ok(Went::Person);
            }
            let kind = &file.media_type;
            let known = check_media_type(kind).is_ok();
            let new = NewFile {
                name: file_name(&file.name),
                media_type: if known {
                    kind.clone()
                } else {
                    "application/octet-stream".into()
                },
                size: file.size,
                target: if save.to_device {
                    Target::Device
                } else {
                    Target::Library
                },
            };
            return match home.start_save(save.press.take(), new).await {
                Ok(running) => {
                    save.number = Some(running);
                    Ok(Went::On)
                }
                Err(refused) if wants_a_press(&refused) => Ok(Went::Person),
                // The press is used up, so the person presses once more.
                Err(refused) if refused.why == Why::Unavailable => {
                    let why = reason(&refused);
                    self.complain(number, format!("{name} is not saved yet. {why}"));
                    Ok(Went::Person)
                }
                Err(refused) => Err(refused),
            };
        };
        let (grant, size) = (file.grant.clone(), file.size);
        match copy_part(home, &grant, size, running, &mut save.at).await? {
            true => Ok(Went::For(running)),
            false => Ok(Went::On),
        }
    }

    // -- a look at a file --------------------------------------------------

    async fn preview_step(
        &mut self,
        home: &impl Home,
        number: u32,
        preview: &mut Preview,
        since: Since,
    ) -> Result<Went, Refused> {
        let Some(file) = &preview.file else {
            let answer = ask(home, "open", json!({"id": preview.object.id})).await?;
            let none = || Refused::new(Why::Internal, "Home did not open this file");
            let file = handed(home, &answer).await?.ok_or_else(none)?;
            let picture = preview.object.media_type.starts_with("image/");
            let shows = match picture {
                true => Shows::Picture(file.grant.clone()),
                false => Shows::Text { whole: false },
            };
            let window = self.windows.get_mut(&number);
            let Some(window) = window.filter(|window| window.since == since) else {
                return Ok(Went::Done);
            };
            window.hush();
            window.put_front(Dialog::Preview {
                object: Box::new(preview.object.clone()),
                shows,
            });
            preview.file = Some(file);
            return Ok(if picture { Went::Done } else { Went::On });
        };
        let Some(window) = self.windows.get_mut(&number) else {
            return Ok(Went::Done);
        };
        let dialog = window.dialog.as_mut();
        // The person has closed it, or looks at something else.
        let Some(Dialog::Preview {
            object,
            shows: Shows::Text { whole },
        }) = dialog
        else {
            return Ok(Went::Done);
        };
        if object.id != preview.object.id {
            return Ok(Went::Done);
        }
        let from = preview.bytes.len() as u64;
        let part = match from < file.size.min(Preview::MOST) {
            true => home.read_part(&file.grant, from, MAX_PART as u32).await?,
            false => Vec::new(),
        };
        if !part.is_empty() {
            preview.bytes.extend(part);
            return Ok(Went::On);
        }
        let problem = if from < file.size.min(Preview::MOST) {
            Some((
                "This file did not come whole. Open it again, or download it.",
                "This file did not come whole. Open it again.",
            ))
        } else if from != file.size {
            Some((
                "This file is too large to show here. Download it to see it.",
                "This file is too large to show here.",
            ))
        } else if capsule_kit_guest::text::check_whole(&preview.bytes).is_err() {
            Some((
                "Library cannot show this file as complete text. Download it to open it in another app.",
                "This file could not be read as complete text.",
            ))
        } else {
            None
        };
        if let Some((why, refused)) = problem {
            if object.may(Can::DOWNLOAD) {
                window.dialog = Some(Dialog::Download {
                    object: preview.object.clone(),
                    why,
                });
                return Ok(Went::Done);
            }
            return Err(Refused::invalid(refused));
        }
        let (seen, old) = home.read_text(number, "d-text").await?;
        let text = readable(&preview.bytes);
        home.set_text(number, "d-text", seen, old.len() as u32, &text)
            .await?;
        *whole = true;
        Ok(Went::Done)
    }

    // -- what changed ------------------------------------------------------

    async fn changes_step(&mut self, home: &impl Home) -> Result<Went, Refused> {
        let changed = match self.lacks.contains("changes") {
            true => Value::Bool(true),
            false => match ask(home, "changes", json!({"since": self.changes_seen})).await {
                Ok(mut answer) => {
                    self.changes_seen = answer.get_mut("at").map_or(json!(0), Value::take);
                    answer
                        .get_mut("changed")
                        .map_or(Value::Bool(true), Value::take)
                }
                Err(refused) if refused.why == Why::Unavailable => return Err(refused),
                Err(refused) => {
                    if unknown_operation(&refused) {
                        self.lacks.insert("changes");
                    }
                    Value::Bool(true)
                }
            },
        };
        let Some(ids) = changed.as_array() else {
            if changed.as_bool() != Some(false) {
                self.after_change(true);
            }
            return Ok(Went::Done);
        };
        let id = |change: &Value| change.as_str().or(text(change, "id")).map(str::to_string);
        let ids: Vec<String> = ids.iter().filter_map(id).collect();
        if ids.is_empty() {
            return Ok(Went::Done);
        }
        let touches = |here: &str| {
            ids.iter()
                .any(|id| within(id, here) || within(here, id) || names::parent(id) == here)
        };
        // A search also shows files outside the open folder.
        let searches: Vec<_> = self
            .windows
            .iter()
            .filter(|(_, window)| !window.view.search.trim().is_empty() && !touches(&window.here))
            .map(|(number, _)| *number)
            .collect();
        for number in searches {
            self.look_everywhere(number, true);
        }
        let windows = self
            .windows
            .iter()
            .filter(|(_, window)| window.photos() || touches(&window.here));
        let windows: Vec<u32> = windows.map(|(number, _)| *number).collect();
        self.recent_changed(&ids);
        windows
            .into_iter()
            .for_each(|number| self.read_again(number));
        if ids
            .iter()
            .any(|id| in_trash(id) || is_trash(id) || self.is_public(id))
        {
            self.look_at_places();
        }
        Ok(Went::Done)
    }

    // -- when it did not go ------------------------------------------------

    fn failed(&mut self, job: Job, refused: &Refused) {
        let why = reason(refused);
        let said_no = person_said_no(refused);
        let number = job.window;
        let late = self.is_late(number, job.since);
        match job.work {
            Work::Right | Work::Changes => {}
            // The photos that are there stay. The next change brings the news.
            Work::PhotoNews(_) => {}
            Work::Find(_) => self.find_failed(number, refused),
            Work::Whole(whole) => {
                let waits = |then: &Taken| !late || !then.only_opens();
                if whole.then.is_some_and(|then| waits(&then)) {
                    self.complain(number, why);
                }
            }
            Work::Load(load) if is_photos(&load.folder) && unknown_operation(refused) => {
                self.lacks.insert("photos");
                self.places.retain(|place| place.kind != PlaceKind::Photos);
                self.places_version += 1;
                if let Some(window) = self.windows.get_mut(&number) {
                    window.loading = None;
                    window.trouble = Some("This Home cannot show photos by time yet.".into());
                }
            }
            Work::Places(..) => {
                if self.places.is_empty() {
                    for window in self.windows.values_mut() {
                        window.trouble = Some(why.clone());
                    }
                }
            }
            Work::Load(load) => {
                let Some(window) = self.windows.get_mut(&number) else {
                    return;
                };
                window.loading = None;
                window.after = None;
                let gone = refused.why == Why::NotFound;
                if !load.quiet || gone {
                    window.folder.clear();
                    window.chosen.clear();
                    window.trouble = Some(if gone {
                        "This folder is no longer there.".into()
                    } else {
                        why
                    });
                } else {
                    window.complain(why);
                }
            }
            Work::Ask(ask)
                if late
                    && !matches!(
                        ask.then,
                        Then::Made(_) | Then::Written(_) | Then::Renamed(..) | Then::Turned
                    ) => {}
            Work::Preview(preview) if late && preview.file.is_none() => {}
            Work::Ask(ask) => self.ask_failed(number, job.id, ask, refused, why),
            Work::Batch(mut batch) => {
                batch.tally.refused.push((String::new(), why));
                self.batch_done(number, &mut batch, job.since);
            }
            Work::Upload(mut upload) => {
                let all = upload.files.len();
                let name = upload
                    .plan
                    .get(upload.at)
                    .map_or(String::new(), |(name, _)| name.clone());
                let why = why + &upload.whereabouts();
                upload.ended.push(why.clone());
                upload.refused.push((
                    if name.is_empty() {
                        upload.files[0].name.clone()
                    } else {
                        name
                    },
                    why,
                ));
                self.upload_done((number, job.id, job.since), &mut upload, all > 1);
            }
            Work::Pack(_) => self.complain(number, format!("This could not be downloaded. {why}")),
            Work::Save(save) => {
                let name = quoted(save.name());
                let done = if save.to_device { "downloaded" } else { "kept" };
                match said_no {
                    true => self.say(number, format!("{name} was not {done}.")),
                    false => self.complain(number, format!("{name} could not be {done}. {why}")),
                }
            }
            Work::Preview(preview) => {
                if let Some(window) = self.windows.get_mut(&number) {
                    if matches!(
                        &window.dialog,
                        Some(Dialog::Preview { object, .. }) if object.id == preview.object.id
                    ) {
                        window.dialog = None;
                    }
                    window.complain(format!(
                        "{} could not be shown. {why}",
                        quoted(&preview.object.name)
                    ));
                }
            }
            Work::CopyLink { .. } if wants_a_press(refused) => {
                self.complain(number, "Press Copy link once more.")
            }
            Work::OpenWindow(_) | Work::CopyLink { .. } => self.complain(number, why),
        }
    }

    fn ask_failed(&mut self, number: u32, job: u32, ask: Ask, refused: &Refused, why: String) {
        let missing = unknown_operation(refused);
        if missing {
            self.lacks.insert(ask.operation);
        }
        let why = if missing {
            "This Home cannot do that yet.".into()
        } else {
            why
        };
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        match ask.then {
            Then::Made(_) | Then::Written(_) | Then::Renamed(..) => {
                let taken = refused.why == Why::Conflict
                    && matches!(ask.then, Then::Made(_) | Then::Written(_));
                let why = if taken {
                    "Something with this name is there already.".into()
                } else {
                    why
                };
                match &mut window.dialog {
                    Some(Dialog::Name { problem, busy, .. }) if *busy == Some(job) => {
                        *problem = why;
                        *busy = None;
                    }
                    _ => window.complain(why),
                }
            }
            // Library shows what it can itself. Only when Home has no app for the
            // file does it say so; every other reason is told as it is.
            Then::Opened(object) => match object.filter(|it| shows_itself(it, refused)) {
                Some(object) => self.show_here(number, *object),
                None if wants_a_press(refused) => window.complain("Open it once more."),
                None => window.complain(why),
            },
            Then::Draws(photo) if missing => self.show_or_offer(number, *photo),
            Then::Draws(photo) => {
                window.complain(format!("{} could not be shown. {why}", quoted(&photo.name)))
            }
            Then::Archive(id) => {
                self.ask(number, "look", json!({"id": id}), Then::Properties);
            }
            Then::Creator(name) => {
                window.complain(format!("Creator did not open for {}. {why}", quoted(&name)))
            }
            Then::Turned | Then::Properties | Then::Status(_) => window.complain(why),
        }
    }
}

/// Whether Library shows this file, or offers its download, after Home did not
/// open it.
fn shows_itself(object: &Object, refused: &Refused) -> bool {
    match refused.why {
        Why::Denied => false,
        Why::NotFound => !refused.said.contains("no longer"),
        _ => matches!(object.look(), Look::Picture | Look::Text),
    }
}

/// The months of all photos, the newest first, each with the place of its first
/// photo: Home says how many every month has.
fn months(answer: &Value) -> Vec<(String, usize)> {
    let mut from = 0;
    let months = answer.get("months").and_then(Value::as_array);
    let months = months.into_iter().flatten().filter_map(|month| {
        let name = names::month(month.get(0)?.as_str()?)?;
        let first = from;
        from += month.get(1)?.as_u64()? as usize;
        Some((name, first))
    });
    months.collect()
}

fn not_opened() -> Refused {
    Refused::new(Why::Internal, "Home did not open this file")
}

/// One part from a file into a save. Says whether it was the last one. A file
/// without a byte is whole as soon as its save has begun.
async fn copy_part(
    home: &impl Home,
    file: &str,
    size: u64,
    save: u64,
    at: &mut u64,
) -> Result<bool, Refused> {
    if *at < size {
        let mut part = home.read_part(file, *at, MAX_PART as u32).await?;
        part.truncate((size - *at) as usize);
        if part.is_empty() {
            return Err(Refused::new(Why::Conflict, "the file changed"));
        }
        let long = part.len() as u64;
        home.put_part(save, *at, part).await?;
        *at += long;
    }
    Ok(*at == size)
}

/// A name that every device takes.
fn file_name(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|letter| {
            if letter.is_control() || "/\\".contains(letter) {
                '_'
            } else {
                letter
            }
        })
        .collect();
    match plain.trim() {
        "" | "." | ".." => "file".into(),
        _ => cut(&plain, 255),
    }
}

/// The text of a file, as a person reads it.
fn readable(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut text: String = text
        .chars()
        .map(|letter| {
            if (letter as u32) < 0x20 && !"\n\t".contains(letter) {
                '\u{fffd}'
            } else {
                letter
            }
        })
        .collect();
    if text.len() > MAX_TEXT {
        text = cut(&text, MAX_TEXT);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_shown_without_its_control_characters_and_never_too_long() {
        assert_eq!(
            readable(b"\xef\xbb\xbfone\r\ntwo\rthree\x07"),
            "one\ntwo\nthree\u{fffd}"
        );
        assert_eq!(readable(b"\xff"), "\u{fffd}");
        assert!(readable(&[0xff; 600_000]).len() <= MAX_TEXT);
    }

    #[test]
    fn a_file_name_fits_every_device() {
        assert_eq!(file_name("a/b\\c\n.txt"), "a_b_c_.txt");
        assert_eq!(file_name(".."), "file");
        assert!(file_name(&"é".repeat(300)).len() <= 255);
    }
}
