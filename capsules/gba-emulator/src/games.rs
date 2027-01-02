//! The app: which game runs, what the person does with it, and what is saved.

use crate::keys::{shortcut, Held, Shortcut};
use crate::machine::{Machine, Refused as NoGame};
use crate::pace::Pace;
use crate::picture::Shown;
use crate::saves::{Checked, Known, Saves, SLOTS, UNREADABLE};
use crate::sound::{Sound, RATE};
use crate::start::{self, title_of, Handed, Now, Offer, Start};
use elastos_capsule_os::v3::words::MAX_PART;
use elastos_capsule_os::v3::{Answer, App, Event, Happening, Home, Pixels, Row, Screen, Tone, Why};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::task::Poll;

/// This app, as Home names it: games from Library save under it.
pub const OWN: &str = "gba-emulator";
/// The largest file that is taken for a game, as on the page.
const MOST: u64 = 64 * 1024 * 1024;
/// Home reads a file that was chosen in its list of Library only up to this
/// size. A game that was opened in Library itself has no such bound.
const FROM_THE_LIST: u64 = 16 * 1024 * 1024;
/// Work for one byte of a game that is read in and checked.
const READING: f64 = 45.0;
/// How loud a new window is, as on the page.
const VOLUME: u8 = 50;

const NO_GAME: &str = "The selected file is not a valid GBA game.";

/// Something the person should read, and how it is meant.
pub struct Said {
    pub text: String,
    pub tone: Tone,
}

/// A game on its way in.
pub struct Opening {
    pub title: String,
    saves: Option<String>,
    file: Handed,
    /// Bytes that are here.
    pub read: u64,
    checksum: Sha256,
}

impl Opening {
    pub fn size(&self) -> u64 {
        self.file.size
    }
}

/// What a slot shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Empty,
    Saved,
    /// Home could not read it, so nothing is written there either.
    Unavailable,
}

/// The game that runs.
pub struct Playing {
    pub title: String,
    pub size: (u32, u32),
    pub paused: bool,
    pub fast: bool,
    /// Nothing is kept of a game that was only opened to try it.
    pub saves: Option<Saves>,
    pub slots: [Slot; SLOTS],
    held: Held,
    shown: Shown,
    sound: Sound,
    points: Vec<u16>,
    heard: Vec<i16>,
}

pub struct Games<M> {
    machine: M,
    pace: Pace,
    pub offers: Vec<Offer>,
    pub more: u32,
    /// Counts up when `offers` change, so that Home asks for its rows again.
    pub offers_version: u64,
    pub opening: Option<Opening>,
    pub playing: Option<Playing>,
    /// The person looks at the list while their game waits.
    pub choosing: bool,
    /// Whether the person has to choose between this game and the kept one,
    /// and for which slot.
    pub differs: Option<usize>,
    pub said: Option<Said>,
    pub volume: u8,
    hidden: bool,
    /// The surface stood on the last screen that Home got.
    drawn: Cell<bool>,
    /// Nobody saw the last picture. The game waits until somebody does.
    blind: bool,
    /// The keyboard goes to the game as soon as it is on the screen.
    focus_wanted: bool,
    /// The picture has to go out once more, also of a game that waits.
    repaint: bool,
    set_clock: fn(Now),
}

impl<M: Machine + Default> Default for Games<M> {
    fn default() -> Self {
        Self::new(M::default(), |_| {})
    }
}

impl<M: Machine> Games<M> {
    pub fn new(machine: M, set_clock: fn(Now)) -> Self {
        Self {
            machine,
            pace: Pace::default(),
            offers: Vec::new(),
            more: 0,
            offers_version: 1,
            opening: None,
            playing: None,
            choosing: false,
            differs: None,
            said: None,
            volume: VOLUME,
            hidden: false,
            drawn: Cell::new(false),
            blind: false,
            focus_wanted: false,
            repaint: false,
            set_clock,
        }
    }

