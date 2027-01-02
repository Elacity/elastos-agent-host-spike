//! What the app does. It calls Home only through [`Desk`], so all of it runs in
//! tests without Home.

use std::future::Future;

use elastos_capsule_os::{Block, Card, Choice, Control, Document, HostError, Table};

use crate::friend::{is_id, short, Friend, Kept, Letter};
use crate::links::{self, Link};
use crate::maker::{Checked, Maker, MODULE};
use crate::page::Page;
use crate::shelf::{OpenBook, Shelf};

/// The files of this app, in the person's own Documents.
pub const SHELF: &str = "my-shelf.json";
pub const FRIEND: &str = "friend.json";
pub const PAGE: &str = "links.json";

const ROWS: usize = 12;
const CARDS: usize = 8;

/// A right that Home asks the person about, in Inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Right {
    Read,
    Write,
    Send,
    Receive,
}

impl Right {
    /// What Home's question is about, in this app's words.
    fn words(self) -> &'static str {
        match self {
            Self::Read => "read the folder Two-Shelves in your Documents",
            Self::Write => "write into the folder Two-Shelves in your Documents",
            Self::Send => "send your open books to your friend",
            Self::Receive => "take your friend's shelf when it comes",
        }
    }
}

/// How a message left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    /// The friend's Home has it.
    Arrived,
    /// Nobody knows yet. Home says later when it did arrive, by this ID.
    Unknown(String),
    /// Nothing was sent, and why.
    Not(String),
}

/// What comes to the app by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Post {
    Letter {
        from: String,
        text: String,
    },
    /// The message with this ID did arrive. Home says so for each one, also
    /// for one that it called arrived when it was sent.
    Arrived(String),
    /// Nothing came for a while.
    Nothing,
    /// Home hands out no messages now, and why.
    Closed(String),
}

/// Something that happened. The screen is drawn again after each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Happening {
    Pressed(String),
    Typed { action: String, text: String },
    Switched { action: String, on: bool },
    Ended(Right),
    Post(Post),
}

/// A file as it was read, with the name of this version of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub bytes: Vec<u8>,
    pub version: String,
}

/// Everything this app asks of Home.
pub trait Desk {
    fn holds(&self, right: Right) -> bool;
    fn ask(&mut self, right: Right) -> impl Future<Output = Result<(), HostError>>;
    fn show(&mut self, page: &Document) -> impl Future<Output = Result<(), HostError>>;
    fn read(&mut self, file: &str) -> impl Future<Output = Result<File, HostError>>;
    /// Write a whole file over the version that was read. With no version the
    /// file must not be there yet. Home refuses anything else, so what somebody
    /// changed meanwhile is never lost. Gives the new version.
    fn write(
        &mut self,
        file: &str,
        text: &str,
        over: Option<&str>,
    ) -> impl Future<Output = Result<String, HostError>>;
    fn send(&mut self, to: &str, text: &str) -> impl Future<Output = Sent>;
    /// The module's bytes, as Home delivers them.
    fn module(&mut self, name: &str) -> Result<Vec<u8>, HostError>;
    /// Run a module whose maker is proven, sealed, on these bytes.
    fn run(
        &mut self,
        name: &str,
        module: &Checked,
        input: &[u8],
    ) -> impl Future<Output = Result<Vec<u8>, HostError>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// The first screen: no file was read and no right was asked for.
    Door,
    /// Two invented shelves. Nothing is read, written or sent.
    Invented,
    Own,
}

/// A message of which nobody knows yet whether it arrived.
struct Unsure {
    id: String,
    takes_back: bool,
}

pub struct Shelves {
    maker: Maker,
    place: Place,
    shelf: Shelf,
    shelf_version: Option<String>,
    kept: Kept,
    kept_version: Option<String>,
    /// The helper's page as it was read or written last.
    page: Option<File>,
    checked: Option<Checked>,
    links: Result<Vec<Link>, String>,
    /// Whether the person said that the app may wait for the friend's shelf.
    waiting: bool,
    /// Why the message that came last was left to other apps.
    left_alone: Option<&'static str>,
    unsure: Vec<Unsure>,
    /// Whether Home said that your books arrived, and nothing since speaks
    /// against it. After a new start of the app nobody knows.
    arrived: bool,
    first_row: usize,
    note: String,
}

