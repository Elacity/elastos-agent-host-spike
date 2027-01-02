//! What Chat knows and what it does next.
//!
//! This part has no clock, no screen and no way to Home. It hears what a
//! person did and what Home answered, and says what to do as a list of
//! [`Act`]s. `view.rs` draws it, and `lib.rs` carries the acts out.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use elastos_frame_rules::v3::{
    Dropped, Ending, Event, FileRef, FormValue, Happening, NewFile, Target, Value as Entry,
    WindowWidth, PICTURE_TYPES,
};
use serde_json::{json, Value};

use crate::facts::{self, Access, Attached, Hit, Keyed, Message, News, No, Person, Quiet, SHARED};
use crate::list::{Came, Do, List};
use crate::text::{is_bare_profile_did, split_text_links, TextSegment};
use crate::words::{theirs, Words};

mod drafts;
#[cfg(test)]
pub(crate) use drafts::told;
mod friend;
mod hears;
mod media;
mod messages;
mod out;
mod shared;

pub use friend::{Found, Hours, Looks};
use media::Pictures;
pub use media::{Saving, Shows};
pub use out::{Answered, Bringing, Post, Put, Step, Tray};
pub use shared::{leads, Leads, Shared};

/// Files that Chat takes, in the room of a Home and in Community.
const FILE_MAX: u64 = 8 * 1024 * 1024;
/// A message to all, in characters, and one to a contact, in bytes.
pub const SHARED_TEXT_MAX: usize = 2_000;
pub const DIRECT_TEXT_MAX: usize = 8 * 1024;
/// Photos and files that go with one message to a contact, and how large each
/// may be.
const FILES_IN_MESSAGE: usize = 10;
/// Conversations that a window showed before, whose form can still be on the way.
const MOST_OLD_NUMBERS: usize = 256;
const FRIEND_FILE_MAX: u64 = 100_000_000;
/// The longest pause before the app asks Home again after no answer.
const PAUSE_MAX_MS: u64 = 10_000;
/// How often a picture is tried that did not come.
const TRIES: u32 = 6;
/// How long a part of a file waits when Home had too many in this minute.
const BUSY_PAUSE_MS: u64 = 2_000;
/// Whoever goes through the list with the keys has not read each conversation
/// on the way. The one where they stop counts as read.
const SETTLE_MS: u64 = 1_000;
/// Pictures that Home holds for the messages in view.
const PICTURES_MAX: usize = 60;
const PICTURES_BYTES: u64 = 48 * 1024 * 1024;

pub const OVER: &str = "Close Chat and open it again.";
const NO_LONGER_THERE: &str =
    "That conversation is no longer available. Choose another conversation.";
const ONE_FILE: &str = "Chat takes one file at a time. The first one was taken.";
const EMPTY_FILE: &str = "Empty files can't be sent.";
const LARGE_FILE: &str = "Choose a file of 8 MB or less.";
const LOOK_ONLY: &str = "You can read here, and not change anything.";
const EXPIRED: &str = "The 24-hour delivery window ended. Delivery is unconfirmed. Send again \
    creates a new message.";
const NOT_TRIED: &str = "The original message is unavailable to retry. Delivery is unconfirmed. \
    Send again creates a new message.";

/// The lists that a screen can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Which {
    Chats,
    People,
    Talk,
    /// Messages with the words above the list, in all conversations.
    Found,
    /// The same in the open conversation.
    Hits,
    Waiting,
    Guests,
    Members,
    Invites,
}

impl Which {
    pub const ALL: [Self; 9] = [
        Self::Chats,
        Self::People,
        Self::Talk,
        Self::Found,
        Self::Hits,
        Self::Waiting,
        Self::Guests,
        Self::Members,
        Self::Invites,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::People => "people-list",
            // With the number of its conversation behind it.
            Self::Talk => "messages",
            Self::Found => "found",
            Self::Hits => "hits",
            Self::Waiting => "waiting",
            Self::Guests => "guests",
            Self::Members => "members",
            Self::Invites => "invites",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        if id.starts_with("messages-") {
            return Some(Self::Talk);
        }
        Self::ALL.into_iter().find(|which| which.id() == id)
    }
}

/// Which question an answer belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    News(u64),
    Rows {
        list: ListName,
        block: u32,
        more: u32,
    },
    Send(String),
    Unsent,
    KeepText(String),
    Find {
        window: Option<u32>,
        turn: u64,
    },
    Place {
        window: u32,
        talk: String,
        key: String,
    },
    MarkUnread {
        window: u32,
        talk: String,
        key: String,
    },
    Delete {
        window: u32,
        talk: String,
        key: String,
    },
    QuietHours {
        window: u32,
    },
    AddContact {
        window: u32,
        person: Option<String>,
    },
    PersonId {
        window: u32,
        press: u64,
        person: Option<String>,
    },
    /// The card of somebody who is further down in the list.
    Person {
        window: u32,
        person: String,
    },
    ShowMe {
        window: u32,
        press: Option<u64>,
    },
    Access,
    AccessDone {
        window: u32,
    },
    FileLook(u64),
    FileStart(u64),
    FilePart(u64),
    FileSend {
        window: u32,
    },
    FilePost(u64),
    FriendFile(u64),
    FileKeep {
        window: u32,
        press: u64,
    },
    SharedLook {
        window: u32,
        link: String,
    },
    SharedGet {
        window: u32,
        link: String,
        press: Option<u64>,
    },
    Picture,
    SavePart(u64),
    Nothing,
}

