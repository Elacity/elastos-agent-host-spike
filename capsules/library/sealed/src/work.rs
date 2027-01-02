//! The works of Library. Each goes on in small steps, one call to Home at a
//! time, so the app hears the person between two of them.

use std::collections::BTreeMap;

use elastos_capsule_os::v3::{Ending, FileRef, Why};
use serde_json::Value;

use crate::find::Find;
pub use crate::find::Whole;
use crate::names::{self, count, quoted};
use crate::object::{Item, Object, Place};
use crate::window::Window;

/// A work, and what it waits for.
#[derive(Debug)]
pub struct Job {
    pub id: u32,
    pub window: u32,
    pub work: Work,
    pub waits: Waits,
    /// How often Home had no time for it, one after the other.
    pub tries: u8,
    /// The person wants it to stop.
    pub stop: bool,
    /// How the task or the save ended that it waited for.
    pub ended: Option<Ending>,
    /// How far that task or save is.
    pub moved: Option<(u64, Option<u64>)>,
    /// What the person had done in the window when they asked for it. An answer
    /// that comes after something else was asked for opens nothing.
    pub since: Since,
}

/// How much a person has done in a window: acts, and choices of rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Since {
    pub acts: u64,
    pub picks: u64,
}

impl Since {
    /// Of a work whose window is closed. In the one that tells about it now the
    /// person asked for nothing, whatever the numbers of both windows are.
    pub const ELSEWHERE: Self = Self {
        acts: u64::MAX,
        picks: u64::MAX,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits {
    No,
    /// The end of this task or save.
    For(u64),
    /// Home has no time now.
    Rest,
    /// An answer or a press of the person.
    Person,
}

#[derive(Debug)]
pub enum Work {
    /// Ask the person whether Library may use their files.
    Right,
    Places(Vec<Place>, bool),
    Load(Load),
    Ask(Ask),
    Batch(Batch),
    Upload(Upload),
    Pack(Pack),
    Save(Save),
    Preview(Preview),
    /// Another window, as it shall be.
    OpenWindow(Box<Window>),
    /// The link of a file goes to the clipboard.
    CopyLink {
        press: Option<u64>,
        link: String,
    },
    /// Something changed. Which windows does it touch?
    Changes,
    /// Home looks in all places for the words of this window.
    Find(Find),
    /// The rest about what it found, as soon as the person turns to it.
    Whole(Whole),
    /// Wait until Home has something new about the photos in this window.
    PhotoNews(PhotoNews),
}

impl Work {
    /// Smaller goes first: what a person waits for, then what fills the
    /// screen, then what takes its time.
    pub fn rank(&self) -> u8 {
        match self {
            Self::Right | Self::OpenWindow(_) | Self::CopyLink { .. } | Self::Ask(_) => 0,
            // The press that starts a save is good for ten seconds.
            Self::Save(save) if save.number.is_none() => 0,
            Self::Whole(_) => 0,
            Self::Preview(_) => 1,
            Self::Places(..) | Self::Load(_) | Self::Changes => 2,
            Self::PhotoNews(_) | Self::Find(_) => 2,
            Self::Batch(_) | Self::Upload(_) | Self::Pack(_) | Self::Save(_) => 3,
        }
    }

    /// Whether files change by it, so that it should not end halfway.
    pub fn changes_files(&self) -> bool {
        match self {
            Self::Batch(_) | Self::Upload(_) => true,
            Self::Ask(ask) => matches!(
                ask.then,
                Then::Made(_) | Then::Written(_) | Then::Renamed(..) | Then::Turned
            ),
            _ => false,
        }
    }

    /// The file that it replaces is in Trash, and the new one has another name.
    pub fn lacks_its_name(&self) -> bool {
        matches!(self, Self::Upload(upload) if matches!(upload.swap, Swap::Alone(..)))
    }

    /// Whether it waits for a Home that is busy. A person who pressed
    /// something hears at once that it did not go.
    pub fn patient(&self) -> bool {
        !matches!(
            self,
            Self::Right
                | Self::OpenWindow(_)
                | Self::CopyLink { .. }
                | Self::Ask(_)
                | Self::Preview(_)
                | Self::Find(_)
                | Self::Whole(_)
        )
    }

    /// The task or save that Home is running for this work, if any.
    pub fn task(&self) -> Option<u64> {
        match self {
            Self::Batch(batch) => batch.task,
            Self::Upload(upload) => upload.task,
            Self::Pack(pack) => pack.task,
            Self::Save(save) => save.number,
            Self::Find(find) => find.task,
            Self::PhotoNews(news) => news.task,
            _ => None,
        }
    }
}

/// A folder on its way into a window.
#[derive(Debug)]
pub struct Load {
    pub folder: String,
    /// Behind what is shown: the window changes only when the folder did.
    pub quiet: bool,
    pub found: Vec<Object>,
    pub from: usize,
    /// How many Home is asked for at once.
    pub part: usize,
    /// At how many the rows are put in order again.
    pub next: usize,
    pub looked: bool,
    /// Home could not say of one part which documents are published.
    pub unsure: bool,
    /// Of photos: which order it is, and how many pictures there were.
    pub order: Option<(u64, u64)>,
    /// Only the pictures that Home had not made yet.
    pub renews: bool,
}

impl Load {
    pub const PART: usize = 500;

    pub fn of(folder: &str, quiet: bool) -> Self {
        Self {
            folder: folder.into(),
            quiet,
            found: Vec::new(),
            from: 0,
            part: Self::PART,
            next: 1,
            looked: false,
            unsure: false,
            order: None,
            renews: false,
        }
    }

    /// The photos from this one on, whose pictures Home has made since.
    pub fn renewed(folder: &str, from: usize) -> Self {
        Self {
            from,
            renews: true,
            ..Self::of(folder, true)
        }
    }
}

/// The order of the photos that the window shows, and how many small pictures
/// Home had made by then.
#[derive(Debug, Default)]
pub struct PhotoNews {
    pub at: u64,
    pub made: u64,
    pub task: Option<u64>,
}

/// One question to Home and what follows from the answer.
#[derive(Debug)]
pub struct Ask {
    pub operation: &'static str,
    pub params: Value,
    pub then: Then,
}

#[derive(Debug)]
pub enum Then {
    /// Something new has this name.
    Made(String),
    /// A text that Home cannot write in yet.
    Written(String),
    Renamed(String, String),
    /// A photo stands the other way now.
    Turned,
    Properties,
    Status(String),
    /// Creator lists this file.
    Creator(String),
    /// The app for archives shows it, or else its properties do.
    Archive(String),
    /// Whether Home draws photos of this kind decides how this one is shown.
    Draws(Box<Object>),
    /// Home opened it. When it did not, Library shows this itself.
    Opened(Option<Box<Object>>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deed {
    Move(String),
    Copy(String),
    Trash,
    Restore,
    Delete,
    EmptyTrash,
    Publish,
    /// What Library shares, or only documents of an earlier release.
    Unpublish {
        documents: bool,
    },
    Repair,
    Compress,
    Extract,
}

impl Deed {
    pub fn operation(&self) -> &'static str {
        match self {
            Self::Move(_) => "move",
            Self::Copy(_) => "copy",
            Self::Trash => "trash",
            Self::Restore => "restore",
            Self::Delete => "delete",
            Self::EmptyTrash => "empty-trash",
            Self::Publish => "publish",
            Self::Unpublish { .. } => "unpublish",
            Self::Repair => "repair",
            Self::Compress => "compress",
            Self::Extract => "extract",
        }
    }

    /// Whether Home may be asked for many at once.
    pub fn together(&self) -> bool {
        !matches!(self, Self::Repair | Self::Extract | Self::EmptyTrash)
    }

    /// `Moving`, for the line of a work under way.
    fn doing(&self) -> &'static str {
        match self {
            Self::Move(_) => "Moving",
            Self::Copy(_) => "Copying",
            Self::Trash => "Moving to Trash",
            Self::Restore => "Restoring",
            Self::Delete => "Deleting",
            Self::EmptyTrash => "Emptying Trash",
            Self::Publish => "Sharing",
            Self::Unpublish { documents: true } => "Unpublishing",
            Self::Unpublish { .. } => "Stopping sharing",
            Self::Repair => "Sharing again",
            Self::Compress => "Compressing",
            Self::Extract => "Extracting",
        }
    }

    /// `moved`, for what did not go.
    pub fn done(&self) -> &'static str {
        match self {
            Self::Move(_) => "moved",
            Self::Copy(_) => "copied",
            Self::Trash => "moved to Trash",
            Self::Restore => "restored",
            Self::Delete => "deleted",
            Self::EmptyTrash => "emptied",
            Self::Publish => "shared",
            Self::Unpublish { documents: true } => "unpublished",
            Self::Unpublish { .. } => "taken back from sharing",
            Self::Repair => "shared again",
            Self::Compress => "compressed",
            Self::Extract => "extracted",
        }
    }
}

/// One deed with one or many objects.
#[derive(Debug)]
pub struct Batch {
    pub deed: Deed,
    pub items: Vec<Item>,
    /// The first that Home was not asked about.
    pub at: usize,
    /// How many the task under way is about.
    pub asked: usize,
    pub task: Option<u64>,
    /// Trash as the person's yes is asked for: only what is in it now goes.
    pub seen: Option<String>,
    /// How often Trash was another one by the time of the yes.
    pub met: u8,
    /// The number of what was cut or copied, when this pastes it.
    pub clip: Option<u32>,
    /// So many of that cannot go here and wait for another folder.
    pub left: usize,
    /// Chosen things that this deed does not go for, each with the reason.
    pub not_included: Vec<String>,
    pub tally: Tally,
}

#[derive(Debug, Default)]
pub struct Tally {
    pub done: usize,
    /// The new address of each, when Home said it.
    pub now: Vec<(Item, String)>,
    pub refused: Vec<(String, String)>,
    /// Folders that Empty Trash left, because Home did not move them whole.
    pub stays: Vec<String>,
    /// What leaves the clipboard: it was moved, or another one is there now.
    /// After Unpublish: what is no longer published.
    pub gone: Vec<String>,
    /// Other places where an earlier try may have left a part of it.
    pub also: Vec<(String, Vec<String>)>,
    pub links: u64,
    pub notes: Vec<String>,
    pub said_no: bool,
    pub stopped: bool,
    /// Home was stopped in the middle of a call. Nobody counted what it had
    /// done of that by then.
    pub uncounted: bool,
}

impl Batch {
    /// At most this many are named to Home in one call.
    pub const MOST: usize = 1_000;