type Said = Result<String, String>;

fn home_said(error: HostError) -> String {
    format!("Home said: {error}")
}

/// At most so many bytes of a text, and a sign that there was more.
fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.into();
    }
    let end = (0..=most - 3).rev().find(|end| text.is_char_boundary(*end));
    format!("{}…", &text[..end.unwrap_or(0)])
}

/// A book on one line, as the helper names it too.
fn told(book: &OpenBook) -> String {
    let mut told = format!("“{}”", cut(&book.title, 80));
    if !book.author.is_empty() {
        told += &format!(" by {}", cut(&book.author, 40));
    }
    if let Some(year) = book.year {
        told += &format!(", {year}");
    }
    told
}

/// Its subjects and its place.
fn what_about(book: &OpenBook) -> String {
    let place = book.place.as_deref().unwrap_or_default();
    let parts = [cut(&book.subjects.join(", "), 60), cut(place, 40)];
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join("; ")
}

fn books(count: usize) -> String {
    format!("{count} book{}", if count == 1 { "" } else { "s" })
}

impl Shelves {
    pub fn new(maker: Maker) -> Self {
        Self {
            maker,
            place: Place::Door,
            shelf: Shelf::default(),
            shelf_version: None,
            kept: Kept::default(),
            kept_version: None,
            page: None,
            checked: None,
            links: Ok(Vec::new()),
            waiting: false,
            left_alone: None,
            unsure: Vec::new(),
            arrived: false,
            first_row: 0,
            note: String::new(),
        }
    }

    /// The one switch. While it is off, no book is sent, no message is taken,
    /// the module does not run, and the helper's page is empty. Every one of
    /// those four asks here, and nowhere else.
    pub fn on(&self) -> bool {
        self.kept.compare
    }

    fn need_on(&self) -> Result<(), String> {
        self.on()
            .then_some(())
            .ok_or_else(|| "Comparing is off.".into())
    }

    /// Whether the app asks Home for the next message now. Asking says that the
    /// last one is dealt with, so the app does not ask while it left one alone.
    pub fn wants_post(&self) -> bool {
        self.on() && self.place == Place::Own && self.waiting && self.left_alone.is_none()
    }

    /// Ending the run gives the outstanding message back without taking it.
    pub fn ends_run(&self, happening: &Happening) -> bool {
        self.left_alone.is_some()
            && matches!(happening, Happening::Pressed(action) if action == "release")
    }

    fn theirs(&self) -> Option<&[OpenBook]> {
        self.kept.friend.as_ref()?.books.as_deref()
    }

    /// Change the state for one happening. The note says how it went.
    pub async fn on_happening(&mut self, happening: Happening, desk: &mut impl Desk) {
        let said = match happening {
            Happening::Pressed(action) => match action.as_str() {
                "open" if self.place == Place::Door => self.open(desk).await,
                "invented" if self.place == Place::Door => self.invented(),
                "back" if self.place == Place::Invented => {
                    *self = Self::new(self.maker.clone());
                    Ok(String::new())
                }
                "more" => {
                    let next = self.first_row + ROWS;
                    self.first_row = if next < self.shelf.books.len() {
                        next
                    } else {
                        0
                    };
                    Ok(String::new())
                }
                "wait" => self.wait(desk).await,
                "send" => match self.kept.friend.as_ref().map(|friend| friend.id.clone()) {
                    Some(id) => self.send(&id, desk).await,
                    None => Err("There is no friend yet.".into()),
                },
                "part" => self.part(desk).await,
                _ => return,
            },
            Happening::Typed { action, text } => match action.as_str() {
                "add" => self.add(&text, desk).await,
                "turn" => self.turn(&text, desk).await,
                "friend" => self.send(text.trim(), desk).await,
                _ => return,
            },
            Happening::Switched { action, on } => match action.as_str() {
                "compare" => self.switch(on, desk).await,
                "helper" => self.helper(on, desk).await,
                _ => return,
            },
            Happening::Ended(right) => {
                self.waiting &= right != Right::Receive;
                Ok(format!(
                    "You took back that this app may {}.",
                    right.words()
                ))
            }
            Happening::Post(Post::Nothing) => return,
            Happening::Post(Post::Arrived(id)) => {
                // What the person was told before stays, when this is no news.
                let Some(place) = self.unsure.iter().position(|sent| sent.id == id) else {
                    return;
                };
                if self.unsure.remove(place).takes_back {
                    self.taken_back(desk).await
                } else {
                    self.arrived = self.unsure.is_empty();
                    Ok("Your shelf arrived at your friend's Home.".into())
                }
            }
            Happening::Post(Post::Closed(why)) => {
                self.waiting = false;
                Err(format!("Home hands out no messages now: {why}"))
            }
            Happening::Post(Post::Letter { from, text }) => self.letter(&from, &text, desk).await,
        };
        self.note = match said {
            Ok(note) | Err(note) => note,
        };
    }

