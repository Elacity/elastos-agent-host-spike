//! One window of Library: where it stands, what is chosen, and what lies in
//! front of it.

use std::collections::BTreeSet;

use elastos_capsule_os::v3::words::MAX_CHOSEN;
use elastos_capsule_os::v3::Tone;

use crate::find::Found;
use crate::folder::SortBy;
use crate::folder::{Folder, View};
use crate::names;
use crate::object::{is_photos, Item, Object, Sharing};
use crate::work::Since;

/// What the person sees in the line for messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    pub tone: Tone,
}

/// What to do as soon as the folder is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum After {
    Properties(String),
    /// As a press on it does.
    Open(String),
    Download(String),
    EmptyTrash,
    /// Choose this one and bring it into view.
    Show(String),
}

#[derive(Debug, Default)]
pub struct Window {
    /// The address of the open folder. Empty until Home told the places.
    pub here: String,
    /// Another number each time that a window comes to a folder.
    pub visit: u64,
    /// Home has finished listing this folder, including an empty one.
    pub listed: bool,
    /// The open folder itself, when Library knows it.
    pub own: Option<Object>,
    pub back: Vec<String>,
    pub ahead: Vec<String>,
    pub view: View,
    pub tiles: bool,
    pub searching: bool,
    /// What Home found for the words in all places.
    pub found: Found,
    /// Of photos: each month, and the place of its first one in the list.
    pub months: Vec<(String, usize)>,
    pub folder: Folder,
    pub chosen: BTreeSet<u64>,
    /// Another number each time that Library itself chose something else. What the
    /// person chooses comes here in the order in which they did it.
    pub choice: u64,
    /// How much of the folder is here, and of how much.
    pub loading: Option<(usize, usize)>,
    /// How many are in the folder when not all are shown.
    pub more_than_shown: Option<usize>,
    /// Home could not say which documents here are published.
    pub unsure: bool,
    /// Why the folder cannot be shown.
    pub trouble: Option<String>,
    pub said: Option<Said>,
    /// Everything that did not go, when the line for messages names only some.
    pub did_not_go: Vec<(String, String)>,
    pub dialog: Option<Dialog>,
    /// Another number for each question or answer that a person's press brought. Two
    /// can have the same words, and a yes is for the one that stood there.
    pub asked: u64,
    /// With what the person had done here when they asked for it.
    pub after: Option<(After, Since)>,
    /// The row to bring into view, for one version of the list.
    pub show: Option<(u64, u32)>,
    /// On a phone: the places are in front, not the files.
    pub places_in_front: bool,
    pub looked_at: bool,
    /// Something changed while nobody looked.
    pub stale: bool,
    /// The field that gets the keyboard, and whether it was drawn since.
    pub focus: Option<(&'static str, bool)>,
    /// How much the person has done here so far.
    pub since: Since,
    /// The name of the open folder. Empty until Library asked for it.
    pub title: String,
    /// Home is still looking for photos, so none here does not mean none.
    pub looking: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Naming {
    /// In this folder, whatever stands in the window by then.
    Folder(String),
    Text(String),
    Rename(Item),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dialog {
    Name {
        what: Naming,
        value: String,
        problem: String,
        /// The work that asks Home for it; the answer is under way.
        busy: Option<u32>,
    },
    /// New files would take names that are there.
    SameName {
        job: u32,
        names: Vec<String>,
        /// Whether Trash takes all of the old ones.
        replace: bool,
        /// Why not all of them, when a person can do something about it.
        why: &'static str,
    },
    /// Library does not show this file, and says why.
    Download {
        object: Object,
        why: &'static str,
    },
    /// Creator lists this file for sale. What that means comes first.
    Protect(Box<Object>),
    /// Every file of an upload under way, with what became of it so far.
    Files(u32),
    /// What did not go, each with its reason.
    Lines {
        title: String,
        lines: Vec<(String, String)>,
    },
    /// With `details` also the exact address and content ID.
    Properties {
        object: Box<Object>,
        details: bool,
    },
    Preview {
        object: Box<Object>,
        shows: Shows,
    },
    /// How protected content is kept and shared.
    Status {
        name: String,
        lines: Vec<Told>,
    },
    /// A file that somebody shared in a chat.
    Shared {
        name: String,
        size: Option<u64>,
        /// Its `elastos://` address. Home has the file already.
        link: String,
    },
}

/// One line about something: words, or a point in time that Home writes out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub label: String,
    pub value: String,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shows {
    Picture(String),
    /// One of the photos, large. Home draws it.
    Photo,
    /// Home holds the text. `whole` is false while it is on its way there.
    Text {
        whole: bool,
    },
}

impl Window {
    pub fn at(here: &str) -> Self {
        Self {
            here: here.into(),
            looked_at: true,
            ..Self::default()
        }
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.did_not_go.clear();
        self.said = Some(Said {
            text: text.into(),
            tone: Tone::Neutral,
        });
    }

    /// What was said is about something that is over.
    pub fn hush(&mut self) {
        self.said = None;
        self.did_not_go.clear();
    }

    pub fn complain(&mut self, text: impl Into<String>) {
        self.did_not_go.clear();
        self.said = Some(Said {
            text: text.into(),
            tone: Tone::Bad,
        });
    }

    /// What stands in front of the window is about one thing. When that is no
    /// longer there, neither is what a person could do with it. A name that
    /// they are writing stays, and they hear why it goes nowhere.
    pub fn let_go_of_missing(&mut self) {
        let photos = self.photos();
        let there = |id: &str| {
            let elsewhere =
                (!photos && names::parent(id) != self.here) || self.more_than_shown.is_some();
            elsewhere || self.folder.has(id)
        };
        let gone = match &mut self.dialog {
            Some(Dialog::Name {
                what: Naming::Rename(item),
                problem,
                busy,
                ..
            }) => {
                if busy.is_none() && !there(&item.id) {
                    *problem = "It is no longer there.".into();
                }
                return;
            }
            Some(Dialog::Download { object, .. }) => object,
            Some(
                Dialog::Protect(object)
                | Dialog::Properties { object, .. }
                | Dialog::Preview { object, .. },
            ) => object,
            _ => return,
        };
        if !there(&gone.id) {
            let said = format!("{} is no longer there.", names::quoted(&gone.name));
            self.dialog = None;
            self.say(said);
        }
    }

    /// The answer to this work is here. Only its own dialog goes: the person can
    /// be writing the next name by now.
    pub fn name_answered(&mut self, job: u32) {
        if matches!(self.dialog, Some(Dialog::Name { busy, .. }) if busy == Some(job)) {
            self.dialog = None;
        }
    }

    /// The person pressed on something else before the answer to an older press
    /// stood in front of them. It goes. What they write or are asked stays.
    pub fn let_go_of_answers(&mut self) {
        let answers = matches!(
            self.dialog,
            Some(
                Dialog::Properties { .. }
                    | Dialog::Status { .. }
                    | Dialog::Preview { .. }
                    | Dialog::Download { .. }
            )
        );
        if answers {
            self.dialog = None;
        }
    }

    /// The question is about what the person pressed last.
    pub fn ask(&mut self, dialog: Dialog) {
        if self.dialog.as_ref() != Some(&dialog) {
            self.asked += 1;
            self.dialog = Some(dialog);
        }
    }

    /// Shows what Home has answered. An older answer makes room. What the person
    /// writes or is asked by then stays until they are done with it.
    pub fn put_front(&mut self, dialog: Dialog) {
        if self.dialog.as_ref() != Some(&dialog) {
            self.let_go_of_answers();
        }
        if self.dialog.is_none() {
            self.ask(dialog);
        }
    }

    /// Whether the question about the names of this upload stands in front.
    pub fn asks_names_for(&self, upload: u32) -> bool {
        matches!(self.dialog, Some(Dialog::SameName { job, .. }) if job == upload)
    }

    pub fn photos(&self) -> bool {
        is_photos(&self.here)
    }

    /// Photos stand as pictures, the newest first. The person's own order is
    /// that of the folders, and it is there again when they go back.
    pub fn arrange(&mut self) {
        let words = self.view.search.trim();
        let found = !words.is_empty() && self.found.words == words;
        self.folder.found(match words.is_empty() || self.photos() {
            true => &[],
            false => &self.found.objects,
        });
        match self.photos() {
            true => {
                let view = View {
                    sort: SortBy::Modified,
                    down: true,
                    ..self.view.clone()
                };
                self.folder.arrange(&view, false)
            }
            false => self.folder.arrange(&self.view, found),
        }
        self.release();
    }

    /// The same for what the search found in other folders.
    pub fn found_unsure(&self) -> bool {
        let words = self.view.search.trim();
        let mut found = self.found.objects.iter();
        !words.is_empty() && found.any(|object| object.sharing == Sharing::Unknown)
    }

    /// Home has unpublished these.
    pub fn unpublished(&mut self, ids: &[String]) {
        let here = |object: &&Object| ids.iter().any(|id| **id == *object.id);
        let mut gone: Vec<_> = self.folder.all().iter().filter(here).cloned().collect();
        gone.iter_mut().for_each(Object::unpublished);
        self.found
            .objects
            .iter_mut()
            .filter(|object| here(&&**object))
            .for_each(Object::unpublished);
        self.folder.renew(gone);
        self.arrange();
    }

    pub fn as_tiles(&self) -> bool {
        self.tiles || self.photos()
    }

    /// The photo before the one that is large, or the one after it.
    pub fn beside(&self, id: &str, later: bool) -> Option<&Object> {
        let (mut place, _) = self.folder.row_of(id)?;
        loop {
            place = match later {
                true => place + 1,
                false => place.checked_sub(1)?,
            };
            let (_, object) = self.folder.part(place, 1).next()?;
            // A folder holds other things between its photos.
            if self.photos() || object.media_type.starts_with("image/") {
                return Some(object);
            }
        }
    }

    /// The chosen rows that the screen names. It names at most
    /// [`MAX_CHOSEN`]. When more are chosen, one place stays free, so Home can
    /// say which other row the person adds or takes away.
    pub fn named(&self) -> impl Iterator<Item = u64> + '_ {
        let most = match self.chosen.len() > MAX_CHOSEN {
            true => MAX_CHOSEN - 1,
            false => MAX_CHOSEN,
        };
        let rows = self.folder.rows();
        rows.filter(|row| self.chosen.contains(row)).take(most)
    }

    /// Whether this row is chosen and the screen cannot name it. Then the row
    /// says so itself.
    pub fn unnamed(&self) -> BTreeSet<u64> {
        if self.chosen.len() <= MAX_CHOSEN {
            return BTreeSet::new();
        }
        let named: BTreeSet<u64> = self.named().collect();
        self.chosen.difference(&named).copied().collect()
    }

    /// The person chose these. Each choice of their hand comes through here and
    /// is counted, also the one of nothing.
    pub fn choose(&mut self, rows: BTreeSet<u64>) {
        if self.chosen == rows {
            return;
        }
        if self.chosen.len().max(rows.len()) > MAX_CHOSEN {
            self.folder.say_anew();
        }
        self.chosen = rows;
        self.since.picks += 1;
    }

    /// Home says which rows are chosen, as far as it knows them. One row more
    /// or less is that row, and all the others stay as they are.
    pub fn told_chosen(&mut self, rows: BTreeSet<u64>) {
        let named: BTreeSet<u64> = self.named().collect();
        let mut changed = named.symmetric_difference(&rows).copied();
        let rows = match (
            named.len() < self.chosen.len(),
            changed.next(),
            changed.next(),
        ) {
            (true, None, _) => return,
            (true, Some(row), None) => {
                let mut all = self.chosen.clone();
                if !all.remove(&row) {
                    all.insert(row);
                }
                all
            }
            _ => rows,
        };
        let before = self.since.picks;
        self.choose(rows);
        self.release();
        if self.since.picks != before {
            self.let_go_of_answers();
        }
    }

    /// Only what the person can see stays chosen.
    pub fn release(&mut self) {
        let folder = &self.folder;
        self.chosen.retain(|row| folder.object(*row).is_some());
    }

    /// The chosen ones of which only the search told so far.
    pub fn hints(&self) -> Vec<String> {
        let chosen = self.folder.objects(&self.chosen);
        let hints = chosen.filter(|object| object.is_hint());
        hints.map(|object| object.id.to_string()).collect()
    }

    pub fn chosen(&self) -> Vec<Object> {
        self.folder.objects(&self.chosen).cloned().collect()
    }

    /// Whether Library may choose for the person what they asked for then. The
    /// choice is theirs: it changes by their hand, or when its row is gone. So
    /// that was the last thing they did here, or nothing is chosen and they have
    /// not chosen since. Nothing is a choice too when they let go of one.
    fn may_choose(&self, since: Since) -> bool {
        self.since == since || (self.chosen.is_empty() && self.since.picks == since.picks)
    }

    /// Choose this object when the list is there, if that still holds then.
    pub fn show_later(&mut self, id: Option<String>, since: Since) {
        if self.may_choose(since) {
            self.after = id.map(|id| (After::Show(id), since));
        }
    }

    /// Choose this object, which was asked for then, and bring it into view. Who
    /// has chosen something else keeps that. Says whether it is in the list.
    pub fn show(&mut self, id: &str, since: Since) -> bool {
        let Some((place, row)) = self.folder.row_of(id) else {
            return false;
        };
        if self.may_choose(since) {
            let chosen = BTreeSet::from([row]);
            self.choice += u64::from(self.chosen != chosen);
            self.chosen = chosen;
            self.show = Some((self.folder.version, place as u32));
        }
        true
    }
}