impl What {
    /// The same question, whichever press it came from.
    pub fn is_the_same_as(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::SharedGet { window, link, .. },
                Self::SharedGet {
                    window: of,
                    link: to,
                    ..
                },
            ) => window == of && link == to,
            _ => self == other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListName {
    Chats { find: String },
    People,
    Talk(String),
}

/// What to do now, in this order.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Ask Home. A `long` question can take more than a moment, so the screen
    /// goes on meanwhile.
    Ask {
        what: What,
        operation: &'static str,
        params: Value,
        long: bool,
    },
    /// The question for news no longer fits what is on the screen.
    StopNews,
    /// Nobody waits for this answer any more.
    Stop(What),
    /// Give the screen a block of a list.
    Tell {
        window: u32,
        which: Which,
        block: u32,
    },
    OpenWindow {
        window: u32,
        talk: String,
    },
    /// The keyboard goes to the message field.
    Write(u32),
    /// The keyboard goes to this field.
    Focus(u32, &'static str),
    Copy {
        window: u32,
        press: u64,
        text: String,
    },
    OpenApp {
        window: u32,
        press: u64,
        app: &'static str,
        start: Value,
        /// What the person reads when Home no longer opens it for this press,
        /// in place of Home's own words.
        otherwise: Option<&'static str>,
    },
    Badge(u32),
    ReadFile {
        number: u64,
        grant: String,
        from: u64,
        max: u32,
    },
    PutPicture {
        name: String,
        media_type: String,
        bytes: Vec<u8>,
    },
    ForgetPicture(String),
    StartSave {
        press: u64,
        file: NewFile,
    },
    PutSave {
        save: u64,
        from: u64,
        part: Vec<u8>,
    },
    CancelSave(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Talk,
    People,
    Access,
}

impl Page {
    pub fn id(self) -> &'static str {
        match self {
            Self::Talk => "talk",
            Self::People => "people",
            Self::Access => "access",
        }
    }
}

/// Something in front of a window.
#[derive(Clone, Debug, PartialEq)]
pub enum Front {
    Person {
        person: Person,
        busy: bool,
        said: String,
    },
    Shared(Shared),
    /// Everything that one message leads to.
    Leads(Message),
    /// The photos and files of one message.
    Files {
        message: Message,
    },
    Picture(Shows),
    Delete(Message),
    /// What became of a message.
    State(Message),
    Quiet(Hours),
    /// How long messages stay.
    Keeps,
    RemoveGuest {
        id: String,
        name: String,
    },
}

impl Front {
    fn is_shared(&self, link: &str) -> bool {
        matches!(self, Self::Shared(shared) if shared.link == link)
    }

    fn is_busy(&self) -> bool {
        matches!(self, Self::Quiet(hours) if hours.busy)
    }

    /// The card of this person, as Home names them.
    fn is_of(&self, wanted: &Option<String>) -> bool {
        matches!(self, Self::Person { person, .. } if person.person == *wanted)
    }
}

#[derive(Debug, Default)]
pub struct Window {
    pub talk: Option<String>,
    /// A phone shows the conversation, and not the list.
    pub main: bool,
    pub page: Page,
    pub visible: bool,
    pub width: Option<WindowWidth>,
    pub said: String,
    pub front: Option<Front>,
    /// Another number for each question that came in front. Two can have the same
    /// words, and a yes is for the one that stood there.
    pub asked: u64,
    /// A late answer belongs with the conversation the person left.
    waiting_words: BTreeMap<String, String>,
    /// What the person has written and not sent, by conversation.
    pub drafts: BTreeMap<String, (u64, String)>,
    /// What had no room in the field beside the rest. It comes when the field is
    /// empty, the first one first.
    more: BTreeMap<String, Vec<String>>,
    recoveries: BTreeMap<String, messages::Recovery>,
    /// Conversations in whose field a press of Send left words.
    unsent: BTreeSet<String>,
    /// What goes with the next message to a contact, by conversation.
    pub trays: BTreeMap<String, Tray>,
    /// The words that somebody looks for in the open conversation.
    pub search: Option<Found>,
    /// They sent a message. This window goes to it when it is in the list.
    follows: bool,
    /// The message that this window goes to, until Home has said where it is.
    seeks: Option<String>,
    /// The first message that was unread when this conversation was opened.
    pub new_from: Option<String>,
    /// The message that a search or an answer led to.
    pub found: Option<String>,
    /// Home has not said yet what was unread in the conversation.
    opens: bool,
    /// They opened the conversation, and Home has not heard so yet. It is said
    /// once: what somebody marks as unread later stays so, also when this
    /// window goes on showing it.
    opened: bool,
    /// Milliseconds until a conversation that the keys came to counts as read.
    settles: Option<u64>,
    /// The version of the open conversation that shows this row.
    shows: Option<(u64, Option<u32>)>,
    /// The messages of this window that show their pictures: the most recent
    /// request, with the whole of its blocks. Home gets those at once and asks
    /// only for rows that it lacks, so nobody asks for a new message whose
    /// block is there.
    pictures: std::ops::Range<u32>,
}

impl Window {
    pub fn phone(&self) -> bool {
        self.width == Some(WindowWidth::Compact)
    }

    /// The person has this conversation in front of them.
    fn looks(&self) -> bool {
        self.visible
            && self.page == Page::Talk
            && self.settles.is_none()
            && (self.main || !self.phone())
    }

    /// The person goes away from the open conversation. What they wrote there
    /// stays with it.
    fn leave(&mut self) {
        self.talk = None;
        self.new_from = None;
        self.found = None;
        self.search = None;
        self.shows = None;
        self.follows = false;
        self.settles = None;
        self.opened = false;
        self.pictures = 0..0;
    }