    /// Ask for a right when it is needed, not before.
    async fn may(&mut self, right: Right, desk: &mut impl Desk) -> Result<(), String> {
        if desk.holds(right) {
            return Ok(());
        }
        let mut page = Document::new();
        page.heading(1, "Two shelves")?;
        page.paragraph(&format!(
            "Home asks you in Inbox whether this app may {}.",
            right.words()
        ))?;
        desk.show(&page).await.map_err(home_said)?;
        desk.ask(right).await.map_err(home_said)
    }

    async fn open(&mut self, desk: &mut impl Desk) -> Said {
        self.may(Right::Read, desk).await?;
        // A file that is there and is no shelf stops here, untouched. When Home
        // gives no file, the first save makes a new one, and Home refuses that
        // if there is a file after all.
        let mut opened = Self::new(self.maker.clone());
        let not_ours = |file, why| {
            format!("{file} in Documents/Two-Shelves was not opened: {why}. Nothing was changed.")
        };
        let mut note = "Your shelf is open.".to_string();
        match desk.read(SHELF).await {
            Ok(file) => {
                opened.shelf = Shelf::read(&file.bytes).map_err(|why| not_ours(SHELF, why))?;
                opened.shelf_version = Some(file.version);
            }
            Err(HostError::Denied(why)) => return Err(home_said(HostError::Denied(why))),
            Err(_) => note = "Home gave no shelf, so this one is new and empty. If there is an old one after all, it stays as it is.".into(),
        }
        if let Ok(file) = desk.read(FRIEND).await {
            opened.kept = Kept::read(&file.bytes).map_err(|why| not_ours(FRIEND, why))?;
            opened.kept_version = Some(file.version);
        }
        if let Ok(file) = desk.read(PAGE).await {
            opened.page = Page::is_one(&file.bytes).then_some(file);
        }
        opened.place = Place::Own;
        *self = opened;
        self.find(desk).await;
        // The app may have ended after another file was saved and before the page was.
        self.write_page(desk).await?;
        Ok(note)
    }

    fn invented(&mut self) -> Said {
        *self = Self::new(self.maker.clone());
        self.place = Place::Invented;
        self.shelf = Shelf::read(include_bytes!("../samples/mine.json"))?;
        let friend = Shelf::read(include_bytes!("../samples/friend.json"))?;
        let books = Some(friend.open_books());
        self.kept.friend = Some(Friend {
            books,
            ..Friend::new("")
        });
        Ok("These shelves are invented. Nothing is read, written or sent.".into())
    }

    async fn save_shelf(&mut self, shelf: Shelf, desk: &mut impl Desk) -> Result<(), String> {
        self.may(Right::Write, desk).await?;
        let written = desk
            .write(SHELF, &shelf.write()?, self.shelf_version.as_deref())
            .await;
        self.shelf_version = Some(written.map_err(|why| {
            format!(
                "{} Nothing was changed. Close this app and open it again to see what is there.",
                home_said(why)
            )
        })?);
        self.shelf = shelf;
        Ok(())
    }

    /// Keep the switch and the friend. The state changes only when it is saved.
    async fn keep(&mut self, kept: Kept, desk: &mut impl Desk) -> Result<(), String> {
        if self.place == Place::Own {
            self.may(Right::Write, desk).await?;
            let written = desk
                .write(FRIEND, &kept.write()?, self.kept_version.as_deref())
                .await;
            self.kept_version = Some(written.map_err(|why| {
                format!(
                    "{} Close this app and open it again to see what is there.",
                    home_said(why)
                )
            })?);
        }
        self.kept = kept;
        Ok(())
    }

