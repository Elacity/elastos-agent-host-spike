//! The app: which file is open, where in it the person is, and how the next
//! page comes.

use crate::book::Book;
use crate::comic::{self, picture_type};
use crate::markup::Block;
use crate::model::{self, Model};
use crate::pace::Pace;
use crate::stage::{self, Look, Stage};
use crate::wav::Wav;
use crate::zip::{self, Item};
use elastos_capsule_os::v3::words::{Area, MAX_FILE_PICTURE, MAX_PART, MAX_PICTURE};
use elastos_capsule_os::v3::{
    Answer, App, Event, FileRef, Happening, Home, Pixels, Pointer, PointerKind, Refused, Screen,
    Why,
};
use serde::Deserialize;
use std::collections::BTreeSet;

/// A comic or a book is held while it is open. Home gives an app 128 MiB, and
/// the page that is unpacked needs room beside it.
pub const MOST_FILE: u64 = 88 * 1024 * 1024;
/// A model is held twice while its triangles are made.
const MOST_MODEL: u64 = 48 * 1024 * 1024;
/// Elements of a chapter on the screen at once, and their words in bytes. A
/// long chapter comes in several parts.
const MOST_ELEMENTS: usize = 600;
const MOST_WORDS: usize = 200 * 1024;
/// Pictures of one part. Home keeps 128 of an app, together 64 MiB, and those
/// of the part before are there until the new ones are on the screen.
const MOST_PICTURES: usize = 60;
const MOST_PICTURE_BYTES: usize = 28 * 1024 * 1024;
/// How much of a sound goes to Home at once, in parts of a second.
const PIECES: u32 = 10;
/// How much sound waits at Home when all goes well. Home takes 250.
const WAITING_MS: u32 = 150;

pub const UNKNOWN: &str = "This viewer opens pictures (PNG, JPEG, WebP and GIF), comics (CBZ), \
books (EPUB), models (GLB, OBJ and STL) and uncompressed sounds (WAV).";
const TOO_LARGE: &str = "This file is too large to open here.";
/// Home reads a file that was chosen in its list of Library only up to this
/// size. A launch from Library has the separate limit in game_launch::with_file.
const FROM_THE_LIST: u64 = 16 * 1024 * 1024;
const FROM_LIBRARY: u64 = 64 * 1024 * 1024;
const OPEN_IN_LIBRARY: &str = "This file is large. Open it in Library instead.";
const SHORT: &str = "The file ended too early.";

/// What a kind of file is opened as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Picture,
    Comic,
    Book,
    Model,
    Sound,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        if picture_type(name).is_some() {
            return Some(Self::Picture);
        }
        if model::is_model(name) {
            return Some(Self::Model);
        }
        let ending = name.rsplit_once('.')?.1.to_ascii_lowercase();
        match ending.as_str() {
            "cbz" => Some(Self::Comic),
            "epub" => Some(Self::Book),
            "wav" => Some(Self::Sound),
            _ => None,
        }
    }
}

/// A comic or a book on its way in.
pub struct Opening {
    pub file: FileRef,
    pub kind: Kind,
    pub bytes: Vec<u8>,
}

pub struct Comic {
    pub name: String,
    bytes: Vec<u8>,
    pub pages: Vec<Item>,
    /// The page the person wants, and the one that is there.
    pub at: usize,
    pub there: Option<usize>,
    /// Home's copy of the page, or why there is none.
    pub picture: Result<String, String>,
}

pub struct Reading {
    pub name: String,
    bytes: Vec<u8>,
    pub book: Book,
    pub at: usize,
    pub there: Option<usize>,
    /// The chapter in parts, and which of them is on the screen.
    pub parts: Vec<Vec<Block>>,
    pub part: usize,
    part_there: Option<usize>,
    /// The person came backwards, so they begin with the last part.
    from_the_end: bool,
    pub problem: Option<&'static str>,
    /// Pictures of the book that Home has.
    pub pictures: BTreeSet<String>,
}