    pub fn of(deed: Deed, items: Vec<Item>) -> Self {
        Self {
            deed,
            items,
            at: 0,
            asked: 0,
            task: None,
            seen: None,
            met: 0,
            clip: None,
            left: 0,
            not_included: Vec::new(),
            tally: Tally::default(),
        }
    }

    /// Home refused this one. When another item stands at its place now, the
    /// cut or the copy of it is over: nobody chose that other one.
    pub fn not_done(&mut self, item: &Item, kind: Why, why: String) -> String {
        if self.clip.is_none() || kind != Why::Conflict {
            return why;
        }
        self.tally.gone.push(item.id.clone());
        match self.deed {
            Deed::Move(_) => "It changed meanwhile. Cut it again.".into(),
            _ => "It changed meanwhile. Copy it again.".into(),
        }
    }

    /// ` Not included: "Letters" (a folder).`
    pub fn told_not_included(&self) -> String {
        let named = &self.not_included[..self.not_included.len().min(5)];
        match self.not_included.len() {
            0 => String::new(),
            many if many > 5 => {
                format!(" Not included: {} and {} more.", named.join(", "), many - 5)
            }
            _ => format!(" Not included: {}.", named.join(", ")),
        }
    }

    pub fn line(&self) -> String {
        match (&self.deed, self.items.len()) {
            (Deed::EmptyTrash, _) => self.deed.doing().into(),
            (deed, 1) => format!("{} {}", deed.doing(), quoted(&self.items[0].name)),
            (deed, many) => format!("{} {}", deed.doing(), count(many, "item")),
        }
    }
}

/// Files of the person's device, or that they dropped, on the way into a folder.
#[derive(Debug)]
pub struct Upload {
    pub to: String,
    pub files: Vec<FileRef>,
    /// The `elastos://` address of the one file, which Home opens first.
    pub from: Option<String>,
    /// What is in the folder, by its name as [`names::same_name`] writes it.
    /// A case-sensitive Home can hold several files under one folded name.
    pub taken: BTreeMap<String, Vec<(String, There)>>,
    pub phase: Phase,
    /// For each file its name in the folder and the old file it replaces.
    pub plan: Vec<(String, Option<Item>)>,
    pub at: usize,
    /// Home brought the file here, and may let go of it by itself.
    pub brought: bool,
    /// What Home calls the bytes of the new file that takes another's place.
    pub content: Option<String>,
    pub task: Option<u64>,
    /// The address of each one that is kept.
    pub kept: Vec<String>,
    pub refused: Vec<(String, String)>,
    /// Files that did not even begin, with the reason.
    pub left_out: Vec<(String, String)>,
    /// What became of each file so far, in the order of `files`.
    pub ended: Vec<String>,
    /// How far the new file has come in the place of the old one.
    pub swap: Swap,
    /// Why the disk had no room. The file waits with Home until the person has
    /// made some, and nobody has to choose it again.
    pub no_room: Option<String>,
    /// How often the name was taken after all.
    pub met: u8,
}

/// What stands under a name that a new file would take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum There {
    /// Trash takes it when the person says so.
    Goes(Item),
    /// Others have it from the person until they stop sharing it.
    Shared,
    /// Home could not say whether it is shared.
    Unsure,
    /// A folder, or something that Trash does not take.
    Stays,
}