    async fn add(&mut self, typed: &str, desk: &mut impl Desk) -> Said {
        let mut shelf = self.shelf.clone();
        let title = shelf.add(typed)?;
        self.save_shelf(shelf, desk).await?;
        self.first_row = (self.shelf.books.len() - 1) / ROWS * ROWS;
        Ok(format!("“{title}” is on your shelf. It is private."))
    }

    async fn turn(&mut self, title: &str, desk: &mut impl Desk) -> Said {
        let mut shelf = self.shelf.clone();
        let (title, open) = shelf.turn(title)?;
        self.save_shelf(shelf, desk).await?;
        self.refresh(desk).await?;
        let has_it = self
            .kept
            .friend
            .as_ref()
            .is_some_and(|friend| friend.has_mine);
        Ok(match (open, has_it) {
            (true, _) => format!("“{title}” is open: it goes along when you send your shelf."),
            (false, false) => format!("“{title}” is private."),
            (false, true) => format!("“{title}” is private. Your friend may have the shelf you sent before; send it again to replace that one."),
        })
    }

    async fn switch(&mut self, on: bool, desk: &mut impl Desk) -> Said {
        let kept = Kept {
            compare: on,
            ..self.kept.clone()
        };
        self.keep(kept, desk).await?;
        self.waiting &= on;
        self.refresh(desk).await?;
        Ok(if on {
            "Comparing is on."
        } else {
            "Comparing is off."
        }
        .into())
    }

    async fn helper(&mut self, on: bool, desk: &mut impl Desk) -> Said {
        self.need_on()?;
        let kept = Kept {
            helper: on,
            ..self.kept.clone()
        };
        self.keep(kept, desk).await?;
        self.write_page(desk).await?;
        Ok(if on {
            "The page for a helper is in Documents/Two-Shelves. A helper still has to ask you for it."
        } else {
            "The page for a helper is empty now."
        }
        .into())
    }

    /// Find the links again, and bring the helper's page up to date.
    async fn refresh(&mut self, desk: &mut impl Desk) -> Result<(), String> {
        self.find(desk).await;
        self.write_page(desk).await
    }

    async fn find(&mut self, desk: &mut impl Desk) {
        self.links = self.ask_module(desk).await;
    }

    async fn ask_module(&mut self, desk: &mut impl Desk) -> Result<Vec<Link>, String> {
        let mine = self.shelf.open_books();
        let Some(theirs) = self.theirs().map(<[_]>::to_vec).filter(|_| self.on()) else {
            return Ok(Vec::new());
        };
        if self.checked.is_none() {
            let module = desk.module(MODULE).map_err(home_said)?;
            self.checked = Some(self.maker.check(module)?);
        }
        let module = self.checked.as_ref().ok_or("the module is missing")?;
        let input = links::question(&mine, &theirs)?;
        let answer = desk.run(MODULE, module, &input).await.map_err(home_said)?;
        links::answer(&answer, mine.len(), theirs.len())
    }

    /// What the helper's page has to say now, or why it cannot.
    fn page_now(&self) -> Result<String, String> {
        let wanted = self.on() && self.kept.helper;
        let page = match (&self.links, self.theirs()) {
            _ if !wanted => Page::off(),
            (Ok(links), Some(theirs)) => {
                Page::on(self.shelf.open_books(), theirs.to_vec(), links.clone())
            }
            _ => Page::without_books(),
        };
        page.write()
    }

    /// Bring the helper's page up to date. It is not made for a person who never
    /// wanted one, and not written when it says the same already.
    async fn write_page(&mut self, desk: &mut impl Desk) -> Result<(), String> {
        if self.place != Place::Own || !(self.kept.helper || self.page.is_some()) {
            return Ok(());
        }
        let text = self.page_now().or_else(|_| Page::without_books().write())?;
        let there = self.page.as_ref();
        if there.is_some_and(|page| page.bytes == text.as_bytes()) {
            return Ok(());
        }
        let over = there.map(|page| page.version.clone());
        let as_before =
            |why| format!("The page for a helper still says what it said before. {why}");
        self.may(Right::Write, desk).await.map_err(as_before)?;
        let written = desk.write(PAGE, &text, over.as_deref()).await;
        let version = written.map_err(|why| as_before(home_said(why)))?;
        let bytes = text.into_bytes();
        self.page = Some(File { bytes, version });
        Ok(())
    }