pub struct Playing {
    pub file: FileRef,
    pub wav: Wav,
    /// The next moment that goes to Home.
    pub at: u64,
    pub runs: bool,
    /// How loud the last pieces were, 0 to 255.
    levels: Vec<u8>,
    /// Home has the picture of now.
    drawn: bool,
    /// So many pictures in a row were seen by nobody.
    misses: u8,
}

/// A model that the person turns.
pub struct Turning {
    pub name: String,
    model: Model,
    stage: Stage,
    pub look: Look,
    /// Where the finger or the mouse was, while it turns the model.
    held: Option<(u32, u32)>,
    drawn: bool,
    /// Nobody saw the last picture. It goes out again until somebody does;
    /// Home answers only once a second then.
    unseen: bool,
}

pub enum Shown {
    Picture(FileRef),
    Comic(Comic),
    Book(Reading),
    Model(Box<Turning>),
    Sound(Playing),
}

/// What Home says when it opens the app: the file the person opened, which it
/// holds for this window, or why there is none.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Start {
    file: Option<Handed>,
    problem: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Handed {
    resource: String,
    name: String,
    size: u64,
}

pub struct Viewer {
    pub opening: Option<Opening>,
    pub shown: Option<Shown>,
    pub problem: Option<String>,
    pub volume: u8,
    pace: Pace,
    clock: fn() -> i64,
    /// Each picture that Home gets has a new name, so that none is mistaken for
    /// one of before.
    names: u64,
    /// Pictures that the next screen does not show any more. Home forgets them
    /// after it.
    passed: Vec<String>,
    hidden: bool,
    /// The keyboard and the view go back to the top with a new page.
    to_the_top: bool,
}

impl Viewer {
    pub fn new(clock: fn() -> i64) -> Self {
        Self {
            opening: None,
            shown: None,
            problem: None,
            volume: 80,
            pace: Pace::default(),
            clock,
            names: 0,
            passed: Vec::new(),
            hidden: false,
            to_the_top: false,
        }
    }

    fn fail(&mut self, why: impl Into<String>) {
        self.problem = Some(why.into());
    }

    // -- opening -------------------------------------------------------------

    /// What is open stays when the new file is none that can be shown.
    async fn open<H: Home>(&mut self, file: FileRef, home: &H) {
        self.problem = None;
        let Some(kind) = Kind::of(&file.name) else {
            return self.fail(UNKNOWN);
        };
        let most = match kind {
            Kind::Picture => MAX_FILE_PICTURE as u64,
            Kind::Comic | Kind::Book => MOST_FILE,
            Kind::Model => MOST_MODEL,
            // A sound is read as it is heard.
            Kind::Sound => u64::MAX,
        };
        if file.size > most {
            return self.fail(TOO_LARGE);
        }
        self.opening = None;
        match kind {
            Kind::Picture => self.close(Some(Shown::Picture(file))),
            Kind::Sound => {
                let front = home.read_part(&file.grant, 0, MAX_PART as u32).await;
                let wav = match front {
                    Ok(front) => Wav::open(&front, file.size).map_err(str::to_owned),
                    Err(why) => Err(said(&file, why)),
                };
                match wav {
                    Ok(wav) => {
                        let sound = Shown::Sound(Playing {
                            file,
                            wav,
                            at: 0,
                            runs: false,
                            levels: Vec::new(),
                            drawn: false,
                            misses: 0,
                        });
                        self.close(Some(sound));
                    }
                    Err(why) => self.fail(why),
                }
            }
            Kind::Comic | Kind::Book | Kind::Model => {
                // What is open stays until the new one is, if both have room. A
                // model needs room for its triangles too.
                let needs = match kind {
                    Kind::Model => file.size * 2,
                    _ => file.size,
                };
                if self.holds() + needs > MOST_FILE {
                    self.close(None);
                }
                self.opening = Some(Opening {
                    file,
                    kind,
                    bytes: Vec::new(),
                });
            }
        }
    }

