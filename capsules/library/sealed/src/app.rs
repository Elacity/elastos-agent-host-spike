//! Library itself: its windows, and what follows from everything that a person
//! does. Nothing here waits for Home. What needs Home becomes a [`Job`].

mod deeds;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use elastos_capsule_os::v3::words::{Event, MAX_FILE_PICTURE};
use elastos_capsule_os::v3::{
    text_in, Dropped, Ending, FileRef, FormValue, Happening, Home, Refused,
};
use serde_json::{json, Value};

use crate::find::Found;
use crate::folder::{fingerprint, row_key, row_named, SortBy};
use crate::names::{self, count, quoted, within};
use crate::object::{
    in_spaces, in_trash, is_photos, is_trash, path, place_of, steps, Can, Item, Kind, Look, Object,
    Place, PlaceKind, Sharing,
};
use crate::steps::not_kept;
use crate::window::{After, Dialog, Naming, Shows, Window};
use crate::work::{
    Ask, Batch, Deed, Job, Load, Pack, Phase, Preview, Save, Since, Source, Swap, Then, There,
    Upload, Waits, Whole, Work,
};

use deeds::can_go;
pub use deeds::plan;

/// The window an app starts with.
pub const MAIN: u32 = 0;

const NO_LINKS: &str =
    "This is a link. Library does not open links. Open the file or folder where it really is.";
const NO_APP: &str =
    "No app in Home opens this kind of file. Download it to open it with an app on this device.";
const TOO_LARGE: &str = "This file is too large to show here. Download it to see it.";
const ONLY_LOOKS: &str = "You allowed Library to look at your files, not to change them.";

/// The largest file that a Space keeps.
const MOST_IN_SPACE: u64 = 8 * 1024 * 1024;

/// Folders that were open a moment ago, so that a way back shows at once.
const KEPT_FOLDERS: usize = 8;
const KEPT_OBJECTS: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Right {
    Asking,
    Given {
        change: bool,
    },
    /// With the reason, for the person.
    Refused(String),
}

/// What was cut or copied, until it is pasted. What was cut leaves it one by
/// one as it arrives, so what did not go can go somewhere else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    pub number: u32,
    pub moves: bool,
    pub items: Vec<Item>,
    /// It is on its way already.
    pub busy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    New,
    Back,
    Ahead,
}

#[derive(Debug)]
pub struct App {
    pub right: Right,
    pub places: Vec<Place>,
    pub places_version: u64,
    pub windows: BTreeMap<u32, Window>,
    pub clip: Option<Clip>,
    next_clip: u32,
    pub jobs: Vec<Job>,
    next_job: u32,
    /// The order of the places that the person made, by address.
    order: Vec<String>,
    /// Operations that this Home does not have.
    pub lacks: BTreeSet<&'static str>,
    /// Home said that it can draw an iPhone's own photos.
    pub draws_heic: bool,
    /// Up to here Library knows every change.
    pub changes_seen: Value,
    recent: Vec<(String, Vec<Object>)>,
    /// The names of the rights that Library has.
    pub rights: Vec<String>,
    /// Since when it leaves a busy Home alone.
    pub rested: Duration,
    /// The person has not done anything yet, and Home said nothing.
    pub untouched: bool,
    /// How often a window was filled from the start, in all windows.
    visits: u64,
}

fn word<'a>(start: &'a Value, key: &str) -> Option<&'a str> {
    let word = start.get(key).and_then(Value::as_str)?;
    (!word.trim().is_empty()).then_some(word)
}

/// The file of Home's answer, with the right to it. Home asks nobody again.
pub async fn handed(home: &impl Home, answer: &Value) -> Result<Option<FileRef>, Refused> {
    let Some(mut file) = answer.get("file").and_then(file_from) else {
        return Ok(None);
    };
    let right = home.allow(&file.grant, "read", "open this file").await?;
    file.grant = right.id;
    Ok(Some(file))
}

/// The file as the answer names it.
fn file_from(value: &Value) -> Option<FileRef> {
    let grant = word(value, "resource")?.to_string();
    let name = word(value, "name").map_or_else(|| "file".into(), str::to_string);
    let media_type = word(value, "media_type").unwrap_or("application/octet-stream");
    Some(FileRef {
        grant,
        name,
        size: value.get("size").and_then(Value::as_u64)?,
        media_type: media_type.into(),
        may_change: false,
    })
}