    async fn wait(&mut self, desk: &mut impl Desk) -> Said {
        self.need_on()?;
        // To ask again would say that the message is dealt with.
        if let Some(what) = self.left_alone {
            return Err(what.into());
        }
        self.may(Right::Receive, desk).await?;
        self.waiting = true;
        Ok(String::new())
    }

    async fn send(&mut self, to: &str, desk: &mut impl Desk) -> Said {
        self.need_on()?;
        if !is_id(to) {
            return Err(
                "That is not an ID. Your friend finds theirs in People, under “Your ID”.".into(),
            );
        }
        let known = self.kept.friend.clone().filter(|friend| friend.id == to);
        if known.is_none() && self.kept.friend.is_some() {
            return Err("This app compares two shelves. End with this friend first.".into());
        }
        let open = self.shelf.open_books();
        let count = open.len();
        if count == 0 {
            return Err("None of your books is open, so there is nothing to send.".into());
        }
        let letter = Letter::Shelf(open).write()?;
        self.may(Right::Send, desk).await?;
        // Written down before it leaves, so the app never forgets who has it.
        let before = known.unwrap_or_else(|| Friend::new(to));
        let friend = Friend {
            has_mine: true,
            ..before.clone()
        };
        self.keep(
            Kept {
                friend: Some(friend),
                ..self.kept.clone()
            },
            desk,
        )
        .await?;
        let sent = desk.send(to, &letter).await;
        // When they get it again, what was taken back before counts no more.
        let not_sent = matches!(sent, Sent::Not(_));
        self.unsure.retain(|sent| not_sent || !sent.takes_back);
        match sent {
            Sent::Arrived => {
                self.arrived = true;
                Ok(format!("{} went to your friend's Home.", books(count)))
            }
            Sent::Unknown(id) => {
                self.arrived = false;
                let takes_back = false;
                self.unsure.push(Unsure { id, takes_back });
                Ok("Nobody knows yet whether your shelf arrived. While this app waits for your friend's shelf, it says so when it did.".into())
            }
            Sent::Not(why) => {
                self.keep(
                    Kept {
                        friend: Some(before),
                        ..self.kept.clone()
                    },
                    desk,
                )
                .await?;
                Err(format!("Nothing was sent: {why}"))
            }
        }
    }

    /// End with this friend: their shelf leaves this computer, and theirs is
    /// asked to forget yours.
    async fn part(&mut self, desk: &mut impl Desk) -> Said {
        let Some(friend) = self
            .kept
            .friend
            .clone()
            .filter(|_| self.place == Place::Own)
        else {
            return Err("There is no friend yet.".into());
        };
        let forgotten = Friend {
            books: None,
            ..friend.clone()
        };
        self.keep(
            Kept {
                friend: Some(forgotten),
                ..self.kept.clone()
            },
            desk,
        )
        .await?;
        // The friend is asked also when the page for a helper cannot be saved.
        let page = self.refresh(desk).await;
        let (Ok(said) | Err(said)) = self.ask_back(&friend, desk).await;
        Ok(match page {
            Ok(()) => said,
            Err(why) => format!("{said} {why}"),
        })
    }

    async fn ask_back(&mut self, friend: &Friend, desk: &mut impl Desk) -> Said {
        if !friend.has_mine {
            self.forget_friend(desk).await?;
            return Ok("Your friend's books are gone from here. They have none of yours.".into());
        }
        self.need_on().map_err(|_| {
            "Your friend's books are gone from here. To ask for yours back, turn comparing on and press again."
        })?;
        self.may(Right::Send, desk).await?;
        match desk.send(&friend.id, &Letter::TakenBack.write()?).await {
            Sent::Arrived => self.taken_back(desk).await,
            Sent::Unknown(id) => {
                self.arrived = false;
                let takes_back = true;
                self.unsure.push(Unsure { id, takes_back });
                Ok("Your friend's books are gone from here. Nobody knows yet whether their app was told to forget yours. While this app waits for a shelf, it says so when it was. You can also press again later.".into())
            }
            Sent::Not(why) => Err(format!("Your friend's books are gone from here. Their Home may still have yours: {why}. Press again later.")),
        }
    }