/// A new file in the place of an old one: it is whole under a name of its own
/// before the old one leaves its folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Swap {
    #[default]
    NotYet,
    /// The new file is at this address, and the old one where it was.
    Beside(String, String),
    /// The old one is in Trash. The new one still needs its name.
    Alone(String, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Which names are taken? From this one on.
    Names(usize),
    /// The person decides about files with the same name.
    Question,
    Keep,
}

impl Upload {
    pub fn of(to: String, files: Vec<FileRef>) -> Self {
        Self {
            to,
            files,
            from: None,
            taken: BTreeMap::new(),
            phase: Phase::Names(0),
            plan: Vec::new(),
            at: 0,
            brought: false,
            content: None,
            task: None,
            kept: Vec::new(),
            refused: Vec::new(),
            left_out: Vec::new(),
            ended: Vec::new(),
            swap: Swap::NotYet,
            no_room: None,
            met: 0,
        }
    }

    /// Remember one entry of the folder, keeping distinct letter cases apart.
    pub fn note(&mut self, name: String, there: There) {
        let whole = names::whole_letters(&name);
        let list = self.taken.entry(names::same_name(&name)).or_default();
        if let Some(entry) = list
            .iter_mut()
            .find(|(existing, _)| names::whole_letters(existing) == whole)
        {
            *entry = (name, there);
        } else {
            list.push((name, there));
        }
    }