    pub fn draft(&self) -> &str {
        let talk = self.talk.as_deref().unwrap_or_default();
        self.drafts.get(talk).map_or("", |(_, text)| text.as_str())
    }

    fn clear_sent(&mut self, talk: &str, revision: u64) {
        if self.drafts.get(talk).is_some_and(|(at, _)| *at == revision) {
            self.drafts.remove(talk);
        }
    }

    /// What goes along with the words as the person sees it now.
    fn beside(&self, talk: &str) -> messages::Beside {
        let Some(tray) = self.trays.get(talk) else {
            return messages::Beside::default();
        };
        let answers = tray.answers.as_ref().map(|it| it.message.clone());
        (answers, tray.files.iter().map(|it| it.number).collect())
    }

    /// What was pressed here and waits, then what stands in the field, and what
    /// has no room there yet.
    fn texts<'a>(&'a self, talk: &str) -> impl Iterator<Item = &'a str> + 'a {
        let draft = self.drafts.get(talk);
        let waits = self.trays.get(talk).into_iter().flat_map(|it| &it.sends);
        let waits = waits.filter(move |send| draft.is_none_or(|(at, _)| *at != send.revision));
        let waits = waits.map(|send| send.text.as_str());
        let field = draft.map(|(_, text)| text.as_str());
        waits.chain(field).chain(self.waits_for_room(talk))
    }

    fn waits_for_room<'a>(&'a self, talk: &str) -> impl Iterator<Item = &'a str> + 'a {
        self.more.get(talk).into_iter().flatten().map(|it| &**it)
    }

    fn words_in(&self, talk: &str) -> &str {
        self.drafts.get(talk).map_or("", |(_, text)| text.trim())
    }

    /// An uncertain message is here, and nothing beside the words has changed.
    fn may_retry(&self, talk: &str) -> bool {
        let retry = self.recoveries.get(talk);
        retry.is_some_and(|retry| retry.beside == self.beside(talk))
    }

    /// What went with a message that Home has taken. What was put there since
    /// stays for the next one.
    fn clear_tray(&mut self, talk: &str, sent: &Intent) {
        let Some(tray) = self.trays.get_mut(talk) else {
            return;
        };
        let gone = |file: &Put| file.kept.as_ref().is_some_and(|id| sent.files.contains(id));
        tray.files.retain(|file| !gone(file));
        let answered = |it: &mut Answered| Some(&it.message) == sent.answers.as_ref();
        tray.answers.take_if(answered);
        if *tray == Tray::default() {
            self.trays.remove(talk);
        }
    }
}

/// Everything that makes a message the same one.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Intent {
    text: String,
    answers: Option<String>,
    files: Vec<String>,
}

impl Intent {
    fn words(text: &str) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// It is these words and nothing else.
    fn is(&self, words: &str) -> bool {
        *self == Self::words(words)
    }

    fn in_short(&self) -> String {
        match (self.text.is_empty(), self.files.len()) {
            (true, count) => crate::facts::files(count),
            (false, _) => self.text.clone(),
        }
    }
}

/// A retry belongs to the draft's window or to a specific message in history.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Attempt {
    Draft(u32, String, Intent),
    Message(String),
}

impl Attempt {
    /// A message went from this field. Only what stands there now can be tried again.
    fn is_over(&self, window: u32, talk: &str, field: &str) -> bool {
        matches!(self, Attempt::Draft(of, place, intent)
            if *of == window && place == talk && (field.is_empty() || intent.text != field))
    }
}

/// Something that waits for its time.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Later {
    /// The next part of the file with this number.
    ReadPart(u64),
    /// The next part for the save with this number.
    SavePart(u64),
    Picture(String),
    /// The text of this conversation, which Home did not keep.
    KeepText(String),
}

/// A message on its way to Home.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sending {
    request: String,
    /// Where Send was pressed.
    window: u32,
    talk: String,
    intent: Intent,
    /// Window and revision of a submitted draft. History actions have neither.
    draft: Option<(u32, u64)>,
    /// The message that is tried again, or whose text is sent once more.
    of: Option<String>,
    retry: bool,
    /// Home's rows showed this draft before Home answered its send.
    shown: bool,
}

#[derive(Debug)]
pub struct Chat {
    pub news: Option<News>,
    pub chats: List<facts::Chat>,
    pub people: List<Person>,
    pub talks: BTreeMap<String, List<Message>>,
    pub windows: BTreeMap<u32, Window>,
    /// Nothing can be shown until this ends.
    pub trouble: String,
    /// Home did not answer lately. What is on the screen may be old.
    pub silent: bool,
    pub may_write: bool,
    pub find: String,
    /// There is somebody to write to, or there was, whatever the list shows.
    pub has_people: bool,
    /// The messages that have the words of `find`.
    pub found: Found,
    pub access: Option<Access>,
    pub access_version: u64,
    /// A file for Community, by the window that chose it.
    pub posts: BTreeMap<u32, Post>,
    pub bringing: Option<Bringing>,
    /// Files that wait until the one before them is there.
    line: VecDeque<Bringing>,
    /// What waits for its time, in milliseconds from now.
    later: Vec<(u64, Later)>,
    /// What Home keeps of the texts that were not sent. `None` until it said
    /// what an earlier run left.
    kept: Option<BTreeMap<String, crate::facts::Unsent>>,
    /// Conversations whose text Home did not keep as it stands now, and how
    /// often Chat has tried.
    unkept: BTreeMap<String, usize>,
    asks_unsent: bool,
    /// Home did not say what an earlier run left, so nothing is kept yet.
    unsent_failed: bool,
    /// Messages that Home has taken and that its news do not show yet: their
    /// conversation, their name and what they say.
    pub taken: Vec<(String, String, String)>,
    /// A number for each conversation that is open, for the names on the screen.
    numbers: BTreeMap<String, u64>,
    /// Those that a window showed before, by their number.
    pub old_numbers: BTreeMap<u64, String>,
    /// The window where somebody did something last.
    recent: u32,
    pub saving: Option<Saving>,
    /// The sentences of Chat in the language of its person.
    pub words: Words,
    language: String,
    /// Random, so that no other run gives a message the same name.
    pub names: String,
    counted: u64,
    version: u64,
    draft_revision: u64,
    asking: Option<u64>,
    /// A conversation is open that Home has said nothing of yet.
    wants_all: bool,
    failures: u32,
    /// Milliseconds until this app asks for news again.
    pause: Option<u64>,
    sending: Vec<Sending>,
    /// Requests that Home may have got: the same text goes under the same name.
    unsure: BTreeMap<Attempt, String>,
    /// Messages that cannot be tried again, with the reason.
    ended: BTreeMap<String, &'static str>,
    /// Messages that the person tried again, and when Home did it.
    tried: BTreeMap<String, Option<u64>>,
    /// The versions of conversations that open at their newest message, and
    /// the place of it. The place stays when more messages come: Home follows
    /// them for a person who is at the end, and leaves one who reads above.
    to_end: BTreeMap<String, (u64, Option<u32>)>,
    pictures: Pictures,
    badge: u32,
    acts: Vec<Act>,
}