    /// Their Home has the message that takes your shelf back.
    async fn taken_back(&mut self, desk: &mut impl Desk) -> Said {
        self.forget_friend(desk).await?;
        Ok(if self.kept.friend.is_none() {
            "Your friend's books are gone from here, and their app was asked to forget yours."
        } else {
            "Your friend's app was asked to forget your books."
        }
        .into())
    }

    /// They have nothing of yours. The friend stays only while books of theirs
    /// are here, because they sent some again meanwhile.
    async fn forget_friend(&mut self, desk: &mut impl Desk) -> Result<(), String> {
        self.unsure.retain(|sent| !sent.takes_back);
        let friend = self.kept.friend.clone();
        let friend = friend.filter(|friend| friend.books.is_some());
        let friend = friend.map(|friend| Friend {
            has_mine: false,
            ..friend
        });
        self.keep(
            Kept {
                friend,
                ..self.kept.clone()
            },
            desk,
        )
        .await
    }

    /// A message came. It counts as dealt with only when this returns and the
    /// app asks for the next one; see [`Shelves::wants_post`].
    async fn letter(&mut self, from: &str, text: &str, desk: &mut impl Desk) -> Said {
        const RELEASE: &str = "End Two Shelves so another app can take the message.";
        if !self.on() {
            self.left_alone = Some(RELEASE);
            return Err(
                "A message came after you turned comparing off. This app left it alone.".into(),
            );
        }
        let Some(letter) = Letter::read(text) else {
            self.left_alone = Some(RELEASE);
            return Err(
                "A message for another of your apps came first. This app left it alone.".into(),
            );
        };
        let letter = letter.map_err(|why| format!("A shelf came and was not kept: {why}."))?;
        let known = self.kept.friend.clone();
        let theirs = known.as_ref().is_some_and(|friend| friend.id == from);
        if known.is_some() && !theirs {
            return Err(format!("Another contact, whose ID ends in {}, sent a shelf. It was not kept: this app compares two.", short(from)));
        }
        let (books, note) = match letter {
            Letter::Shelf(books) => (Some(books), "Your friend's shelf is here."),
            Letter::TakenBack => {
                // Their app forgot your books when it wrote this.
                self.arrived = false;
                (
                    None,
                    "Your friend took their shelf back. It is gone from here.",
                )
            }
        };
        let friend = Friend {
            books,
            ..known.unwrap_or_else(|| Friend::new(from))
        };
        let friend = (friend.has_mine || friend.books.is_some()).then_some(friend);
        if let Err(why) = self
            .keep(
                Kept {
                    friend,
                    ..self.kept.clone()
                },
                desk,
            )
            .await
        {
            self.left_alone =
                Some("End Two Shelves. Open it again to try to receive the shelf once more.");
            return Err(format!("A shelf came and could not be saved. {why}"));
        }
        self.refresh(desk).await?;
        Ok(note.into())
    }