impl App {
    /// Library as it begins. Home tells it a start value only when there is one,
    /// so it does not wait for that.
    pub fn new() -> Self {
        let mut app = Self {
            right: Right::Asking,
            places: Vec::new(),
            places_version: 0,
            windows: BTreeMap::from([(MAIN, Window::at(""))]),
            clip: None,
            next_clip: 0,
            jobs: Vec::new(),
            next_job: 0,
            order: Vec::new(),
            lacks: BTreeSet::new(),
            draws_heic: false,
            changes_seen: json!(0),
            recent: Vec::new(),
            rights: Vec::new(),
            rested: Duration::ZERO,
            untouched: true,
            visits: 0,
        };
        app.work(MAIN, Work::Right);
        app
    }

    /// Home opened Library with this start value: which folder, and what to do
    /// there. The first window shows it when nobody has used it yet. Once more
    /// while Library runs is one more window.
    pub fn started(&mut self, start: &Value) {
        let window = Self::window_for(start);
        if !std::mem::take(&mut self.untouched) {
            self.work(MAIN, Work::OpenWindow(Box::new(window)));
            return;
        }
        // What it began to load is for the other folder.
        let stays = |work: &Work| matches!(work, Work::Right | Work::Places(..) | Work::Changes);
        self.jobs.retain(|job| stays(&job.work));
        let old = self.windows.remove(&MAIN).unwrap_or_else(|| Window::at(""));
        let mut folder = old.folder;
        folder.clear();
        let window = Window {
            folder,
            looked_at: old.looked_at,
            ..window
        };
        self.windows.insert(MAIN, window);
        if matches!(self.right, Right::Given { .. }) && self.places_version > 0 {
            self.first_look(MAIN);
        }
    }

    fn window_for(start: &Value) -> Window {
        let id = |key: &str| word(start, key).map(|id| id.trim_end_matches('/').to_string());
        let object = id("objectUri");
        let folder = id("uri").or(id("id"));
        let here = folder.or_else(|| object.as_deref().map(|id| names::parent(id).to_string()));
        let mut window = Window::at(here.as_deref().unwrap_or_default());
        let about = object.clone().or(here);
        let after = match (word(start, "action"), about) {
            (Some("properties"), Some(id)) => Some(After::Properties(id)),
            (Some("download"), Some(id)) => Some(After::Download(id)),
            (Some("open"), Some(id)) => Some(After::Open(id)),
            (Some("empty-trash"), _) => Some(After::EmptyTrash),
            _ => object.map(After::Show),
        };
        window.after = after.map(|after| (after, window.since));
        let cid =
            word(start, "cid").filter(|cid| cid.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        if let Some(cid) = cid {
            let size = start
                .get("size")
                .and_then(|size| size.as_u64().or_else(|| size.as_str()?.parse().ok()));
            let name = word(start, "name").and_then(names::from_outside);
            window.dialog = Some(Dialog::Shared {
                name: name.unwrap_or_else(|| cid.into()),
                size,
                link: format!("elastos://{cid}"),
            });
        }
        if let Some(words) = word(start, "find") {
            window.searching = true;
            window.view.search = words.into();
        }
        if word(start, "mode") == Some("attach")
            && word(start, "returnTarget") == Some("browser")
            && word(start, "pickerRequestId").is_some()
        {
            window.say("Choose a file for Browser.");
        } else if word(start, "mode").is_some_and(|mode| mode != "browse") {
            window.say("Choose a file in the app that needs it. It shows your Library by itself.");
        }
        window
    }

    /// Home took the right back, for good.
    pub fn right_ended(&mut self) {
        self.right = Right::Refused("Library may no longer use your files.".into());
        self.jobs.clear();
        self.clip = None;
        self.recent.clear();
        self.places.clear();
        self.rights.clear();
        for window in self.windows.values_mut() {
            *window = Window {
                looked_at: window.looked_at,
                ..Window::at("")
            };
        }
    }

    pub fn may_change(&self) -> bool {
        matches!(self.right, Right::Given { change: true })
    }

    pub fn work(&mut self, window: u32, work: Work) -> u32 {
        self.next_job += 1;
        let since = self.windows.get(&window).map(|window| window.since);
        self.jobs.push(Job {
            since: since.unwrap_or_default(),
            id: self.next_job,
            window,
            work,
            waits: Waits::No,
            tries: 0,
            stop: false,
            ended: None,
            moved: None,
        });
        self.next_job
    }

    /// Whether the person has turned to something else in this window since.
    pub fn is_late(&self, number: u32, since: Since) -> bool {
        self.windows
            .get(&number)
            .is_none_or(|window| window.since != since)
    }

    pub fn say(&mut self, window: u32, text: impl Into<String>) {
        if let Some(window) = self.windows.get_mut(&window) {
            window.say(text);
        }
    }

    pub fn complain(&mut self, window: u32, text: impl Into<String>) {
        if let Some(window) = self.windows.get_mut(&window) {
            window.complain(text);
        }
    }

    pub fn hush(&mut self, window: u32) {
        if let Some(window) = self.windows.get_mut(&window) {
            window.hush();
        }
    }

    // -- places and folders ------------------------------------------------

    pub fn set_places(&mut self, places: Vec<Place>) {
        let mut places = places;
        // Right after Home, where the page of Library has it.
        if !places.is_empty() && !self.lacks.contains("photos") {
            let home = places
                .iter()
                .position(|place| place.kind == PlaceKind::Home);
            places.insert(home.map_or(0, |at| at + 1), Place::photos());
        }
        let rank = |place: &Place| {
            self.order
                .iter()
                .position(|id| *id == place.id)
                .unwrap_or(usize::MAX)
        };
        places.sort_by_key(rank);
        if places != self.places {
            self.places = places;
            self.places_version += 1;
        }
        let waiting = self
            .windows
            .iter()
            .filter(|(_, window)| window.title.is_empty());
        let waiting: Vec<u32> = waiting.map(|(number, _)| *number).collect();
        waiting
            .into_iter()
            .for_each(|number| self.first_look(number));
    }

    /// Fill a new window. One without a folder that a place holds shows Documents.
    pub fn first_look(&mut self, number: u32) {
        let documents = self
            .places
            .iter()
            .find(|place| place.kind == PlaceKind::Documents);
        let start = documents
            .or(self.places.first())
            .map(|place| place.id.clone());
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        if place_of(&self.places, &window.here).is_none() {
            window.here = start.clone().unwrap_or_default();
        }
        if start.is_none() {
            window.trouble = Some("Home does not have any folders for you yet.".into());
            return;
        }
        self.arrive(number);
    }

    /// Ask for the places again: Public and Trash may have become empty, or not.
    pub fn look_at_places(&mut self) {
        if !self
            .jobs
            .iter()
            .any(|job| matches!(job.work, Work::Places(_, false)))
        {
            self.work(MAIN, Work::Places(Vec::new(), false));
        }
    }

    fn go(&mut self, number: u32, to: &str, way: Way) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        window.places_in_front = false;
        if window.here == to {
            return;
        }
        let from = std::mem::replace(&mut window.here, to.to_string());
        match way {
            Way::New => {
                window.back.push(from);
                window.ahead.clear();
            }
            Way::Back => window.ahead.push(from),
            Way::Ahead => window.back.push(from),
        }
        window.view.search.clear();
        window.found = Found::default();
        window.searching = false;
        window.hush();
        window.let_go_of_answers();
        self.arrive(number);
    }