impl Chat {
    pub fn new() -> Self {
        let mut windows = BTreeMap::new();
        // Nothing counts as read before the person has chosen it.
        let first = Window {
            visible: true,
            ..Window::default()
        };
        windows.insert(0, first);
        let mut chat = Self {
            news: None,
            chats: List::new(1),
            people: List::new(2),
            talks: BTreeMap::new(),
            windows,
            trouble: String::new(),
            silent: false,
            may_write: false,
            find: String::new(),
            has_people: false,
            found: Found::default(),
            access: None,
            access_version: 3,
            posts: BTreeMap::new(),
            bringing: None,
            line: VecDeque::new(),
            later: Vec::new(),
            kept: None,
            unkept: BTreeMap::new(),
            asks_unsent: false,
            unsent_failed: false,
            taken: Vec::new(),
            numbers: BTreeMap::new(),
            old_numbers: BTreeMap::new(),
            recent: 0,
            saving: None,
            words: Words::default(),
            language: String::new(),
            names: String::new(),
            counted: 0,
            version: 3,
            draft_revision: 0,
            asking: None,
            wants_all: false,
            failures: 0,
            pause: None,
            sending: Vec::new(),
            unsure: BTreeMap::new(),
            ended: BTreeMap::new(),
            tried: BTreeMap::new(),
            to_end: BTreeMap::new(),
            pictures: Pictures::default(),
            badge: 0,
            acts: Vec::new(),
        };
        chat.keep_talks();
        chat
    }

    /// There is something to do that nobody has begun.
    pub fn has_acts(&self) -> bool {
        !self.acts.is_empty()
    }

    pub fn take_acts(&mut self) -> Vec<Act> {
        std::mem::take(&mut self.acts)
    }

    fn next_version(&mut self) -> u64 {
        self.version += 1;
        self.version
    }

    fn new_name(&mut self, kind: &str) -> String {
        self.counted += 1;
        format!("{kind}:{}{:08x}", self.names, self.counted)
    }

    fn next_number(&mut self) -> u64 {
        self.counted += 1;
        self.counted
    }

    fn number_of(&self, talk: &str) -> u64 {
        self.numbers.get(talk).copied().unwrap_or(0)
    }

    /// The list of messages of this conversation. Each has a list of its own,
    /// so nothing of the one before stands there while the next one comes.
    pub fn list_id(&self, talk: &str) -> String {
        format!("messages-{}", self.number_of(talk))
    }

    /// The part of the window that is about this conversation.
    pub fn main_id(&self, talk: &str) -> String {
        format!("main-{}", self.number_of(talk))
    }

    fn open_app(&mut self, window: u32, press: Option<u64>, app: &'static str, start: Value) {
        if let Some(press) = press {
            self.acts.push(Act::OpenApp {
                window,
                press,
                app,
                start,
                otherwise: None,
            });
        }
    }

    fn window(&mut self, window: u32) -> Option<&mut Window> {
        self.windows.get_mut(&window)
    }

    fn say(&mut self, window: u32, words: impl Into<String>) {
        if let Some(window) = self.window(window) {
            window.said = words.into();
        }
    }

    fn say_in(&mut self, window: u32, talk: &str, words: String) {
        if let Some(it) = self.window(window) {
            if it.talk.as_deref() == Some(talk) {
                it.said = words;
            } else {
                it.waiting_words.insert(talk.into(), words);
            }
        }
    }

    fn ask(&mut self, what: What, operation: &'static str, params: Value) {
        // The app may end right after the last letter. A part of a file is long,
        // so that between two of them the person is heard.
        let long = !matches!(what, What::Rows { .. } | What::KeepText(_));
        self.acts.push(Act::Ask {
            what,
            operation,
            params,
            long,
        });
    }

    pub fn community(&self) -> bool {
        self.news.as_ref().is_some_and(|news| news.community)
    }

    /// The conversation with this name.
    pub fn whose(&self, talk: &str) -> Option<&facts::Chat> {
        let open = self.news.as_ref().and_then(|news| news.open.get(talk));
        let known = open.and_then(Option::as_ref);
        known.or_else(|| self.chats.find(talk))
    }