    pub fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Two shelves")?;
        if !self.note.is_empty() {
            page.paragraph(&cut(&self.note, 900))?;
        }
        if self.place == Place::Door {
            page.paragraph("Your book shelf, kept on this computer. When you want it, this app shows what it has in common with a friend's.")?;
            page.button("open", "Open my shelf")?;
            page.button("invented", "Look at two invented shelves")?;
            return Ok(page);
        }
        if let Some(what) = self.left_alone {
            page.paragraph(what)?;
            page.button("release", "End Two Shelves and release the message")?;
        }
        let label = "Compare with a friend";
        let compare = Block::Choice {
            control: Control::new("compare", label),
            state: Choice::Toggle(self.on()),
        };
        page.push(compare)?;
        page.paragraph(if self.on() {
            "On: your open books can go to one friend, and a sealed module looks for links. Private books stay out of it."
        } else {
            "Off: your books stay here, no message is taken, the module does not run, and no helper gets the links."
        })?;
        self.show_books(&mut page)?;
        if self.on() {
            self.show_friend(&mut page)?;
            self.show_links(&mut page)?;
        }
        if self.place == Place::Invented {
            page.button("back", "Leave the invented shelves")?;
        }
        Ok(page)
    }

    fn show_books(&self, page: &mut Document) -> Result<(), String> {
        let all = &self.shelf.books;
        page.heading(2, "Your books")?;
        page.paragraph(&format!(
            "{}, {} open.",
            books(all.len()),
            self.shelf.open_books().len()
        ))?;
        // Three columns, because a phone shows no more of them without scrolling.
        let rows = all.iter().skip(self.first_row).take(ROWS).map(|book| {
            let seen = if book.open { "open" } else { "private" };
            vec![seen.into(), told(&book.about), what_about(&book.about)]
        });
        let heads = ["For a friend", "Book", "About"].map(String::from).to_vec();
        if !all.is_empty() {
            page.push(Block::Table(Table(heads, rows.collect())))?;
        }
        if all.len() > ROWS {
            page.button("more", "More of your books")?;
        }
        if self.place == Place::Own {
            page.text_field("add", "Add a book: title; author; subjects; year; place")?;
            if !all.is_empty() {
                page.text_field(
                    "turn",
                    "Open a book for your friend, or make it private: its title",
                )?;
            }
        }
        Ok(())
    }

    fn show_friend(&self, page: &mut Document) -> Result<(), String> {
        page.heading(2, "Your friend's books")?;
        let friend = self.kept.friend.as_ref();
        match friend {
            None => page.paragraph("There is no friend yet. Send your shelf to one of your contacts, or wait for theirs.")?,
            Some(friend) => {
                let who = match (self.place, friend.short()) {
                    (Place::Invented, _) => "Your invented friend".into(),
                    (_, end) => format!("The contact whose ID ends in {end}"),
                };
                let theirs = match &friend.books {
                    Some(theirs) => format!("{who} opened {} for you.", books(theirs.len())),
                    None => format!("{who} has no shelf here now."),
                };
                let mine = match (friend.has_mine, self.arrived) {
                    (false, _) => "",
                    (true, true) => " They have the open books you sent.",
                    (true, false) => " They may have the open books you sent.",
                };
                page.paragraph(&format!("{theirs}{mine}"))?;
            }
        }
        if self.place == Place::Invented {
            return Ok(());
        }
        match friend {
            None => page.text_field(
                "friend",
                "Send my open books to a contact: their ID from People",
            )?,
            Some(friend) => {
                page.button(
                    "send",
                    if friend.has_mine {
                        "Send my open books again"
                    } else {
                        "Send my open books"
                    },
                )?;
                page.button("part", "End with this friend")?;
            }
        }
        if self.left_alone.is_none() {
            if self.waiting {
                page.paragraph("Waiting for your friend's shelf.")?;
            } else {
                page.button("wait", "Wait for my friend's shelf")?;
            }
        }
        Ok(())
    }

    fn show_links(&self, page: &mut Document) -> Result<(), String> {
        let Some(theirs) = self.theirs() else {
            return Ok(());
        };
        page.heading(2, "Where the shelves meet")?;
        let links = match &self.links {
            Ok(links) => links,
            Err(why) => {
                return page.paragraph(&cut(&format!("There are no links to show: {why}."), 900))
            }
        };
        if links.is_empty() {
            page.paragraph("The module found no link between the open books.")?;
        }
        let mine = self.shelf.open_books();
        for link in links.iter().take(CARDS) {
            let (left, right) = (
                cut(&mine[link.mine].title, 80),
                cut(&theirs[link.theirs].title, 80),
            );
            let title = if left == right {
                left
            } else {
                format!("{left} — {right}")
            };
            page.push(Block::Card(Card(title, cut(&link.because.join(" "), 600))))?;
        }
        if links.len() > CARDS {
            page.paragraph(&format!("And {} weaker ones.", links.len() - CARDS))?;
        }
        page.paragraph(&format!(
            "Found by Common Threads, a module by {} (key ends in {}). This app checked that they signed it. It got the \
             open books and no names. It cannot read files, send anything or keep anything.",
            cut(&self.maker.name, 60),
            self.maker.short(),
        ))?;
        if self.place == Place::Own {
            let control = Control::new("helper", "Let a helper read the links");
            page.push(Block::Choice {
                control,
                state: Choice::Toggle(self.kept.helper),
            })?;
            if let Err(why) = self.page_now() {
                page.paragraph(&why)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