    /// Bytes of the file that is open.
    fn holds(&self) -> u64 {
        match &self.shown {
            Some(Shown::Comic(comic)) => comic.bytes.len() as u64,
            Some(Shown::Book(reading)) => reading.bytes.len() as u64,
            Some(Shown::Model(turning)) => {
                (turning.model.triangles.len() * std::mem::size_of::<model::Triangle>()) as u64
            }
            _ => 0,
        }
    }

    /// Ends what is open: Home forgets its pictures.
    fn close(&mut self, next: Option<Shown>) {
        match std::mem::replace(&mut self.shown, next) {
            Some(Shown::Comic(comic)) => self.passed.extend(comic.picture),
            Some(Shown::Book(reading)) => self.passed.extend(reading.pictures),
            _ => {}
        }
    }

    async fn read_on<H: Home>(&mut self, home: &H) {
        let Some(opening) = &mut self.opening else {
            return;
        };
        let size = opening.file.size as usize;
        if opening.bytes.is_empty() && opening.bytes.try_reserve_exact(size).is_err() {
            self.opening = None;
            return self.fail(TOO_LARGE);
        }
        let from = opening.bytes.len();
        let max = (size - from).min(MAX_PART);
        let part = match max {
            0 => Ok(Vec::new()),
            max => {
                home.read_part(&opening.file.grant, from as u64, max as u32)
                    .await
            }
        };
        let part = match part {
            Ok(part) if part.is_empty() || part.len() > max => Err(SHORT.to_string()),
            Ok(part) => Ok(part),
            Err(why) => Err(said(&opening.file, why)),
        };
        match part {
            Ok(part) => opening.bytes.extend(part),
            Err(why) => {
                self.opening = None;
                return self.fail(why);
            }
        }
        if opening.bytes.len() < size {
            return;
        }
        let Some(Opening { file, kind, bytes }) = self.opening.take() else {
            return;
        };
        let name = file.name;
        let opened = match kind {
            Kind::Model => {
                self.pace.worked(bytes.len());
                Model::read(&name, &bytes).map(|model| {
                    Shown::Model(Box::new(Turning {
                        name,
                        model,
                        stage: Stage::default(),
                        look: Look::default(),
                        held: None,
                        drawn: false,
                        unseen: false,
                    }))
                })
            }
            Kind::Book => Book::open(&bytes).map(|book| {
                Shown::Book(Reading {
                    name,
                    bytes,
                    book,
                    at: 0,
                    there: None,
                    parts: Vec::new(),
                    part: 0,
                    part_there: None,
                    from_the_end: false,
                    problem: None,
                    pictures: BTreeSet::new(),
                })
            }),
            _ => comic::pages(&bytes).map(|pages| {
                Shown::Comic(Comic {
                    name,
                    bytes,
                    pages,
                    at: 0,
                    there: None,
                    picture: Err(String::new()),
                })
            }),
        };
        match opened {
            Ok(shown) => self.close(Some(shown)),
            Err(why) => self.fail(why),
        }
    }

    // -- turning -------------------------------------------------------------

    /// Brings the page that the person wants now. Those they only passed are
    /// not unpacked.
    async fn turn<H: Home>(&mut self, home: &H) {
        let now = (self.clock)();
        let next = match &self.shown {
            Some(Shown::Comic(comic)) => comic.pages[comic.at].size,
            Some(Shown::Book(reading)) => reading.next_size(),
            _ => return,
        };
        let wait = self.pace.wait(now, next);
        if wait > 0 {
            // In short pieces, so that another press is heard.
            return home.sleep(wait.min(100)).await;
        }
        self.pace.moves(false);
        self.pace.worked(next);
        self.names += 1;
        let number = self.names;
        match &mut self.shown {
            Some(Shown::Comic(comic)) => {
                let item = &comic.pages[comic.at];
                let name = format!("page.{number}");
                let kind = picture_type(&item.name).unwrap_or("image/png");
                let page = match zip::read(&comic.bytes, item, MAX_PICTURE) {
                    Ok(page) => home.put_picture(&name, kind, &page).await,
                    Err(why) => Err(Refused::invalid(why)),
                };
                let page = page.map(|()| name).map_err(|why| why.said);
                comic.there = Some(comic.at);
                self.passed
                    .extend(std::mem::replace(&mut comic.picture, page));
            }
            Some(Shown::Book(reading)) => self.passed.extend(reading.turn(home).await),
            _ => {}
        }
        if std::mem::take(&mut self.to_the_top) {
            let _ = home.focus(0, "place").await;
        }
    }