    /// What stands in the folder under `name`: the exact spelling wins, a lone
    /// folded match counts as that name, and two other spellings are ambiguous
    /// so neither is replaced.
    pub fn there(&self, name: &str) -> Option<&There> {
        const AMBIGUOUS: &There = &There::Stays;
        let list = self.taken.get(&names::same_name(name))?;
        let whole = names::whole_letters(name);
        if let Some((_, there)) = list
            .iter()
            .find(|(existing, _)| names::whole_letters(existing) == whole)
        {
            return Some(there);
        }
        match list.as_slice() {
            [(_, there)] => Some(there),
            _ => Some(AMBIGUOUS),
        }
    }

    /// Files that the folder cannot take do not hold up the others.
    pub fn leave_out(&mut self, most: u64, why: &str) {
        let (large, files) = self.files.drain(..).partition(|file| file.size > most);
        self.files = files;
        let large: Vec<FileRef> = large;
        self.left_out = large
            .into_iter()
            .map(|file| (file.name, why.into()))
            .collect();
    }

    /// The name under which Home keeps the file that comes next. One that takes
    /// the place of an old file gets its own name later.
    pub fn first_name(&self) -> String {
        let (name, old) = &self.plan[self.at];
        if old.is_none() {
            return name.clone();
        }
        let planned = |other: &str| {
            let mut planned = self.plan.iter();
            planned.any(|(name, _)| names::same_name(name) == other)
        };
        names::free(name, |name| self.taken.contains_key(name) || planned(name))
    }