    /// The window shows another folder from now on. The same one that is only read
    /// again keeps its number, so a file on its way to it still gets there.
    fn arrive(&mut self, number: u32) {
        self.visits += 1;
        if let Some(window) = self.windows.get_mut(&number) {
            window.visit = self.visits;
        }
        self.load(number);
    }

    /// Fill the window with its folder, from the start.
    fn load(&mut self, number: u32) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        let here = window.here.clone();
        window.own = window
            .folder
            .all()
            .iter()
            .find(|object| *object.id == *here)
            .cloned();
        window.folder.clear();
        window.chosen.clear();
        window.trouble = None;
        window.listed = false;
        window.more_than_shown = None;
        window.stale = false;
        window.show = None;
        window.title = match steps(&self.places, &here).last() {
            Some((name, _)) => names::cut(&names::shown(name), 200),
            None => "Library".into(),
        };
        let known = self.recent.iter().find(|(id, _)| *id == here);
        if let Some((_, objects)) = known {
            window.folder.add(objects.clone());
            window.arrange();
        }
        window.loading = known.is_none().then_some((0, 0));
        let quiet = known.is_some();
        self.jobs.retain(|job| {
            job.window != number || !matches!(job.work, Work::Load(_) | Work::Preview(_))
        });
        self.work(number, Work::Load(Load::of(&here, quiet)));
    }

    /// Read the folder of this window again, behind what is shown.
    pub fn read_again(&mut self, number: u32) {
        let half_done: Vec<_> = self.half_replaced().map(|it| it.to.clone()).collect();
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        if window.here.is_empty() || window.title.is_empty() {
            return;
        }
        // The old file has left and the new one has not its name yet. Nobody
        // needs to see that. The folder is read when both are done.
        if half_done.contains(&window.here) {
            window.stale = true;
            return;
        }
        if !window.looked_at {
            window.stale = true;
            return;
        }
        for job in self.jobs.iter().filter(|job| job.window == number) {
            match &job.work {
                // It has not asked yet, so it brings the change along.
                Work::Load(load) if load.from == 0 => return,
                Work::Load(load) if !load.quiet => {
                    window.stale = true;
                    return;
                }
                _ => {}
            }
        }
        let here = window.here.clone();
        self.jobs
            .retain(|job| job.window != number || !matches!(job.work, Work::Load(_)));
        self.work(number, Work::Load(Load::of(&here, true)));
    }

    /// The uploads whose new file is there and has not the name of the old one
    /// yet. One that waits for the person is not over in a moment.
    pub fn half_replaced(&self) -> impl Iterator<Item = &Upload> {
        let going = self.jobs.iter().filter(|job| job.waits != Waits::Person);
        going.filter_map(|job| match &job.work {
            Work::Upload(upload) => (upload.swap != Swap::NotYet).then_some(upload),
            _ => None,
        })
    }

    /// Something is different now: every window looks again.
    pub fn after_change(&mut self, places: bool) {
        self.recent.clear();
        let windows: Vec<u32> = self.windows.keys().copied().collect();
        windows
            .into_iter()
            .for_each(|number| self.read_again(number));
        if places {
            self.look_at_places();
        }
    }

    /// Keep what is in this window for a way back to it.
    pub fn keep(&mut self, number: u32) {
        let Some(window) = self.windows.get(&number) else {
            return;
        };
        self.recent.retain(|(id, _)| *id != window.here);
        if window.folder.known() <= KEPT_OBJECTS {
            if self.recent.len() == KEPT_FOLDERS {
                self.recent.remove(0);
            }
            self.recent
                .push((window.here.clone(), window.folder.all().to_vec()));
        }
    }

    /// These changed, so what was kept of their folders is old.
    pub fn recent_changed(&mut self, ids: &[String]) {
        self.recent.retain(|(folder, _)| {
            !ids.iter()
                .any(|id| within(id, folder) || within(folder, id) || names::parent(id) == folder)
        });
    }

    /// Whether something can be put into this folder.
    pub fn takes_files(&self, window: &Window) -> bool {
        if window.here.is_empty()
            || is_trash(&window.here)
            || in_trash(&window.here)
            || !self.may_change()
        {
            return false;
        }
        if window.photos() {
            return self.pictures().is_some();
        }
        match &window.own {
            Some(own) if in_spaces(&own.id) => own.may(Can::KEEP),
            Some(own) => !own.blocked(),
            None => !in_spaces(&window.here),
        }
    }

    /// Photos are not a folder. What comes in there goes to Pictures.
    fn pictures(&self) -> Option<String> {
        let mut places = self.places.iter();
        let pictures = places.find(|place| place.kind == PlaceKind::Pictures);
        pictures.map(|place| place.id.clone())
    }

    pub fn can_paste(&self, to: &str) -> bool {
        let goes = |clip: &Clip| {
            let mut items = clip.items.iter();
            !clip.busy && items.any(|item| can_go(item, to, clip.moves))
        };
        self.may_change()
            && self.clip.as_ref().is_some_and(goes)
            && !is_photos(to)
            && !is_trash(to)
            && !in_trash(to)
            && !in_spaces(to)
    }

    // -- what a person does ------------------------------------------------

    pub fn hear(&mut self, event: Event) {
        let Event {
            window: number,
            press,
            what,
        } = event;
        match what {
            Happening::Moved(task, done, of) => return self.moved(task, done, of),
            Happening::Ended(task, ending) => return self.ended(task, ending),
            Happening::ServiceChanged(service) => {
                let asked = self
                    .jobs
                    .iter()
                    .any(|job| matches!(job.work, Work::Changes));
                if service == "library" && !asked && matches!(self.right, Right::Given { .. }) {
                    self.work(MAIN, Work::Changes);
                }
                return;
            }
            _ => {}
        }
        if !matches!(what, Happening::WindowShown(_) | Happening::WindowHidden) {
            self.untouched = false;
        }
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        match &what {
            // Counted where the choice is taken over: Home may name the same rows.
            Happening::RowsChosen(list, _) if list == "files" => {}
            Happening::Pressed(_)
            | Happening::RowPressed(..)
            | Happening::RowOpened(..)
            | Happening::RowsChosen(..)
            | Happening::FormSent(..)
            | Happening::Left(_)
            | Happening::DroppedOn(..)
            | Happening::FilesChosen(..) => window.since.acts += 1,
            _ => {}
        }
        match what {
            Happening::Pressed(id) => self.pressed(number, &id, press),
            Happening::RowPressed(list, row, item) => {
                self.row_pressed(number, &list, &row, &item, press)
            }
            Happening::RowOpened(list, row) => self.row_opened(number, &list, &row),
            Happening::RowsChosen(list, rows) => self.rows_chosen(number, &list, &rows),
            Happening::Sorted(list, column, down) if list == "files" => {
                window.view.sort = SortBy::named(&column).unwrap_or_default();
                window.view.down = down;
                window.arrange();
            }
            Happening::Typed(id, text) => match id.as_str() {
                "search" => {
                    window.hush();
                    window.view.search = text;
                    window.arrange();
                    self.look_everywhere(number, false);
                }
                "d-name" => {
                    if let Some(Dialog::Name { value, problem, .. }) = &mut window.dialog {
                        *value = text;
                        problem.clear();
                    }
                }
                _ => {}
            },
            Happening::FormSent(id, values) if id == "d-form" => self.name_sent(number, values),
            Happening::Left(id) => self.left(number, &id),
            Happening::DroppedOn(id, row, dropped) => {
                self.dropped(number, &id, row.as_deref(), dropped)
            }
            Happening::FilesChosen(_, files) => self.upload(number, None, files, None),
            Happening::FilesRefused(_, why) => window.complain(names::cut(&why, 1_000)),
            Happening::WindowShown(_) => {
                window.looked_at = true;
                if std::mem::take(&mut window.stale) {
                    self.read_again(number);
                }
            }
            Happening::WindowHidden => window.looked_at = false,
            Happening::WindowClosed => self.closed(number),
            _ => {}
        }
    }

    /// A window is gone. What it only showed ends with it; what changes files
    /// goes on, and another window tells about it.
    fn closed(&mut self, number: u32) {
        self.windows.remove(&number);
        // A task that Home still holds for it is given back in its next step.
        let holds = |work: &Work| match work {
            Work::Find(find) => find.task.is_some(),
            Work::PhotoNews(news) => news.task.is_some(),
            _ => false,
        };
        self.jobs.retain(|job| {
            let only_shows = matches!(
                job.work,
                Work::Load(_)
                    | Work::Preview(_)
                    | Work::PhotoNews(_)
                    | Work::Find(_)
                    | Work::Whole(_)
            );
            // A file that waits for room is not chosen again: it goes on waiting.
            let waits_for_room =
                matches!(&job.work, Work::Upload(upload) if upload.no_room.is_some());
            job.window != number
                || holds(&job.work)
                || !only_shows && (job.waits != Waits::Person || waits_for_room)
        });
        let other = self.windows.keys().next().copied();
        for job in self.jobs.iter_mut().filter(|job| job.window == number) {
            if holds(&job.work) {
                job.waits = Waits::No;
            } else if let Some(other) = other {
                job.window = other;
                job.since = Since::ELSEWHERE;
            }
        }
    }

    fn moved(&mut self, task: u64, done: u64, of: Option<u64>) {
        if let Some(job) = self.job_of(task) {
            job.moved = Some((done, of));
        }
    }

    fn ended(&mut self, task: u64, ending: Ending) {
        if let Some(job) = self.job_of(task) {
            job.ended = Some(ending);
            job.waits = Waits::No;
        }
    }

    fn job_of(&mut self, task: u64) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .find(|job| job.waits == Waits::For(task) || job.work.task() == Some(task))
    }

    fn pressed(&mut self, number: u32, id: &str, press: Option<u64>) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        if let Some(step) = id.strip_prefix("way-").or(id.strip_prefix("go-")) {
            let steps = steps(&self.places, &window.here);
            if let Some((_, to)) = step.parse().ok().and_then(|step: usize| steps.get(step)) {
                self.go(number, &to.clone(), Way::New);
            }
            return;
        }
        if let Some(job) = id.strip_prefix("stop-") {
            return self.left(number, &format!("work-{job}"));
        }
        if let Some(job) = id.strip_prefix("save-").and_then(|job| job.parse().ok()) {
            return self.pressed_for(job, press);
        }
        if let Some(job) = id.strip_prefix("room-").and_then(|job| job.parse().ok()) {
            return self.room_made(job, true);
        }
        if let Some(job) = id.strip_prefix("skip-").and_then(|job| job.parse().ok()) {
            return self.room_made(job, false);
        }
        if id.starts_with("i-") || id.starts_with("w-") {
            let chosen = window.chosen();
            return self.act(number, id, chosen, press);
        }
        match id {
            "back" => {
                if let Some(to) = window.back.pop() {
                    self.go(number, &to, Way::Back);
                }
            }
            "forward" => {
                if let Some(to) = window.ahead.pop() {
                    self.go(number, &to, Way::Ahead);
                }
            }
            "up" => {
                let steps = steps(&self.places, &window.here);
                if let [.., (_, above), _] = &steps[..] {
                    self.go(number, &above.clone(), Way::New);
                }
            }
            "find" => {
                window.searching = !window.searching;
                if window.searching {
                    window.focus = Some(("search", false));
                } else if !window.view.search.is_empty() {
                    window.view.search.clear();
                    window.found = Found::default();
                    window.arrange();
                }
            }
            "again" => {
                self.right = Right::Asking;
                self.work(number, Work::Right);
            }
            "n-folder" | "start-folder" => {
                let here = window.here.clone();
                self.name(number, Naming::Folder(here));
            }
            "n-text" => {
                let here = window.here.clone();
                self.name(number, Naming::Text(here));
            }
            "m-refresh" => {
                let whole = window.trouble.is_some();
                self.recent.clear();
                self.look_at_places();
                match whole {
                    true => self.load(number),
                    false => self.read_again(number),
                }
            }
            "m-hidden" => {
                window.view.hidden = !window.view.hidden;
                window.arrange();
            }
            "m-paste" => {
                let here = window.here.clone();
                self.paste(number, &here);
            }
            "m-all" | "all" => window.choose(window.folder.rows().collect()),
            "m-properties" => {
                let here = window.here.clone();
                self.properties(number, &here);
            }
            "v-icons" | "v-details" => window.tiles = id == "v-icons",
            "view" => window.tiles = !window.tiles,
            "retry" => {
                // Without a place there is no folder to try again.
                let filled = !window.title.is_empty();
                self.look_at_places();
                if filled {
                    self.load(number);
                }
            }
            "s-up" | "s-down" => {
                window.view.down = id == "s-down";
                window.arrange();
            }
            "empty" => self.batch(number, Deed::EmptyTrash, Vec::new()),
            "said-all" => {
                let lines = window.did_not_go.clone();
                window.dialog = Some(Dialog::Lines {
                    title: "What did not go".into(),
                    lines,
                });
            }
            "one-open" | "one-share" => {
                let chosen = window.chosen();
                self.act(number, &format!("i-{}", &id[4..]), chosen, press);
            }
            _ if id.starts_with("month-") => {
                let month = id[6..].parse().ok();
                let from = month.and_then(|at: usize| window.months.get(at));
                if let Some((_, from)) = from {
                    let from = (*from).min(window.folder.len().saturating_sub(1));
                    window.folder.say_anew();
                    window.show = Some((window.folder.version, from as u32));
                }
            }
            _ if id.starts_with("files-") => {
                if let Ok(job) = id[6..].parse() {
                    window.dialog = Some(Dialog::Files(job));
                }
            }
            _ if id.starts_with("s-") => {
                if let Some(sort) = SortBy::named(&id[2..]) {
                    window.view.sort = sort;
                    window.arrange();
                }
            }
            _ if id.starts_with("d-") => self.pressed_in_dialog(number, id, press),
            _ => {}
        }
    }

    /// The press that a save under way has waited for.
    fn pressed_for(&mut self, job: u32, press: Option<u64>) {
        let Some(job) = self.jobs.iter_mut().find(|other| other.id == job) else {
            return;
        };
        if let Work::Save(save) = &mut job.work {
            save.press = press;
            job.waits = Waits::No;
        }
    }

    /// The person made room for a file that waits, or goes on without it.
    fn room_made(&mut self, job: u32, again: bool) {
        let Some(job) = self.jobs.iter_mut().find(|other| other.id == job) else {
            return;
        };
        if let Work::Upload(upload) = &mut job.work {
            if upload.no_room.is_none() {
                return;
            }
            match again {
                true => upload.no_room = None,
                false => not_kept(upload),
            }
            job.waits = Waits::No;
        }
    }

    fn pressed_in_dialog(&mut self, number: u32, id: &str, press: Option<u64>) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        match (id, window.dialog.clone()) {
            ("d-replace" | "d-both", Some(Dialog::SameName { job, .. })) => {
                window.dialog = None;
                let job = self.jobs.iter_mut().find(|other| other.id == job);
                if let Some(Job {
                    waits,
                    work: Work::Upload(upload),
                    ..
                }) = job
                {
                    plan(upload, id == "d-replace");
                    *waits = Waits::No;
                }
            }
            ("d-download", Some(Dialog::Download { object, .. })) => {
                window.dialog = None;
                self.act(number, "i-download", vec![object], press);
            }
            ("d-download", Some(Dialog::Preview { object, .. })) => {
                self.act(number, "i-download", vec![*object], press);
            }
            ("d-details", Some(Dialog::Properties { object, details })) => {
                let details = !details;
                window.dialog = Some(Dialog::Properties { object, details });
            }
            ("d-creator", Some(Dialog::Protect(object))) => {
                window.dialog = None;
                let mut params = json!({"id": object.id, "with": "creator"});
                if !object.revision.is_empty() {
                    params["revision"] = json!(object.revision);
                }
                self.ask(number, "show", params, Then::Creator(object.name.into()));
            }
            ("d-before" | "d-after", Some(Dialog::Preview { object, .. })) => {
                if let Some(other) = window.beside(&object.id, id == "d-after").cloned() {
                    window.show(&other.id, window.since);
                    window.dialog = Some(photo_dialog(other));
                }
            }
            ("d-turn", Some(Dialog::Preview { object, .. })) => {
                let params = json!({"id": object.id, "quarters": 1});
                self.ask(number, "turn-photo", params, Then::Turned);
            }
            ("d-trash", Some(Dialog::Preview { object, .. })) => {
                let beside = |later| window.beside(&object.id, later).cloned();
                window.dialog = beside(true).or_else(|| beside(false)).map(photo_dialog);
                self.act(number, "i-trash", vec![*object], press);
            }
            ("d-properties", Some(Dialog::Preview { object, .. })) if window.photos() => {
                self.properties(number, &object.id);
            }
            ("d-properties", Some(Dialog::Preview { object, .. })) => {
                window.dialog = Some(Dialog::Properties {
                    object,
                    details: false,
                });
            }
            ("d-download", Some(Dialog::Shared { name, link, .. })) => {
                window.dialog = None;
                let item = Item {
                    id: link,
                    name,
                    revision: String::new(),
                    kind: Kind::File,
                    was_in: None,
                    people: Vec::new(),
                };
                let save = Save::of(Source::Library(item), None, press);
                self.work(number, Work::Save(save));
            }
            ("d-keep", Some(Dialog::Shared { name, size, link })) => {
                window.dialog = None;
                let downloads = self
                    .places
                    .iter()
                    .find(|place| place.kind == PlaceKind::Downloads);
                let to = downloads.map(|place| place.id.clone());
                let file = FileRef {
                    grant: String::new(),
                    name,
                    size: size.unwrap_or_default(),
                    media_type: "application/octet-stream".into(),
                    may_change: false,
                };
                self.upload(number, to, vec![file], Some(link));
            }
            _ => {}
        }
    }

    fn row_pressed(&mut self, number: u32, list: &str, row: &str, item: &str, press: Option<u64>) {
        if list == "places" {
            let Some(place) = self.place_named(row) else {
                return;
            };
            let (id, kind) = (place.id.clone(), place.kind);
            match item {
                "p-open" => self.go(number, &id, Way::New),
                "p-window" => {
                    self.work(number, Work::OpenWindow(Box::new(Window::at(&id))));
                }
                "p-empty" if kind == PlaceKind::Trash => {
                    self.batch(number, Deed::EmptyTrash, Vec::new())
                }
                "p-empty" => self.say(number, "Only Trash can be emptied."),
                _ => {}
            }
            return;
        }
        let Some(window) = self.windows.get(&number) else {
            return;
        };
        let Some(row) = row_named(row) else { return };
        // The menu of a chosen row is for all chosen ones, as in every list.
        let objects = match window.chosen.contains(&row) {
            true => window.chosen(),
            false => window.folder.object(row).cloned().into_iter().collect(),
        };
        self.act(number, item, objects, press);
    }

    fn place_named(&self, row: &str) -> Option<&Place> {
        self.places
            .iter()
            .find(|place| row_key(fingerprint(&place.id)) == row)
    }

    fn row_opened(&mut self, number: u32, list: &str, row: &str) {
        if list == "places" {
            if let Some(to) = self.place_named(row).map(|place| place.id.clone()) {
                self.go(number, &to, Way::New);
            }
            return;
        }
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        let Some(row) = row_named(row) else { return };
        let Some(object) = window.folder.object(row).cloned() else {
            return;
        };
        // Home opens one app for each press. The others stay chosen, so the
        // next press opens the next one.
        if window.chosen.len() > 1 && window.chosen.contains(&row) && !object.is_folder() {
            let mut chosen = window.chosen.clone();
            chosen.remove(&row);
            window.choose(chosen);
            let next = window.chosen().into_iter().next();
            let next = next.and_then(|next| window.folder.row_of(&next.id));
            window.show = next.map(|(place, _)| (window.folder.version, place as u32));
        }
        self.act(number, "i-open", vec![object], None);
    }

    fn rows_chosen(&mut self, number: u32, list: &str, rows: &[String]) {
        if list == "places" {
            if let [row] = rows {
                self.row_opened(number, list, row);
            }
            return;
        }
        if let Some(window) = self.windows.get_mut(&number) {
            window.told_chosen(rows.iter().filter_map(|row| row_named(row)).collect());
            let hints = window.hints();
            if !hints.is_empty() {
                self.work(number, Work::Whole(Whole::of(hints, None)));
            }
        }
    }

    /// The way out of a dialog, the way back on a phone, or the stop of a work.
    fn left(&mut self, number: u32, id: &str) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        if let Some(job) = id
            .strip_prefix("work-")
            .and_then(|job| job.parse::<u32>().ok())
        {
            if let Some(job) = self.jobs.iter_mut().find(|other| other.id == job) {
                job.stop = true;
                job.waits = Waits::No;
            }
            return;
        }
        match id {
            "split" => window.places_in_front = true,
            "dialog" => {
                if let Some(Dialog::SameName { job, .. }) = window.dialog.take() {
                    self.jobs.retain(|other| other.id != job);
                    self.say(number, "Nothing was uploaded.");
                }
            }
            _ => {}
        }
    }

    // -- names -------------------------------------------------------------

    fn name(&mut self, number: u32, what: Naming) {
        let change = self.may_change();
        let Some(window) = self.windows.get(&number) else {
            return;
        };
        let takes = matches!(what, Naming::Rename(_)) || self.takes_files(window);
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        if !change {
            return window.complain(ONLY_LOOKS);
        }
        if !takes {
            return window.complain("Nothing can be added to this folder.");
        }
        let taken: BTreeSet<String> = window.folder.taken().collect();
        let free = |name: &str| names::free(name, |name| taken.contains(name));
        let value = match &what {
            Naming::Folder(_) => free("New Folder"),
            Naming::Text(_) => free("New File.txt"),
            Naming::Rename(item) => item.name.clone(),
        };
        window.ask(Dialog::Name {
            what,
            value,
            problem: String::new(),
            busy: None,
        });
        window.focus = Some(("d-name", false));
    }

    fn name_sent(&mut self, number: u32, values: Vec<FormValue>) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        let here = window.here.clone();
        let Some(Dialog::Name {
            what,
            value,
            problem,
            busy,
        }) = &mut window.dialog
        else {
            return;
        };
        if busy.is_some() {
            return;
        }
        if let Some(text) = text_in(&values, "d-name") {
            *value = text.into();
        }
        // A search result or photo may belong to a different folder, and what is new
        // to the one that was open when the person asked for it.
        let elsewhere = match what {
            Naming::Rename(item) => names::parent(&item.id) != here,
            Naming::Folder(to) | Naming::Text(to) => *to != here,
        };
        let mut name = value.trim().to_string();
        // The person names the file, not its type. A name without an ending
        // keeps the one that was there.
        let ending = match what {
            Naming::Rename(item) if item.kind == Kind::File => names::ending(&item.name),
            Naming::Text(_) => ".txt",
            _ => "",
        };
        if !name.is_empty() && names::ending(&name).is_empty() {
            name += ending;
        }
        let plain = names::same_name(&name);
        let same = |item: &Item| names::same_name(&item.name) == plain;
        let own = matches!(what, Naming::Rename(item) if same(item));
        *problem = match names::wrong(&name) {
            Some(wrong) => wrong.into(),
            None if !own && !elsewhere && window.folder.taken().any(|other| other == plain) => {
                "Something with this name is there already.".into()
            }
            None => String::new(),
        };
        if !problem.is_empty() {
            return;
        }
        if matches!(what, Naming::Rename(item) if item.name == name) {
            window.dialog = None;
            return;
        }
        let (operation, params, then) = match what {
            Naming::Folder(to) => (
                "make-folder",
                json!({"in": to, "name": name}),
                Then::Made(name),
            ),
            Naming::Text(to) => (
                "make-file",
                json!({"in": to, "name": name}),
                Then::Written(name),
            ),
            Naming::Rename(item) => {
                let mut params = json!({"id": item.id, "name": name});
                if !item.revision.is_empty() {
                    params["revision"] = json!(item.revision);
                }
                ("rename", params, Then::Renamed(item.name.clone(), name))
            }
        };
        let job = self.ask(number, operation, params, then);
        let window = self.windows.get_mut(&number);
        if let Some(Dialog::Name { busy, .. }) = window.and_then(|it| it.dialog.as_mut()) {
            *busy = Some(job);
        }
    }
}

/// Whether each of these was published from Documents by an earlier release.
/// Then the person unpublishes them; everything else they stop sharing.
pub fn only_documents<'a>(objects: impl Iterator<Item = &'a Object>) -> bool {
    let mut objects = objects.peekable();
    objects.peek().is_some() && objects.all(|object| object.sharing == Sharing::Document)
}

fn photo_dialog(photo: Object) -> Dialog {
    Dialog::Preview {
        object: Box::new(photo),
        shows: Shows::Photo,
    }
}