    fn wants_a_page(&self) -> bool {
        match &self.shown {
            Some(Shown::Comic(comic)) => comic.there != Some(comic.at),
            Some(Shown::Book(book)) => {
                book.there != Some(book.at) || book.part_there != Some(book.part)
            }
            _ => false,
        }
    }

    fn step(&mut self, forward: bool) {
        match &mut self.shown {
            Some(Shown::Comic(comic)) => {
                let last = comic.pages.len() - 1;
                comic.at = step(comic.at, forward).min(last);
            }
            Some(Shown::Book(reading)) => reading.step(forward),
            _ => {}
        }
    }

    /// The slider: a page, a chapter, or a second.
    fn go_to(&mut self, place: i64) {
        let place = usize::try_from(place).unwrap_or(0);
        match &mut self.shown {
            Some(Shown::Comic(comic)) => {
                comic.at = place.saturating_sub(1).min(comic.pages.len() - 1);
            }
            Some(Shown::Book(reading)) => {
                let last = reading.book.chapters.len() - 1;
                reading.open_chapter(place.saturating_sub(1).min(last), false);
            }
            Some(Shown::Sound(playing)) => {
                let moment = place as u64 * u64::from(playing.wav.rate);
                playing.at = moment.min(playing.wav.length);
            }
            _ => {}
        }
    }

    // -- sound ---------------------------------------------------------------

    /// One piece of the sound, and its picture.
    async fn play_on<H: Home>(&mut self, home: &H) -> Answer<()> {
        let (volume, hidden) = (self.volume, self.hidden);
        let Some(Shown::Sound(playing)) = &mut self.shown else {
            return Ok(());
        };
        let wav = &playing.wav;
        let piece = (wav.rate / PIECES).next_multiple_of(wav.together);
        let (from, long) = wav.place(playing.at, piece);
        if long == 0 {
            // It is over. "Play" begins it anew.
            (playing.at, playing.runs) = (0, false);
            return Ok(());
        }
        let bytes = match home.read_part(&playing.file.grant, from, long).await {
            Ok(bytes) if bytes.len() == long as usize => bytes,
            answer => {
                playing.runs = false;
                let why = answer.err().map_or(SHORT.to_string(), |why| why.said);
                self.fail(why);
                return Ok(());
            }
        };
        let (rate, channels) = wav.plays_at();
        let samples = wav.samples(&bytes, volume);
        let level = loudness(&samples);
        let sent = home.play(0, SURFACE, rate, channels, samples);
        match sent.await {
            Ok(waiting) => {
                playing.at += playing.wav.moments(bytes.len());
                playing.levels.push(level);
                if playing.levels.len() > BARS {
                    playing.levels.remove(0);
                }
                playing.drawn = false;
                if !hidden {
                    playing.draw(home).await?;
                }
                if waiting > WAITING_MS {
                    home.sleep(u64::from(waiting - WAITING_MS)).await;
                }
            }
            // Enough of it waits already.
            Err(why) if why.why == Why::Unavailable => home.sleep(50).await,
            Err(why) => {
                playing.runs = false;
                self.fail(why.said);
            }
        }
        Ok(())
    }