    /// Each file, and what became of it or what it waits for.
    pub fn each(&self, over: bool) -> Vec<(String, String)> {
        let names = self.files.iter().enumerate();
        let named = names.map(|(at, file)| {
            let name = self.plan.get(at).map_or(&file.name, |(name, _)| name);
            let state = match self.ended.get(at) {
                Some(ended) => ended.clone(),
                None if over => "Not started".into(),
                None if at > self.at || self.phase != Phase::Keep => "Waiting".into(),
                None if self.no_room.is_some() => "Waits for free space".into(),
                None if self.swap != Swap::NotYet => "Takes its place".into(),
                None => "Saving".into(),
            };
            (name.clone(), state)
        });
        named.chain(self.left_out.iter().cloned()).collect()
    }

    /// Where the old and the new file are when a replacement ends early.
    pub fn whereabouts(&self) -> String {
        let replaces = self.plan.get(self.at).is_some_and(|(_, old)| old.is_some());
        let new = |id: &str| quoted(names::last_part(id));
        match &self.swap {
            Swap::NotYet if replaces => " The old file is still there.".into(),
            Swap::NotYet => String::new(),
            Swap::Beside(id, _) => format!(
                " The old file is still there. The new one is beside it as {}.",
                new(id)
            ),
            Swap::Alone(id, _) => format!(
                " The old file is in Trash. The new one is there as {}.",
                new(id)
            ),
        }
    }

    pub fn line(&self) -> String {
        match (self.phase, self.files.len()) {
            (_, 0) => "Preparing files".into(),
            (Phase::Keep, 1) => format!("Uploading {}", quoted(&self.plan[0].0)),
            (Phase::Keep, many) => {
                let now = self.at.min(many - 1);
                format!(
                    "Uploading {} of {many}: {}",
                    now + 1,
                    quoted(&self.plan[now].0)
                )
            }
            (_, many) => format!("Preparing {}", count(many, "file")),
        }
    }

    pub fn bytes(&self) -> (u64, u64) {
        let sum = |files: &[FileRef]| files.iter().map(|file| file.size).sum();
        (
            sum(&self.files[..self.at.min(self.files.len())]),
            sum(&self.files),
        )
    }
}

/// Several objects, or a folder, on the way into one file for a download.
#[derive(Debug)]
pub struct Pack {
    pub items: Vec<Item>,
    pub zip: bool,
    pub press: Option<u64>,
    pub task: Option<u64>,
    /// This Home packs only into the folder itself.
    pub beside: bool,
}

/// A file on its way out: to the person's device, or to a place in Library
/// that Home asks them for.
#[derive(Debug)]
pub struct Save {
    pub from: Source,
    pub press: Option<u64>,
    pub to_device: bool,
    pub number: Option<u64>,
    pub at: u64,
    pub file: Option<FileRef>,
    /// Said beside the end.
    pub note: String,
}

#[derive(Debug)]
pub enum Source {
    Library(Item),
    /// The file is in `Save::file` already.
    Given,
}

impl Save {
    pub fn of(from: Source, file: Option<FileRef>, press: Option<u64>) -> Self {
        Self {
            from,
            press,
            to_device: true,
            number: None,
            at: 0,
            file,
            note: String::new(),
        }
    }

    pub fn name(&self) -> &str {
        match (&self.file, &self.from) {
            (Some(file), _) => &file.name,
            (None, Source::Library(item)) => &item.name,
            (None, Source::Given) => "file",
        }
    }
}

/// A picture or a text in front of the window.
#[derive(Debug)]
pub struct Preview {
    pub object: Object,
    pub file: Option<FileRef>,
    pub bytes: Vec<u8>,
}

impl Preview {
    /// A longer text is for an app.
    pub const MOST: u64 = 1024 * 1024;
}