    /// Whether the person can write in this conversation now, or why not.
    pub fn writes(&self, talk: &str) -> Result<(), &'static str> {
        if !self.may_write {
            return Err(LOOK_ONLY);
        }
        let Some(news) = &self.news else {
            return Err("");
        };
        if talk == SHARED {
            return match news.closed.is_none() && news.state.takes_messages() {
                true => Ok(()),
                false => Err(""),
            };
        }
        match self.whose(talk) {
            Some(chat) if chat.on_hold => Err("They have a new key. Confirm it in People first."),
            Some(chat) if chat.removed => {
                Err("You are no longer connected. Their messages stay here.")
            }
            _ => Ok(()),
        }
    }

    pub fn is_sending(&self, talk: &str) -> bool {
        self.sending.iter().any(|sending| sending.talk == talk)
    }

    // -- news ----------------------------------------------------------------

    /// Home allowed the app to ask. `may_write` is false for a visitor.
    pub fn opened(&mut self, may_write: bool) {
        self.may_write = may_write;
        self.trouble.clear();
        self.ask_for_unsent();
        self.ask_for_news();
        if !self.find.is_empty() {
            let words = std::mem::take(&mut self.find);
            self.look_for(words);
        }
    }

    /// Home did not allow it, so nothing can be shown.
    pub fn not_opened(&mut self, words: impl Into<String>) {
        self.trouble = words.into();
    }

    /// The start value: a conversation, when People or a message opened Chat, or
    /// words, when somebody looked for them in Home.
    pub fn started(&mut self, start: &Value) {
        let word = |name: &str, most: usize| {
            let word = start[name].as_str().unwrap_or_default().trim();
            (!word.is_empty() && word.len() <= most).then(|| word.to_string())
        };
        // Where the person is, and not where Chat began.
        let window = match self.windows.contains_key(&self.recent) {
            true => self.recent,
            false => 0,
        };
        if let Some(id) = word("conversation_id", 512) {
            let window = self.newest_window(&id).unwrap_or(window);
            self.open_talk(window, id);
            if self.windows.len() > 1 {
                // Focus the conversation pane, also when this talk was already open.
                self.acts.push(Act::Focus(window, "chat"));
            }
            if let Some(words) = word("words", 400) {
                self.open_search(window);
                self.search(window, words);
            }
        } else if let Some(words) = word("find", 512) {
            if let Some(it) = self.window(window) {
                it.main = false;
            }
            match self.may_ask() {
                true => self.look_for(words),
                // Home has not let Chat ask yet.
                false => self.find = words,
            }
        }
    }

    /// The window that has this conversation. When more than one shows it, that
    /// is the one that was opened last.
    pub(crate) fn newest_window(&self, talk: &str) -> Option<u32> {
        let mut windows = self.windows.iter().rev();
        let open = windows.find(|(_, it)| it.talk.as_deref() == Some(talk));
        open.map(|(window, _)| *window)
    }

    fn may_ask(&self) -> bool {
        self.news.is_some() || self.asking.is_some()
    }

    fn open_search(&mut self, window: u32) {
        if let Some(it) = self.window(window).filter(|it| it.talk.is_some()) {
            it.page = Page::Talk;
            it.search.get_or_insert_default();
        }
    }

    fn ask_for_news(&mut self) {
        if self.asking.take().is_some() {
            self.acts.push(Act::StopNews);
        }
        self.pause = None;
        if !self.trouble.is_empty() {
            return;
        }
        self.counted += 1;
        self.asking = Some(self.counted);
        let mut open: BTreeMap<&str, (bool, bool)> = BTreeMap::new();
        for window in self.windows.values() {
            if let Some(talk) = window.talk.as_deref() {
                let (looks, opened) = open.entry(talk).or_default();
                *looks |= window.looks();
                *opened |= window.opened && window.looks();
            }
        }
        let open: Vec<Value> = open
            .into_iter()
            .map(|(id, (looks, opened))| json!({ "id": id, "looks": looks, "opened": opened }))
            .collect();
        // Home answers at once for a conversation that nothing is known of,
        // also when it has not changed since Home last spoke of it.
        let known = self.news.as_ref().filter(|_| !self.wants_all);
        let seen = known.map(|news| news.seen.clone());
        let params = json!({ "seen": seen, "open": open, "find": self.find });
        self.ask(What::News(self.counted), "news", params);
    }

    fn take_news(&mut self, answer: Value) {
        // An answer is for the last question alone, so Home has heard it.
        for it in self.windows.values_mut().filter(|it| it.looks()) {
            it.opened = false;
        }
        // Home waited, and nothing changed since the picture that this app has.
        let unchanged = answer.get("chats").is_none();
        if unchanged && self.news.is_some() {
            self.ask_for_unsent();
            self.failures = 0;
            self.silent = false;
            return self.ask_for_news();
        }
        let Ok(news) = serde_json::from_value::<News>(answer) else {
            return self.no_news(No::silent());
        };
        self.failures = 0;
        self.silent = false;
        self.ask_for_unsent();
        if self.language != news.language {
            self.language.clone_from(&news.language);
            self.words = Words::of(&news.language);
            // What the screen has is in the language before.
            if self.news.is_some() {
                let version = self.next_version();
                self.chats.renew(version);
                self.people.renew(version);
                self.talks.values_mut().for_each(|it| it.renew(version));
                self.access_version = version;
                self.found.version = version;
                let searches = self
                    .windows
                    .values_mut()
                    .filter_map(|it| it.search.as_mut());
                searches.for_each(|it| it.version = version);
            }
        }
        let before = self.news.replace(news.clone());
        self.wants_all = false;
        let mut found = Vec::new();
        let mut version = self.version;
        let mut next = || {
            version += 1;
            version
        };
        // Home could not read them. What Chat knows is better than a gap.
        if !(news.chats_failed && self.chats.known) {
            for block in self.chats.news(news.chats.clone(), &mut next) {
                found.push((
                    ListName::Chats {
                        find: self.find.clone(),
                    },
                    block,
                ));
            }
        }
        for block in self.people.news(news.people.clone(), &mut next) {
            found.push((ListName::People, block));
        }
        for (id, parts) in &news.messages {
            let Some(list) = self.talks.get_mut(id) else {
                continue;
            };
            let had = list.total;
            for block in list.news(parts.clone(), &mut next) {
                found.push((ListName::Talk(id.clone()), block));
            }
            let newest = list.total.checked_sub(1);
            let here = self.windows.values_mut();
            let here = here.filter(|it| it.follows && it.talk.as_ref() == Some(id));
            for it in here.filter(|_| list.total > had) {
                it.follows = false;
                it.shows = Some((list.version, newest));
            }
            let opened = self.to_end.get_mut(id);
            let own = self.windows.values_mut().filter_map(|it| it.shows.as_mut());
            for (version, at) in opened.into_iter().chain(own) {
                if *version == list.version && at.is_none() {
                    *at = newest;
                }
            }
        }
        self.version = version;
        // Home's own rows have them now.
        self.taken
            .retain(|(talk, ..)| !news.messages.contains_key(talk));
        for (list, wanted) in found {
            self.do_for(list, wanted, None);
        }
        for window in self.windows.values_mut() {
            let gone = window
                .talk
                .as_ref()
                .is_some_and(|id| news.gone.contains(id));
            if gone {
                window.leave();
                window.main = false;
                window.said = NO_LONGER_THERE.into();
            }
        }
        if self.find.is_empty() && !news.chats_failed {
            self.has_people = news.chats.total > 1;
        }
        self.note_unread(&news);
        self.open_the_only_one(&news);
        if news.access.as_ref() != before.as_ref().and_then(|before| before.access.as_ref()) {
            match news.access {
                Some(_) => self.ask(What::Access, "access", json!({})),
                None => self.access = None,
            }
        }
        if !news.community && news.access.is_none() {
            self.access = None;
        }
        if let Some(unread) = news.unread.filter(|unread| *unread != self.badge) {
            self.badge = unread;
            self.acts.push(Act::Badge(unread.min(9_999)));
        }
        self.keep_talks();
        self.ask_for_news();
    }

    /// Where the person had stopped reading, for a conversation that they opened
    /// just now, or that got something while they were away from it.
    fn note_unread(&mut self, news: &News) {
        let mut again = Vec::new();
        for it in self.windows.values_mut() {
            let chat = it.talk.as_ref().and_then(|talk| news.open.get(talk));
            let Some(chat) = chat else {
                continue;
            };
            let first = chat.as_ref().and_then(|chat| chat.first_unread.clone());
            let opens = std::mem::take(&mut it.opens);
            let away = it.new_from.is_none() && !it.looks();
            if (opens || away) && it.new_from != first {
                again.extend(first.clone());
                it.new_from = first;
            }
        }
        for key in again {
            self.tell_again(&key);
        }
    }

    /// A Home without other people has one conversation. There is nothing to
    /// choose, and nothing in it is marked as read.
    fn open_the_only_one(&mut self, news: &News) {
        if news.community || !self.find.is_empty() || news.chats.total != 1 || news.chats_failed {
            return;
        }
        for it in self.windows.values_mut().filter(|it| it.talk.is_none()) {
            it.talk = Some(SHARED.into());
        }
    }

    fn no_news(&mut self, no: No) {
        self.asking = None;
        match no.code.as_str() {
            "denied" => self.trouble = OVER.into(),
            "visitor" => self.trouble = no.said(),
            // The app closes, and nobody reads this any more.
            "stopped" => {}
            _ => {
                self.failures += 1;
                self.silent = self.failures > 1;
                if self.news.is_none() {
                    self.silent = true;
                }
                let pause = PAUSE_MAX_MS.min(500 << self.failures.min(8));
                self.pause = Some(pause);
            }
        }
    }

    /// Whether something waits for its time.
    pub fn pauses(&self) -> bool {
        self.pause.is_some()
            || !self.later.is_empty()
            || self.windows.values().any(|it| it.settles.is_some())
    }

    /// So much of every pause is over.
    pub fn waited(&mut self, milliseconds: u64) {
        let mut due = Vec::new();
        self.later.retain_mut(|(left, what)| {
            *left = left.saturating_sub(milliseconds);
            if *left == 0 {
                due.push(what.clone());
            }
            *left > 0
        });
        for what in due {
            match what {
                Later::ReadPart(number) => self.read_part(number),
                Later::SavePart(number) => self.save_a_part(number),
                Later::Picture(file) => self.try_picture(&file),
                // Without a window there is no field, which is not an empty one.
                Later::KeepText(_) if self.windows.is_empty() => {}
                Later::KeepText(talk) => self.keep_text(&talk),
            }
        }
        let mut settled = false;
        for it in self.windows.values_mut() {
            let Some(left) = it.settles else {
                continue;
            };
            it.settles = left.checked_sub(milliseconds).filter(|left| *left > 0);
            settled |= it.settles.is_none();
        }
        match self.pause {
            Some(left) if left > milliseconds => self.pause = Some(left - milliseconds),
            Some(_) => self.ask_for_news(),
            None if settled => self.ask_for_news(),
            None => {}
        }
    }

    // -- lists ---------------------------------------------------------------

    /// Carries out what a list needs. Without a `window` it is for all windows
    /// that show the list.
    fn do_for(&mut self, list: ListName, wanted: Do, window: Option<u32>) {
        match wanted {
            Do::Read { block, more } => {
                let (name, find) = match &list {
                    ListName::Chats { find } => ("chats", find.as_str()),
                    ListName::People => ("people", ""),
                    ListName::Talk(id) => (id.as_str(), ""),
                };
                let params = json!({ "list": name, "block": block, "more": more, "find": find });
                self.ask(What::Rows { list, block, more }, "rows", params);
            }
            Do::Tell(block) => match window {
                Some(window) => {
                    let which = list.which();
                    self.acts.push(Act::Tell {
                        window,
                        which,
                        block,
                    });
                }
                None => self.tell(&list, block),
            },
        }
    }

    /// Gives a block to every window that shows this list.
    fn tell(&mut self, list: &ListName, block: u32) {
        let which = list.which();
        for (window, it) in &self.windows {
            let shows = match list {
                ListName::Talk(id) => it.talk.as_ref() == Some(id),
                ListName::Chats { .. } | ListName::People => true,
            };
            if shows {
                let window = *window;
                self.acts.push(Act::Tell {
                    window,
                    which,
                    block,
                });
            }
        }
    }

    /// The row of a message changed here and not at Home.
    fn tell_again(&mut self, key: &str) {
        let found = self.talks.iter().find_map(|(id, list)| {
            let block = list.told_block_of(key)?;
            Some((ListName::Talk(id.clone()), block))
        });
        if let Some((list, block)) = found {
            self.tell(&list, block);
        }
    }

    /// The screen of a window wants these rows of a list.
    pub fn wanted(&mut self, window: u32, id: &str, first: u32, count: u32) {
        let Some(which) = Which::named(id) else {
            return;
        };
        let (list, wanted) = match which {
            Which::Chats => {
                let find = self.find.clone();
                (ListName::Chats { find }, self.chats.want(first, count))
            }
            Which::People => (ListName::People, self.people.want(first, count)),
            Which::Talk => {
                let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
                let Some((id, list)) =
                    talk.and_then(|id| Some((id.clone(), self.talks.get_mut(&id)?)))
                else {
                    return;
                };
                if let Some(it) = self.windows.get_mut(&window) {
                    let mut now = list.in_blocks(first, count);
                    // A block after the ones in view: the one before it is
                    // still there, and its pictures may be on their way.
                    if !it.pictures.is_empty() && it.pictures.end == now.start {
                        let before = list.in_blocks(now.start - 1, 1).start;
                        now.start = before.max(it.pictures.start);
                    }
                    it.pictures = now;
                }
                (ListName::Talk(id), list.want(first, count))
            }
            // Short lists are here as a whole.
            Which::Found
            | Which::Hits
            | Which::Waiting
            | Which::Guests
            | Which::Members
            | Which::Invites => {
                let block = 0;
                self.acts.push(Act::Tell {
                    window,
                    which,
                    block,
                });
                return;
            }
        };
        for wanted in wanted {
            self.do_for(list.clone(), wanted, Some(window));
        }
    }

    fn rows_came(&mut self, list: ListName, block: u32, more: u32, answer: Result<Value, No>) {
        let failed = self.news.as_ref().is_some_and(|news| news.chats_failed);
        let other = matches!(list, ListName::Chats { .. }) && failed;
        let answer = answer.ok().filter(|answer| {
            // While Home cannot read the contacts, its list is not this one.
            answer["blocks"].is_array() && !(other && answer["total"] != self.chats.total)
        });
        let Some(answer) = answer else {
            self.not_read(&list, block, more);
            return;
        };
        let blocks = answer["blocks"].as_array().cloned().unwrap_or_default();
        let brought = blocks.len() as u32;
        for (at, found) in (block..).zip(blocks) {
            let mark = found["mark"].as_str().unwrap_or_default().to_string();
            let rows = found["rows"].clone();
            let mut version = self.version;
            let next = || {
                version += 1;
                version
            };
            let came = match &list {
                ListName::Chats { find } if *find != self.find => return,
                ListName::Chats { .. } => {
                    let rows = serde_json::from_value(rows).unwrap_or_default();
                    self.chats.came(at, mark, rows, next)
                }
                ListName::People => {
                    let rows = serde_json::from_value(rows).unwrap_or_default();
                    self.people.came(at, mark, rows, next)
                }
                ListName::Talk(id) => {
                    let rows: Vec<Message> = serde_json::from_value(rows).unwrap_or_default();
                    self.home_has(id, &rows);
                    let Some(list) = self.talks.get_mut(id) else {
                        return;
                    };
                    list.came(at, mark, rows, next)
                }
            };
            self.version = version;
            if came == Came::Changed {
                self.tell(&list, at);
            }
        }
        // One answer has room for so much. The rest is asked for again.
        if brought > more {
            return;
        }
        let (block, more) = (block + brought, more - brought);
        let total = match &list {
            ListName::Chats { .. } => self.chats.total,
            ListName::People => self.people.total,
            ListName::Talk(id) => self.talks.get(id).map_or(0, |list| list.total),
        };
        match brought == 0 || block >= total {
            true => self.not_read(&list, block, more),
            false => self.do_for(list, Do::Read { block, more }, None),
        }
    }

    /// These blocks did not come. The list asks again when the screen does.
    fn not_read(&mut self, list: &ListName, block: u32, more: u32) {
        match list {
            ListName::Chats { .. } => self.chats.failed(block, more),
            ListName::People => self.people.failed(block, more),
            ListName::Talk(id) => {
                if let Some(list) = self.talks.get_mut(id) {
                    list.failed(block, more);
                }
            }
        }
    }

    /// Why a message cannot be tried again.
    pub fn ended(&self, message: &Message) -> Option<&'static str> {
        let request = message.request.as_ref()?;
        let known = self.ended.get(request).copied();
        known.or_else(|| (message.state == "expired").then_some(EXPIRED))
    }

    /// Whether the person tried it again, and when, in seconds since 1970.
    pub fn tried_again(&self, message: &Message) -> Option<Option<u64>> {
        self.tried.get(message.request.as_ref()?).copied()
    }

    pub fn is_on_its_way(&self, message: &Message) -> bool {
        let request = message.request.as_ref();
        let mut sending = self.sending.iter();
        sending.any(|sending| Some(&sending.request) == request || sending.of.as_ref() == request)
    }

    /// The message that this window shows of this version of the conversation.
    pub fn opens_at(&self, window: &Window, talk: &str, version: u64) -> Option<u32> {
        let own = window.shows.filter(|(of, _)| *of == version);
        let (of, at) = own.or_else(|| self.to_end.get(talk).copied())?;
        let total = self.talks.get(talk)?.total;
        at.filter(|at| of == version && *at < total)
    }

    /// Whether some messages of this conversation did not come.
    pub fn lacks(&self, talk: &str) -> bool {
        let unreadable = self.news.as_ref().map(|news| &news.unreadable);
        unreadable.is_some_and(|all| all.iter().any(|id| id == talk))
            || self.talks.get(talk).is_some_and(|list| list.lacks)
    }

    /// The person wants the messages that did not come.
    fn read_again(&mut self, window: u32) {
        let talk = self.windows.get(&window).and_then(|it| it.talk.clone());
        let version = self.next_version();
        if let Some(list) = talk.and_then(|talk| self.talks.get_mut(&talk)) {
            list.lacks = false;
            list.renew(version);
        }
        self.failures = 0;
        self.ask_for_news();
    }

    // -- windows -------------------------------------------------------------

    /// Keeps the messages of the conversations that a window shows, and starts
    /// with nothing for a new one.
    fn keep_talks(&mut self) {
        let shown: BTreeSet<String> = self
            .windows
            .values()
            .filter_map(|window| window.talk.clone())
            .collect();
        self.talks.retain(|id, _| shown.contains(id));
        self.to_end.retain(|id, _| shown.contains(id));
        let left = self.numbers.iter().filter(|(id, _)| !shown.contains(*id));
        self.old_numbers
            .extend(left.map(|(id, at)| (*at, id.clone())));
        while self.old_numbers.len() > MOST_OLD_NUMBERS {
            self.old_numbers.pop_first();
        }
        self.numbers.retain(|id, _| shown.contains(id));
        for id in shown {
            if !self.talks.contains_key(&id) {
                let version = self.next_version();
                self.talks.insert(id.clone(), List::new(version));
                self.numbers.insert(id.clone(), version);
                self.to_end.insert(id, (version, None));
                self.wants_all = true;
            }
        }
    }

    pub fn open_talk(&mut self, window: u32, id: String) {
        self.show_talk(window, id, None);
    }

    /// `settles` is how long it stands there before it counts as read.
    fn show_talk(&mut self, window: u32, id: String, settles: Option<u64>) {
        let Some(it) = self.window(window) else {
            return;
        };
        it.main = true;
        it.said = it.waiting_words.remove(&id).unwrap_or_default();
        it.front = None;
        it.page = Page::Talk;
        if it.talk.as_ref() != Some(&id) {
            it.leave();
            it.talk = Some(id);
            it.opens = true;
            self.keep_talks();
            self.try_pictures_again();
        }
        if let Some(it) = self.window(window) {
            // Whoever opens it anew has read what they had marked.
            it.opened = true;
            it.settles = settles;
        }
        // On a phone the person looks at it only now.
        self.ask_for_news();
    }

    /// What a window is called. Home puts the name of the app behind it, and
    /// names the first one by the app alone.
    pub fn window_title(&self, window: u32) -> String {
        let talk = self.windows.get(&window).and_then(|it| it.talk.as_deref());
        let name = talk
            .and_then(|id| self.whose(id))
            .map(|chat| chat.name.trim());
        match name.filter(|name| window != 0 && !name.is_empty()) {
            Some(name) => name.into(),
            None => String::new(),
        }
    }

    /// Home opened another window for this conversation.
    pub fn window_opened(&mut self, window: u32, talk: String) {
        let it = Window {
            talk: Some(talk),
            main: true,
            visible: true,
            opens: true,
            opened: true,
            ..Window::default()
        };
        self.windows.insert(window, it);
        self.keep_talks();
        self.ask_for_news();
        self.settle_posts();
    }
}

impl ListName {
    fn which(&self) -> Which {
        match self {
            Self::Chats { .. } => Which::Chats,
            Self::People => Which::People,
            Self::Talk(_) => Which::Talk,
        }
    }
}

impl Keyed for facts::Guest {
    fn key(&self) -> &str {
        &self.id
    }
}

impl Keyed for facts::Invite {
    fn key(&self) -> &str {
        &self.id
    }
}

/// Why a text cannot go to this conversation as one message.
pub fn too_long(talk: &str, text: &str) -> Option<&'static str> {
    match talk {
        SHARED if text.chars().count() > SHARED_TEXT_MAX => {
            Some("A message has at most 2,000 characters.")
        }
        SHARED => None,
        _ if text.len() > DIRECT_TEXT_MAX => Some("This message is too long. Send it in parts."),
        _ => None,
    }
}

/// Where Home asks whether Community may show this person.
fn presence_question() -> Value {
    json!({ "notification_id": "community-presence:permission" })
}