    // -- a model ---------------------------------------------------------------

    async fn draw_model<H: Home>(&mut self, home: &H) -> Answer<()> {
        let now = (self.clock)();
        let Some(Shown::Model(turning)) = &mut self.shown else {
            return Ok(());
        };
        self.pace.moves(!turning.unseen);
        let wait = self.pace.wait(now, Pace::as_bytes(turning.stage.work));
        if wait > 0 {
            home.sleep(wait.min(100)).await;
            return Ok(());
        }
        let picture = turning.stage.draw(&turning.model, &turning.look);
        self.pace.worked(Pace::as_bytes(turning.stage.work));
        let area = whole(stage::SIZE);
        let seen = home.show(0, MODEL, Pixels::Rgb565, area, picture);
        let seen = match seen.await {
            Ok(seen) => seen,
            Err(why) if why.why == Why::Denied => return Err(why),
            // The picture is not on the screen just now, or Home is busy.
            Err(_) => {
                home.sleep(100).await;
                false
            }
        };
        (turning.drawn, turning.unseen) = (seen, !seen);
        Ok(())
    }

    // -- what the person does ------------------------------------------------

    async fn pressed<H: Home>(&mut self, id: &str, press: Option<u64>, home: &H) {
        match id {
            "previous" => self.step(false),
            "next" => self.step(true),
            "above" | "below" => {
                self.to_the_top = true;
                self.step(id == "below");
            }
            "play" => {
                if let Some(Shown::Sound(playing)) = &mut self.shown {
                    playing.runs = !playing.runs;
                }
            }
            id if id.starts_with("turn.") => {
                if let Some(Shown::Model(turning)) = &mut self.shown {
                    turning.told(id);
                }
            }
            "library" => {
                if let Err(why) = home.open_app(press, "library", "{}").await {
                    self.fail(why.said);
                }
            }
            _ => {}
        }
    }