    fn say(&mut self, text: impl Into<String>, tone: Tone) {
        let text = text.into();
        self.said = Some(Said { text, tone });
    }

    fn fail(&mut self, text: impl Into<String>) {
        self.say(text, Tone::Bad);
    }

    /// Why nothing is saved at the moment, for the screen.
    pub fn stopped(&self) -> Option<&'static str> {
        self.playing.as_ref()?.saves.as_ref()?.stopped()
    }

    fn runs(&self) -> bool {
        let playing = self.playing.as_ref();
        playing.is_some_and(|playing| !playing.paused) && !self.hidden && !self.choosing
    }

    // -- opening -------------------------------------------------------------

    async fn started<H: Home>(&mut self, bytes: &[u8], home: &H) {
        let Start {
            game,
            games,
            more,
            now,
            problem,
        } = start::read(bytes);
        if let Some(now) = now {
            (self.set_clock)(now);
        }
        // A window that is asked for another game hears only about that one.
        if !games.is_empty() || self.offers.is_empty() {
            self.offers = games;
            self.more = more;
            self.offers_version += 1;
        }
        if let Some(problem) = problem {
            return self.fail(problem);
        }
        let Some(game) = game else { return };
        let title = game.name.clone();
        match game.file {
            Some(file) => self.open(title, game.saves, file, home).await,
            None => self.fail(format!("{title} could not be opened. Try again from Home.")),
        }
    }

    async fn open<H: Home>(
        &mut self,
        title: String,
        saves: Option<String>,
        file: Handed,
        home: &H,
    ) {
        // What the running game saved last has to be kept before it goes.
        if !self.settle(home).await {
            return;
        }
        if file.size == 0 || file.size > MOST {
            return self.fail(NO_GAME);
        }
        self.said = None;
        self.opening = Some(Opening {
            title,
            saves,
            file,
            read: 0,
            checksum: Sha256::new(),
        });
    }

    /// Sends what waits. `false`: it is not kept, and the person was told.
    async fn settle<H: Home>(&mut self, home: &H) -> bool {
        let saves = self.playing.as_mut().and_then(|it| it.saves.as_mut());
        let Some(saves) = saves else { return true };
        match saves.send(home).await {
            Ok(()) => true,
            Err(why) => {
                self.fail(why);
                false
            }
        }
    }

    /// Reads the next part of a game in, and starts it after the last one.
    async fn read_on<H: Home>(&mut self, home: &H) {
        if self.pace.is_out() {
            // A large game costs work. The app stays below what Home gives.
            home.sleep(100).await;
            self.pace.waited(100);
            return;
        }
        let Some(opening) = &mut self.opening else {
            return;
        };
        let left = opening.file.size - opening.read;
        let max = left.min(MAX_PART as u64) as u32;
        let part = read_part(&mut opening.file, opening.read, max, home).await;
        let part = match part {
            Ok(part) if part.is_empty() || part.len() > max as usize => {
                Err("it ended too early".to_string())
            }
            Ok(part) => Ok(part),
            Err(why) if why.why == Why::Invalid && opening.file.size > FROM_THE_LIST => {
                Err("it is large. Open it in Library instead".to_string())
            }
            Err(why) => Err(why.said),
        };
        let part = match part {
            Ok(part) => part,
            Err(why) => {
                let title = opening.title.clone();
                self.opening = None;
                self.leave_empty_console();
                return self.fail(format!("{title} could not be read: {why}"));
            }
        };
        if opening.read == 0 {
            // The first part is here, so the file can be read. Only now does
            // the game that ran make room.
            if let Err(why) = self.machine.cartridge(opening.file.size as usize) {
                self.opening = None;
                self.playing = None;
                return self.fail(no_game(why));
            }
            self.playing = None;
            self.choosing = false;
            self.differs = None;
        }
        self.machine.fill(opening.read as usize, &part);
        opening.checksum.update(&part);
        opening.read += part.len() as u64;
        self.pace.worked(part.len() as f64 * READING);
        if opening.read == opening.file.size {
            self.start_game(home).await;
        }
    }

    /// A game that was half read in is of no use.
    fn leave_empty_console(&mut self) {
        if self.playing.is_none() {
            self.machine.eject();
        }
    }

    async fn start_game<H: Home>(&mut self, home: &H) {
        let Some(opening) = self.opening.take() else {
            return;
        };
        let checksum: String = {
            let sum = opening.checksum.finalize();
            sum.iter().map(|byte| format!("{byte:02x}")).collect()
        };
        if opening
            .file
            .sha256
            .is_some_and(|expected| expected != checksum)
        {
            self.machine.eject();
            return self.fail("This game is not the one that Home checked. It was not started.");
        }
        let mut saves = opening.saves.map(|place| Saves::new(&place, &checksum));
        let mut save = Vec::new();
        let mut slots = [Slot::Empty; SLOTS];
        if let Some(saves) = &mut saves {
            let kept = match saves.ask(home).await {
                Ok(()) => saves.read(home, 0).await,
                Err(why) => Err(why),
            };
            match kept {
                Ok(kept) => save = kept,
                Err(_) => {
                    self.machine.eject();
                    return self.fail(UNREADABLE);
                }
            }
            for (slot, shown) in (1..).zip(&mut slots) {
                // Whether it can be read decides what the slot offers.
                let _ = saves.read(home, slot).await;
                *shown = shown_as(saves.known(slot));
            }
        }
        if let Err(why) = self.machine.power_on(&save) {
            self.machine.eject();
            return self.fail(no_game(why));
        }
        let mut points = Vec::new();
        let size = self.machine.picture(&mut points);
        self.playing = Some(Playing {
            title: opening.title,
            size,
            paused: false,
            fast: false,
            saves,
            slots,
            held: Held::default(),
            shown: Shown::default(),
            sound: Sound::default(),
            points,
            heard: Vec::new(),
        });
        self.blind = false;
        self.repaint = true;
        self.focus_wanted = true;
    }

    // -- playing -------------------------------------------------------------

    /// One sixtieth of a second: the game goes on, Home gets the picture and
    /// the sound, and a new saved game goes out.
    async fn play_on<H: Home>(&mut self, home: &H) -> Answer<()> {
        if !self.drawn.get() {
            return Ok(());
        }
        if std::mem::take(&mut self.focus_wanted) {
            // The game is there also when the keyboard cannot go to it.
            let _ = home.focus(0, SURFACE).await;
        }
        let runs = self.runs() && !self.blind;
        let volume = self.volume;
        let Some(playing) = &mut self.playing else {
            return Ok(());
        };
        let pictures = if runs {
            self.pace.pictures(playing.fast)
        } else {
            0
        };
        playing.heard.clear();
        let mut rate = 0;
        for _ in 0..pictures {
            let keys = playing.held.next();
            self.pace.ran(self.machine.frame(keys));
            rate = self.machine.sound(&mut playing.heard);
            if let (Some(saves), Some(save)) = (&mut playing.saves, self.machine.new_save()) {
                saves.wrote(save);
            }
        }
        let size = self.machine.picture(&mut playing.points);
        if size != playing.size {
            // The screen of the console changed its size, and the surface
            // follows with the next screen of the app.
            playing.size = size;
            playing.shown.forget();
            return Ok(());
        }
        let (area, data) = playing.shown.next(size, &playing.points);
        let seen = home.show(0, SURFACE, Pixels::Rgb565, area, data);
        let sound = playing.sound.next(&playing.heard, rate, pictures, volume);
        let play = async {
            match sound.is_empty() {
                true => None,
                false => Some(home.play(0, SURFACE, RATE, 2, sound).await),
            }
        };
        let due = playing.saves.as_mut().is_some_and(|it| it.is_due(!runs));
        let save = async {
            match (&mut playing.saves, due) {
                (Some(saves), true) => saves.send(home).await,
                _ => Ok(()),
            }
        };
        let (seen, waits, saved) = all(seen, play, save).await;
        match waits {
            // Too much waits already. This piece is not heard.
            Some(Err(why)) if why.why == Why::Unavailable => playing.sound.waits(u32::MAX),
            Some(Err(why)) if why.why == Why::Denied => return Err(why),
            Some(Ok(milliseconds)) => playing.sound.waits(milliseconds),
            _ => {}
        }
        self.repaint = false;
        self.blind = false;
        match seen {
            Ok(true) => {}
            // Nobody saw it, or a page began to look only now. The game waits
            // for the next picture, which is a whole one.
            Ok(false) => {
                playing.shown.forget();
                playing.held.let_go();
                self.repaint = true;
                self.blind = true;
            }
            Err(why) if why.why == Why::Denied => return Err(why),
            // The surface is not there just now, or Home is busy.
            Err(_) => {
                playing.shown.forget();
                self.repaint = true;
                home.sleep(16).await;
            }
        }
        if let Err(why) = saved {
            self.fail(why);
        }
        Ok(())
    }

    // -- what the person does ------------------------------------------------

    async fn pause<H: Home>(&mut self, paused: bool, home: &H) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        playing.paused = paused;
        playing.held.let_go();
        if paused {
            self.settle(home).await;
        }
    }

    async fn save_state<H: Home>(&mut self, slot: usize, home: &H) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        let Some(saves) = &mut playing.saves else {
            return self.fail("Nothing is kept of a game that was only opened to try it.");
        };
        if let Some(why) = saves.stopped() {
            return self.fail(why);
        }
        if *saves.known(slot) == Known::Unread {
            return self.fail(format!(
                "State {slot} could not be read. Saving is unavailable."
            ));
        }
        let Some(state) = self.machine.keep_state() else {
            return self.fail(format!("State {slot} could not be saved."));
        };
        match saves.write(home, slot, state).await {
            Ok(()) => {
                playing.slots[slot - 1] = Slot::Saved;
                self.say(format!("State {slot} saved"), Tone::Good);
            }
            Err(why) => self.fail(why),
        }
    }

    async fn load_state<H: Home>(&mut self, slot: usize, home: &H) {
        let Some(playing) = &mut self.playing else {
            return;
        };
        let Some(saves) = &mut playing.saves else {
            return self.fail("Nothing is kept of a game that was only opened to try it.");
        };
        if let Some(why) = saves.stopped() {
            return self.fail(why);
        }
        let state = match saves.read(home, slot).await {
            Ok(state) => state,
            Err(_) => {
                playing.slots[slot - 1] = Slot::Unavailable;
                return self.fail("Saved data is unavailable. The game goes on as it was.");
            }
        };
        playing.slots[slot - 1] = shown_as(saves.known(slot));
        if state.is_empty() {
            return self.fail(format!("State {slot} is empty."));
        }
        if !self.machine.take_state(&state) {
            return self.fail(format!("State {slot} could not be loaded."));
        }
        self.repaint = true;
        self.say(format!("State {slot} loaded"), Tone::Good);
    }

    /// "Check saved data", after a save that Home did not take.
    async fn check<H: Home>(&mut self, home: &H) {
        let saves = self.playing.as_mut().and_then(|it| it.saves.as_mut());
        let Some(saves) = saves else { return };
        match saves.check(home).await {
            Ok(Checked::GoesOn) => self.goes_on(),
            Ok(Checked::Differs(slot)) => self.differs = Some(slot),
            Err(why) => self.fail(why.said),
        }
    }

    /// The person gives this game up for the one that is kept.
    async fn take_kept<H: Home>(&mut self, home: &H) {
        let Some(slot) = self.differs.take() else {
            return;
        };
        let saves = self.playing.as_mut().and_then(|it| it.saves.as_mut());
        let Some(saves) = saves else { return };
        // Read once more: something may have changed while they thought about it.
        let bytes = match saves.take(home, slot).await {
            Ok(bytes) => bytes,
            Err(why) => return self.fail(why.said),
        };
        let taken = match slot {
            0 => self.machine.restart(&bytes).is_ok(),
            _ => self.machine.take_state(&bytes),
        };
        if !taken {
            if slot == 0 {
                // The console is off now. What is kept is as it was.
                self.machine.eject();
                self.playing = None;
            }
            return self.fail("The stored game could not be loaded.");
        }
        saves.took();
        if let (Some(playing), true) = (&mut self.playing, slot > 0) {
            playing.slots[slot - 1] = Slot::Saved;
        }
        self.goes_on();
    }

    fn goes_on(&mut self) {
        self.repaint = true;
        self.say("Saved data checked. Automatic saving resumed.", Tone::Good);
    }

    async fn pressed<H: Home>(&mut self, id: &str, press: Option<u64>, home: &H) -> Answer<()> {
        let number = |id: &str| id.rsplit('.').next().and_then(|it| it.parse().ok());
        match id {
            "pause" => {
                let paused = self.playing.as_ref().is_some_and(|it| it.paused);
                self.pause(!paused, home).await;
            }
            "check" => self.check(home).await,
            "choose" => {
                self.choosing = true;
                if let Some(playing) = &mut self.playing {
                    playing.held.let_go();
                    playing.shown.forget();
                }
                self.settle(home).await;
            }
            "back" => self.choosing = false,
            "library" => {
                if let Err(why) = home.open_app(press, "library", "{}").await {
                    self.fail(why.said);
                }
            }
            id if id.starts_with("save.") => {
                if let Some(slot @ 1..=SLOTS) = number(id) {
                    self.save_state(slot, home).await;
                }
            }
            id if id.starts_with("load.") => {
                if let Some(slot @ 1..=SLOTS) = number(id) {
                    self.load_state(slot, home).await;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn key<H: Home>(&mut self, code: &str, down: bool, repeated: bool, home: &H) {
        match shortcut(code) {
            Some(_) if !down || repeated => {}
            Some(Shortcut::Save(slot)) => self.save_state(slot, home).await,
            Some(Shortcut::Load(slot)) => self.load_state(slot, home).await,
            None if repeated => {}
            None => {
                if let Some(playing) = &mut self.playing {
                    playing.held.press(code, down);
                }
            }
        }
    }

    async fn heard<H: Home>(&mut self, event: Event, home: &H) -> Answer<()> {
        let press = event.press();
        let files = event.files("open").or_else(|| event.files("games"));
        let files = files.or_else(|| event.files(SURFACE));
        if let Some(file) = files.and_then(|files| files.first()) {
            let title = title_of(&file.name);
            self.open(title, Some(OWN.into()), file.into(), home).await;
            return Ok(());
        }
        let Some(what) = event.what() else {
            return Ok(());
        };
        match what {
            Happening::Pressed(id) => self.pressed(id, press, home).await?,
            Happening::RowOpened(list, id) if list == "games" => {
                // Home opens it: it checks the game and hands it to this app.
                if let Err(why) = home.open_app(press, id, "{}").await {
                    self.fail(why.said);
                }
            }
            Happening::Toggled(id, on) if id == "fast" => {
                if let Some(playing) = &mut self.playing {
                    playing.fast = *on;
                }
            }
            Happening::Slid(id, value) if id == "volume" => {
                self.volume = (*value).clamp(0, 100) as u8;
            }
            Happening::Confirmed(id) if id == "differs" => self.take_kept(home).await,
            Happening::Left(id) if id == "differs" => self.differs = None,
            Happening::Left(id) if id == "reading" => {
                self.opening = None;
                self.leave_empty_console();
            }
            Happening::FilesRefused(_, why) => self.fail(why.clone()),
            Happening::Key(id, key) if id == SURFACE => {
                self.key(&key.code, key.down, key.repeated, home).await;
            }
            Happening::Pad(id, pad) if id == SURFACE => {
                if let Some(playing) = &mut self.playing {
                    playing.held.pad(pad);
                }
            }
            Happening::SurfaceActive(id, false) if id == SURFACE => self.let_go(),
            Happening::WindowHidden => {
                self.hidden = true;
                self.let_go();
                self.settle(home).await;
            }
            // Only confirm a close once Home has the last save. On failure
            // the same window keeps the game and its Check saved data button.
            Happening::WindowClosed => {
                self.let_go();
                let saved = self.settle(home).await;
                self.hidden = saved;
                if saved {
                    home.close_window(0).await?;
                }
            }
            Happening::WindowShown(_) => {
                self.hidden = false;
                self.repaint = true;
                if let Some(playing) = &mut self.playing {
                    playing.shown.forget();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn let_go(&mut self) {
        if let Some(playing) = &mut self.playing {
            playing.held.let_go();
        }
    }
}

impl<M: Machine> App for Games<M> {
    fn screen(&self, _window: u32, page: &mut Screen) {
        self.drawn.set(crate::screen::draw(self, page));
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer<()> {
        match &event {
            Event::Started(start) => {
                self.started(start, home).await;
                Ok(())
            }
            Event::GrantEnded(_) => Ok(()),
            Event::Did(_) => self.heard(event, home).await,
        }
    }

    fn rows(&self, _window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        match list {
            "games" => crate::screen::rows(self, first, count),
            _ => Vec::new(),
        }
    }

    fn is_live(&self) -> bool {
        let waits = self.playing.is_none() || self.choosing || self.hidden;
        self.opening.is_some() || (!waits && (self.runs() || self.repaint))
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer<()> {
        match self.opening.is_some() {
            true => {
                self.read_on(home).await;
                Ok(())
            }
            false => self.play_on(home).await,
        }
    }
}

/// Goes on with all three until each has its answer.
async fn all<A, B, C>(
    first: impl Future<Output = A>,
    second: impl Future<Output = B>,
    third: impl Future<Output = C>,
) -> (A, B, C) {
    let (mut first, mut second, mut third) = (pin!(first), pin!(second), pin!(third));
    let (mut one, mut two, mut three) = (None, None, None);
    std::future::poll_fn(move |context| {
        if one.is_none() {
            one = ready(first.as_mut().poll(context));
        }
        if two.is_none() {
            two = ready(second.as_mut().poll(context));
        }
        if three.is_none() {
            three = ready(third.as_mut().poll(context));
        }
        match (&one, &two, &three) {
            (Some(_), Some(_), Some(_)) => {
                Poll::Ready(one.take().zip(two.take()).zip(three.take()))
            }
            _ => Poll::Pending,
        }
    })
    .await
    .map(|((one, two), three)| (one, two, three))
    .expect("three answers")
}

fn ready<T>(poll: Poll<T>) -> Option<T> {
    match poll {
        Poll::Ready(answer) => Some(answer),
        Poll::Pending => None,
    }
}

/// A part of a file. The right to the game that Home opened the app with is
/// asked for with the first one.
async fn read_part<H: Home>(file: &mut Handed, from: u64, max: u32, home: &H) -> Answer<Vec<u8>> {
    if file.grant.is_empty() {
        let right = home.allow(&file.resource, "read", "Open the game");
        file.grant = right.await?.id;
    }
    home.read_part(&file.grant, from, max).await
}

/// The name of the picture on the screen.
pub const SURFACE: &str = "screen";

fn no_game(why: NoGame) -> &'static str {
    match why {
        NoGame::NotAGame => NO_GAME,
        NoGame::TooLarge => "This game is too large for the console.",
    }
}

fn shown_as(known: &Known) -> Slot {
    match known {
        Known::Unread => Slot::Unavailable,
        Known::Nothing => Slot::Empty,
        Known::Version(_) => Slot::Saved,
    }
}