    async fn heard<H: Home>(&mut self, event: Event, home: &H) {
        if let Some(file) = event.files("open").and_then(|files| files.first()) {
            return self.open(file.clone(), home).await;
        }
        let press = event.press();
        let Some(what) = event.what() else { return };
        match what {
            Happening::Pressed(id) => self.pressed(id, press, home).await,
            Happening::Slid(id, value) if id == "place" => self.go_to(*value),
            Happening::Slid(id, value) if id == "volume" => {
                self.volume = (*value).clamp(0, 100) as u8;
            }
            Happening::Key(id, key) if id == MODEL && key.down => {
                if let Some(Shown::Model(turning)) = &mut self.shown {
                    turning.told(&key.code);
                }
            }
            Happening::Pointer(id, pointer) if id == MODEL => {
                if let Some(Shown::Model(turning)) = &mut self.shown {
                    turning.pointed(pointer);
                }
            }
            Happening::Left(id) if id == "reading" => self.opening = None,
            Happening::FilesRefused(_, why) => self.fail(why.clone()),
            Happening::WindowHidden => self.hidden = true,
            Happening::WindowShown(_) => {
                self.hidden = false;
                match &mut self.shown {
                    Some(Shown::Sound(it)) => (it.drawn, it.misses) = (false, 0),
                    Some(Shown::Model(it)) => it.drawn = false,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    async fn started<H: Home>(&mut self, bytes: &[u8], home: &H) {
        let start: Start = serde_json::from_slice(bytes).unwrap_or_default();
        if let Some(problem) = start.problem {
            return self.fail(problem);
        }
        let Some(Handed {
            resource,
            name,
            size,
        }) = start.file
        else {
            return;
        };
        // Home gives the right to this one file at once.
        let grant = match home.allow(&resource, "read", "Open the file").await {
            Ok(grant) => grant.id,
            Err(why) => return self.fail(why.said),
        };
        let file = FileRef {
            grant,
            name,
            size,
            media_type: String::new(),
            may_change: false,
        };
        self.open(file, home).await;
    }
}

/// Why Home does not give this file, in words that help.
fn said(file: &FileRef, why: Refused) -> String {
    if why.why != Why::Invalid || file.size <= FROM_THE_LIST {
        return why.said;
    }
    if file.size > FROM_LIBRARY {
        return format!("{TOO_LARGE} You can download it in Library.");
    }
    OPEN_IN_LIBRARY.into()
}

fn step(at: usize, forward: bool) -> usize {
    match forward {
        true => at + 1,
        false => at.saturating_sub(1),
    }
}

impl Reading {
    /// The name of a picture of the book at Home.
    pub fn name_of(&self, path: &str) -> Option<String> {
        let name = format!("{}.{}", self.at, path);
        self.pictures.contains(&name).then_some(name)
    }

    fn next_size(&self) -> usize {
        // The words of a chapter cost more than the bytes of a picture.
        let chapter = &self.book.chapters[self.at];
        let words = match self.there == Some(self.at) {
            true => 0,
            false => self.book.size_of(chapter) * 8,
        };
        let part = self.parts.get(self.part).filter(|_| words == 0);
        let blocks = part.into_iter().flatten();
        let pictures = blocks.map(|block| match block {
            Block::Picture(path, _) => self.book.size_of(path),
            _ => 0,
        });
        words + pictures.sum::<usize>()
    }

    fn open_chapter(&mut self, at: usize, from_the_end: bool) {
        if self.at != at {
            (self.at, self.part, self.from_the_end) = (at, 0, from_the_end);
            self.part_there = None;
        }
    }

    fn step(&mut self, forward: bool) {
        // Of a chapter that is not here yet nobody knows the parts.
        let parts = match self.there == Some(self.at) {
            true => self.parts.len().max(1),
            false => 1,
        };
        match forward {
            true if self.part + 1 < parts => self.part += 1,
            true => self.open_chapter((self.at + 1).min(self.book.chapters.len() - 1), false),
            false if self.part > 0 => self.part -= 1,
            false if self.at > 0 => self.open_chapter(self.at - 1, true),
            false => {}
        }
    }

    pub fn is_first(&self) -> bool {
        self.at == 0 && self.part == 0
    }

    pub fn is_last(&self) -> bool {
        self.at + 1 == self.book.chapters.len() && self.part + 1 >= self.parts.len()
    }

    /// The answer is the pictures that are not on this part.
    async fn turn<H: Home>(&mut self, home: &H) -> Vec<String> {
        if self.there != Some(self.at) {
            self.there = Some(self.at);
            let blocks = self.book.chapter(&self.bytes, self.at);
            self.problem = blocks.as_ref().err().copied();
            self.parts = in_parts(blocks.unwrap_or_default());
            self.part = match self.from_the_end {
                true => self.parts.len().saturating_sub(1),
                false => 0,
            };
            // Its pictures come with the next step, when they are counted.
            return Vec::new();
        }
        let blocks = self.parts.get(self.part).into_iter().flatten();
        let mut wanted = Vec::new();
        for block in blocks {
            match block {
                Block::Picture(path, _) if !wanted.contains(path) => wanted.push(path.clone()),
                _ => {}
            }
        }
        let name = |path: &String| format!("{}.{path}", self.at);
        let names: BTreeSet<String> = wanted.iter().map(name).collect();
        let old = self.pictures.difference(&names).cloned().collect();
        self.pictures.retain(|name| names.contains(name));
        let mut room = MOST_PICTURE_BYTES;
        for path in &wanted {
            let name = format!("{}.{path}", self.at);
            let Some((item, kind)) = self.book.picture(path) else {
                continue;
            };
            // Without room, or when Home cannot show it, its words stand there.
            let size = item.size;
            if size > room || name.len() > 128 {
                continue;
            }
            room -= size;
            if self.pictures.contains(&name) {
                continue;
            }
            let Ok(picture) = zip::read(&self.bytes, item, MAX_PICTURE) else {
                continue;
            };
            if home.put_picture(&name, kind, &picture).await.is_ok() {
                self.pictures.insert(name);
            }
        }
        self.part_there = Some(self.part);
        old
    }
}

/// How much a block takes on a screen.
fn weight(block: &Block) -> (usize, usize) {
    match block {
        Block::Heading(_, runs)
        | Block::Paragraph(runs)
        | Block::Quote(runs)
        | Block::Item(_, runs) => {
            let words = runs.iter().map(|run| {
                let link = run.link.as_ref().map_or(0, String::len);
                run.text.len() + link + 32
            });
            (words.sum(), 0)
        }
        Block::Code(text) => (text.len(), 0),
        Block::Rule => (0, 0),
        Block::Picture(_, words) => (words.len(), 1),
    }
}

/// A chapter in parts that each fit a screen. A block that fits none by itself
/// was already cut by [`crate::markup`].
fn in_parts(blocks: Vec<Block>) -> Vec<Vec<Block>> {
    let mut parts: Vec<Vec<Block>> = vec![Vec::new()];
    let (mut words, mut pictures) = (0, 0);
    for block in blocks {
        let (more, picture) = weight(&block);
        let part = parts.last_mut().expect("a part");
        let full = part.len() >= MOST_ELEMENTS
            || words + more > MOST_WORDS
            || pictures + picture > MOST_PICTURES;
        if full && !part.is_empty() {
            parts.push(vec![block]);
            (words, pictures) = (more, picture);
        } else {
            part.push(block);
            (words, pictures) = (words + more, pictures + picture);
        }
    }
    parts
}

// -- a model --------------------------------------------------------------------

pub const MODEL: &str = "model";
/// One press or key turns this far, in radians, or comes this much nearer.
const TURN: f32 = 0.2;
const NEARER: f32 = 1.2;

impl Turning {
    fn looks(&mut self, look: Look) {
        self.drawn &= look == self.look;
        self.look = look;
    }

    /// A button of the screen or a key of the keyboard.
    fn told(&mut self, id: &str) {
        self.looks(match id {
            "turn.left" | "ArrowLeft" => self.look.turned(-TURN, 0.0),
            "turn.right" | "ArrowRight" => self.look.turned(TURN, 0.0),
            "turn.up" | "ArrowUp" => self.look.turned(0.0, TURN),
            "turn.down" | "ArrowDown" => self.look.turned(0.0, -TURN),
            "turn.nearer" | "Equal" | "NumpadAdd" => self.look.nearer(NEARER),
            "turn.farther" | "Minus" | "NumpadSubtract" => self.look.nearer(1.0 / NEARER),
            "turn.reset" | "Digit0" | "Home" => Look::default(),
            _ => self.look,
        });
    }

    /// The model follows the finger; the wheel brings it nearer.
    fn pointed(&mut self, pointer: &Pointer) {
        let at = (pointer.x, pointer.y);
        match pointer.kind {
            PointerKind::Down => self.held = Some(at),
            PointerKind::Up | PointerKind::Leave => self.held = None,
            PointerKind::Move => {
                let held = self.held.take().filter(|_| pointer.buttons & 1 != 0);
                let Some(from) = held else { return };
                self.held = Some(at);
                // All the way across is half around.
                let each = std::f32::consts::PI / stage::SIZE.0 as f32;
                let moved = |from: u32, to: u32| (to as f32 - from as f32) * each;
                let look = self.look;
                self.looks(look.turned(moved(from.0, at.0), moved(from.1, at.1)));
            }
            PointerKind::Wheel => {
                let steps = pointer.wheel_y.clamp(-1_000, 1_000) as f32 / 400.0;
                self.looks(self.look.nearer((-steps).exp()));
            }
        }
    }
}

// -- the picture of a sound ----------------------------------------------------

pub const SURFACE: &str = "sound";
pub const SURFACE_SIZE: (u32, u32) = (480, 64);
const BARS: usize = 60;
const MISSES: u8 = 3;

fn whole((width, height): (u32, u32)) -> Area {
    let (x, y) = (0, 0);
    Area {
        x,
        y,
        width,
        height,
    }
}

/// The loudest sample, 0 to 255.
fn loudness(samples: &[u8]) -> u8 {
    let samples = samples.chunks_exact(2);
    let loudest = samples.map(|it| i16::from_le_bytes([it[0], it[1]]).unsigned_abs());
    (loudest.max().unwrap_or(0) >> 7).min(255) as u8
}

impl Playing {
    pub fn seconds(&self) -> (u64, u64) {
        let rate = u64::from(self.wav.rate);
        (self.at / rate, self.wav.length.div_ceil(rate))
    }

    /// The last pieces as bars, the newest at the right.
    fn drawn(&self) -> Vec<u8> {
        const GROUND: u16 = 0x18e3;
        const BAR: u16 = 0x5d7f;
        let (width, height) = (SURFACE_SIZE.0 as usize, SURFACE_SIZE.1 as usize);
        let each = width / BARS;
        let first = BARS - self.levels.len().min(BARS);
        let mut points = Vec::with_capacity(width * height * 2);
        for y in 0..height {
            let off = (2 * y + 1).abs_diff(height);
            for x in 0..width {
                let bar = (x / each)
                    .checked_sub(first)
                    .and_then(|at| self.levels.get(at));
                let high = 2 + usize::from(*bar.unwrap_or(&0)) * (height - 8) / 255;
                let on = off < high && x % each < each - 2;
                points.extend(if on { BAR } else { GROUND }.to_le_bytes());
            }
        }
        points
    }

    /// Whether the picture has to go out. Home waits a second when nobody
    /// sees it, which a sound that plays cannot do again and again.
    fn wants_drawing(&self) -> bool {
        !self.drawn && (!self.runs || self.misses < MISSES)
    }

    async fn draw<H: Home>(&mut self, home: &H) -> Answer<()> {
        if !self.wants_drawing() {
            return Ok(());
        }
        let area = whole(SURFACE_SIZE);
        match home
            .show(0, SURFACE, Pixels::Rgb565, area, self.drawn())
            .await
        {
            Ok(true) => (self.drawn, self.misses) = (true, 0),
            Ok(false) => self.misses = self.misses.saturating_add(1),
            Err(why) if why.why == Why::Denied => return Err(why),
            Err(_) => {
                self.misses = self.misses.saturating_add(1);
                home.sleep(100).await;
            }
        }
        Ok(())
    }
}

impl App for Viewer {
    fn screen(&self, _window: u32, page: &mut Screen) {
        crate::screen::draw(self, page);
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer<()> {
        match &event {
            Event::Started(start) => self.started(start, home).await,
            Event::GrantEnded(_) => {}
            Event::Did(_) => self.heard(event, home).await,
        }
        Ok(())
    }

    fn is_live(&self) -> bool {
        let moves = match &self.shown {
            Some(Shown::Sound(playing)) => {
                playing.runs || (playing.wants_drawing() && !self.hidden)
            }
            Some(Shown::Model(turning)) => !turning.drawn && !self.hidden,
            _ => false,
        };
        self.opening.is_some() || moves || self.wants_a_page() || !self.passed.is_empty()
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer<()> {
        for name in std::mem::take(&mut self.passed) {
            // One that Home does not have any more is as good as forgotten.
            let _ = home.forget_picture(&name).await;
        }
        if self.opening.is_some() {
            self.read_on(home).await;
        } else if self.wants_a_page() {
            self.turn(home).await;
        } else if let Some(Shown::Sound(playing)) = &mut self.shown {
            match playing.runs {
                true => return self.play_on(home).await,
                false => return playing.draw(home).await,
            }
        } else {
            return self.draw_model(home).await;
        }
        Ok(())
    }
}
