//! The engine itself. Every number that starts with `AT_` is a place in the
//! `mCore` of the pinned engine, see `UPSTREAM.md`; `scripts/gba-engine.test.mjs`
//! holds them to the file.

use crate::calendar::local_parts;
use crate::numbers::{ANSWERS, CALLBACKS, OWN_FUNCTIONS, WINDOW_PAGES};
use crate::{state_is_whole, Moment, Picture, Refused, MOST_CARTRIDGE};
use std::cell::{Cell, RefCell, UnsafeCell};

static IMAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mgba.image"));
/// Behind the engine's own functions stand the answers of `build/plan.rs`, and
/// behind those the callbacks.
const FIRST_ANSWER: u32 = OWN_FUNCTIONS;
const FIRST_CALLBACK: u32 = FIRST_ANSWER + ANSWERS as u32;
const TABLE: usize = (FIRST_CALLBACK + CALLBACKS) as usize;
const WINDOW: usize = WINDOW_PAGES as usize * 65_536;

/// All of the engine's memory. A pointer of the engine is a place in here.
#[repr(C, align(65536))]
pub struct Window(UnsafeCell<[u8; WINDOW]>);
// The app has one thread.
unsafe impl Sync for Window {}
#[used]
#[export_name = "gba_engine_window"]
pub static MEMORY: Window = Window(UnsafeCell::new([0; WINDOW]));

type At = u32;

extern "C" {
    static mut gba_engine_table: [u32; TABLE];
    fn gba_engine_turns() -> u32;
    fn mgba___wasm_call_ctors();
    fn mgba_emscripten_builtin_malloc(size: u32) -> At;
    fn mgba_emscripten_builtin_memalign(align: u32, size: u32) -> At;
    fn mgba_emscripten_builtin_free(at: At);
    fn mgba_GBAIsROM(file: At) -> u32;
    fn mgba_GBIsROM(file: At) -> u32;
    fn mgba_GBACoreCreate() -> At;
    fn mgba_GBCoreCreate() -> At;
    fn mgba_ConfigurationInit(config: At);
    fn mgba_mCoreConfigDeinit(config: At);
    fn mgba_VFileFromConstMemory(at: At, size: u32) -> At;
    fn mgba_VFileMemChunk(at: At, size: u32) -> At;
    fn mgba_mAudioBufferRead(buffer: At, to: At, count: u32) -> u32;
    fn mgba_mCoreSaveState(core: At, slot: i32, flags: i32) -> u32;
    fn mgba_mCoreLoadStateNamed(core: At, file: At, flags: i32) -> u32;
}

/// What a kept state holds: the picture, the saved game, cheats, the clock
/// and when it was made. The page asked for the same.
const EVERYTHING: i32 = 31;

const AT_STATE_FOLDER: At = 4136;
const AT_CONFIG: At = 4160;
const AT_INIT: At = 4512;
const AT_DEINIT: At = 4516;
const AT_VIDEO_SIZE: At = 4548;
const AT_SET_VIDEO: At = 4560;
const AT_SOUND_RATE: At = 4576;
const AT_SOUND: At = 4580;
const AT_SET_SOUND_SIZE: At = 4584;
const AT_LOAD_ROM: At = 4608;
const AT_LOAD_SAVE: At = 4612;
const AT_RESET: At = 4644;
const AT_RUN_FRAME: At = 4648;
const AT_SET_KEYS: At = 4680;

const FILE_CLOSE: At = 0;
const FILE_TRUNCATE: At = 28;
const FILE_SYNC: At = 36;
const FILE_BYTES: At = 40;
const FILE_LEN: At = 44;
const FOLDER_OPEN: At = 12;

const SAVE_SYNCED: u32 = FIRST_CALLBACK;
const STATE_OPENED: u32 = FIRST_CALLBACK + 1;
const STATE_CLOSED: u32 = FIRST_CALLBACK + 2;
const LOGGED: u32 = FIRST_CALLBACK + 3;

/// Where the engine looks for who takes its log.
const AT_LOGGER: At = 283_196;
/// The largest screen: a Game Boy game with a border around it.
const VIDEO_STRIDE: u32 = 256;
const VIDEO_LINES: u32 = 224;
const SOUND_PART: u32 = 1024;
/// Room for the largest saved game with its clock behind it. A saved game must
/// never move while the engine writes to it.
const MOST_SAVE: u32 = 256 * 1024;

thread_local! {
    static CLOCK: Cell<fn() -> Moment> = const { Cell::new(Moment::default as fn() -> Moment) };
    static SYNCED: Cell<bool> = const { Cell::new(false) };
    static KEPT: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    static OLD_CLOSE: Cell<u32> = const { Cell::new(0) };
}

fn place(at: At, len: usize) -> *mut u8 {
    assert!(at as usize <= WINDOW && len <= WINDOW - at as usize);
    // SAFETY: inside the window, as just checked.
    unsafe { MEMORY.0.get().cast::<u8>().add(at as usize) }
}

fn load(at: At) -> u32 {
    // SAFETY: `place` checks the bounds; the window has no other owner.
    unsafe { place(at, 4).cast::<u32>().read_unaligned() }
}

fn store(at: At, value: u32) {
    // SAFETY: as in `load`.
    unsafe { place(at, 4).cast::<u32>().write_unaligned(value) }
}

fn bytes(at: At, len: u32) -> Vec<u8> {
    // SAFETY: as in `load`. The bytes are copied before anything else runs.
    unsafe { std::slice::from_raw_parts(place(at, len as usize), len as usize) }.to_vec()
}

/// A copy of `content` that the engine has.
fn give(content: &[u8]) -> Option<At> {
    let len = u32::try_from(content.len()).ok()?;
    // SAFETY: the engine is started; an answer of 0 means there is no room.
    let at = unsafe { mgba_emscripten_builtin_malloc(len.max(1)) };
    if at == 0 {
        return None;
    }
    // SAFETY: `place` checks the bounds and the two never overlap.
    unsafe {
        std::ptr::copy_nonoverlapping(content.as_ptr(), place(at, content.len()), content.len())
    };
    Some(at)
}

/// A function of the engine by its number in the engine's own table.
macro_rules! function {
    ($number:expr, fn($($takes:ty),*) $(-> $gives:ty)?) => {{
        let number = $number as usize;
        assert!(number != 0 && number < TABLE);
        // SAFETY: the linker filled this place with a function, and a call
        // with another shape than its own ends the app.
        let at = unsafe { (*std::ptr::addr_of!(gba_engine_table))[number] };
        assert!(at != 0);
        unsafe { std::mem::transmute::<usize, extern "C" fn($($takes),*) $(-> $gives)?>(at as usize) }
    }};
}

fn answer(number: u32, function: usize) {
    // SAFETY: one thread, and no call through the table is under way.
    unsafe { (*std::ptr::addr_of_mut!(gba_engine_table))[number as usize] = function as u32 };
}

extern "C" fn copy(to: At, from: At, len: u32) {
    // SAFETY: both ends are checked; `copy` allows that they overlap.
    unsafe {
        std::ptr::copy(
            place(from, len as usize),
            place(to, len as usize),
            len as usize,
        )
    };
}

extern "C" fn date_now() -> f64 {
    CLOCK.get()().unix_ms
}

extern "C" fn always() -> u32 {
    1
}

extern "C" fn no_more_room(_: u32) -> u32 {
    0
}

/// The parts of a day in the person's own time, as the engine's C wants them.
extern "C" fn local_time(low: u32, high: u32, to: At) {
    let seconds = i64::from(high) << 32 | i64::from(low);
    let parts = local_parts(seconds, CLOCK.get()().minutes_east);
    for (at, part) in (to..).step_by(4).zip(parts) {
        store(at, part as u32);
    }
}

extern "C" fn save_synced(_file: At, _from: At, _len: u32) -> u32 {
    SYNCED.set(true);
    1
}

/// The engine opens the file of a state. It gets an empty one in memory.
extern "C" fn state_opened(_folder: At, _name: At, _mode: u32) -> At {
    // SAFETY: the engine is running; 0 says that there is no file.
    let file = unsafe { mgba_VFileMemChunk(0, 0) };
    if file != 0 {
        OLD_CLOSE.set(load(file + FILE_CLOSE));
        store(file + FILE_CLOSE, STATE_CLOSED);
    }
    file
}

extern "C" fn state_closed(file: At) -> u32 {
    let content = bytes(load(file + FILE_BYTES), load(file + FILE_LEN));
    KEPT.replace(Some(content));
    function!(OLD_CLOSE.get(), fn(At) -> u32)(file)
}

extern "C" fn logged(_logger: At, _category: u32, _level: u32, _words: At, _values: At) {}

/// The console, with a game in it or without one. There is one in an app.
pub struct Console {
    core: At,
    cartridge: At,
    cartridge_len: u32,
    save: At,
    video: At,
    part: At,
    folder: At,
    keys: u16,
    synced: Option<Vec<u8>>,
}

impl Console {
    /// Switches it on. `clock` is asked when a game looks at its own clock.
    /// Call it once in the life of the app.
    pub fn start(clock: fn() -> Moment) -> Self {
        CLOCK.set(clock);
        let mut rest = IMAGE;
        while let Some((head, after)) = rest.split_at_checked(8) {
            let at = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
            // SAFETY: the window is not in use yet and `place` checks bounds.
            unsafe { std::ptr::copy_nonoverlapping(after.as_ptr(), place(at, len), len) };
            rest = &after[len..];
        }
        // In the order of `answers` in `build/plan.rs`.
        for (number, function) in (FIRST_ANSWER..).zip([
            copy as extern "C" fn(At, At, u32) as usize,
            date_now as extern "C" fn() -> f64 as usize,
            date_now as extern "C" fn() -> f64 as usize,
            local_time as extern "C" fn(u32, u32, At) as usize,
            always as extern "C" fn() -> u32 as usize,
            no_more_room as extern "C" fn(u32) -> u32 as usize,
        ]) {
            answer(number, function);
        }
        answer(
            SAVE_SYNCED,
            save_synced as extern "C" fn(At, At, u32) -> u32 as usize,
        );
        answer(
            STATE_OPENED,
            state_opened as extern "C" fn(At, At, u32) -> At as usize,
        );
        answer(
            STATE_CLOSED,
            state_closed as extern "C" fn(At) -> u32 as usize,
        );
        answer(
            LOGGED,
            logged as extern "C" fn(At, u32, u32, At, At) as usize,
        );
        // SAFETY: the memory is in place and every answer stands.
        unsafe { mgba___wasm_call_ctors() };
        let room = |len: usize| give(&vec![0; len]).expect("room for the console itself");
        let logger = room(8);
        store(logger, LOGGED);
        store(AT_LOGGER, logger);
        let folder = room(24);
        store(folder + FOLDER_OPEN, STATE_OPENED);
        Self {
            core: 0,
            cartridge: 0,
            cartridge_len: 0,
            save: 0,
            video: room((VIDEO_STRIDE * VIDEO_LINES * 4) as usize),
            part: room(SOUND_PART as usize * 4),
            folder,
            keys: 0,
            synced: None,
        }
    }

    pub fn running(&self) -> bool {
        self.core != 0
    }

    /// Takes the game out and makes room for another of `len` bytes.
    pub fn cartridge(&mut self, len: usize) -> Result<(), Refused> {
        self.eject();
        if len == 0 {
            return Err(Refused::NotAGame);
        }
        if len > MOST_CARTRIDGE {
            return Err(Refused::TooLarge);
        }
        // SAFETY: an answer of 0 means there is no room.
        self.cartridge = unsafe { mgba_emscripten_builtin_memalign(4096, len as u32) };
        if self.cartridge == 0 {
            return Err(Refused::TooLarge);
        }
        self.cartridge_len = len as u32;
        Ok(())
    }

    /// Writes a part of the game there, so that it is never in memory twice.
    /// What does not fit is left out, and so is everything once it runs.
    pub fn fill(&mut self, from: usize, part: &[u8]) {
        let room = (self.cartridge_len as usize).saturating_sub(from);
        let len = part.len().min(room);
        if self.core == 0 && len > 0 {
            let to = place(self.cartridge + from as u32, len);
            // SAFETY: inside the cartridge, which nobody reads yet.
            unsafe { std::ptr::copy_nonoverlapping(part.as_ptr(), to, len) };
        }
    }

    /// Starts the game in the cartridge with its saved game, or without one.
    pub fn power_on(&mut self, save: &[u8]) -> Result<(), Refused> {
        self.power_off();
        // SAFETY for all of this: the calls are the engine's own start, in the
        // order of its page, with places it gave out itself.
        let rom = unsafe { mgba_VFileFromConstMemory(self.cartridge, self.cartridge_len) };
        if rom == 0 {
            return Err(Refused::TooLarge);
        }
        let core = unsafe {
            if mgba_GBAIsROM(rom) != 0 {
                mgba_GBACoreCreate()
            } else if mgba_GBIsROM(rom) != 0 {
                mgba_GBCoreCreate()
            } else {
                self.close(rom);
                self.eject();
                return Err(Refused::NotAGame);
            }
        };
        if core == 0 || function!(load(core + AT_INIT), fn(At) -> u32)(core) == 0 {
            self.eject();
            return Err(Refused::TooLarge);
        }
        for part in [0, 72, 144] {
            unsafe { mgba_ConfigurationInit(core + AT_CONFIG + part) };
        }
        // Whose settings they are. It frees the name with them.
        let owner = give(b"ports.wasm\0");
        store(core + AT_CONFIG + 216, owner.unwrap_or_default());
        self.core = core;
        if owner.is_none() {
            self.eject();
            return Err(Refused::TooLarge);
        }
        if function!(load(core + AT_LOAD_ROM), fn(At, At) -> u32)(core, rom) == 0 {
            self.eject();
            return Err(Refused::NotAGame);
        }
        self.insert_save(save)?;
        function!(load(core + AT_SET_VIDEO), fn(At, At, u32))(core, self.video, VIDEO_STRIDE);
        function!(load(core + AT_SET_SOUND_SIZE), fn(At, u32))(core, SOUND_PART);
        function!(load(core + AT_RESET), fn(At))(core);
        Ok(())
    }

    fn insert_save(&mut self, save: &[u8]) -> Result<(), Refused> {
        let content = give(save).ok_or(Refused::TooLarge)?;
        let len = save.len() as u32;
        // SAFETY: the engine copies `content` and gives 0 without room.
        let file = unsafe { mgba_VFileMemChunk(content, len) };
        unsafe { mgba_emscripten_builtin_free(content) };
        if file == 0 {
            self.eject();
            return Err(Refused::TooLarge);
        }
        // Once this large, it stays where it is.
        let resize = function!(load(file + FILE_TRUNCATE), fn(At, u32));
        resize(file, MOST_SAVE.max(len));
        resize(file, len);
        store(file + FILE_SYNC, SAVE_SYNCED);
        self.save = file;
        let core = self.core;
        function!(load(core + AT_LOAD_SAVE), fn(At, At) -> u32)(core, file);
        Ok(())
    }

    fn close(&self, file: At) {
        function!(load(file + FILE_CLOSE), fn(At) -> u32)(file);
    }

    /// Switches the game off. It stays in the cartridge.
    fn power_off(&mut self) {
        if self.core != 0 {
            // SAFETY: a core that was started has its settings.
            unsafe { mgba_mCoreConfigDeinit(self.core + AT_CONFIG) };
            // The engine closes the saved game with it.
            function!(load(self.core + AT_DEINIT), fn(At))(self.core);
        }
        (self.core, self.save, self.keys, self.synced) = (0, 0, 0, None);
        SYNCED.set(false);
    }

    /// Starts the same game again with another saved game.
    pub fn restart(&mut self, save: &[u8]) -> Result<(), Refused> {
        self.power_off();
        self.power_on(save)
    }

    /// Switches the game off and takes it out.
    pub fn eject(&mut self) {
        self.power_off();
        if self.cartridge != 0 {
            // SAFETY: the engine gave it out and the core that read it is gone.
            unsafe { mgba_emscripten_builtin_free(self.cartridge) };
        }
        (self.cartridge, self.cartridge_len) = (0, 0);
    }

    /// One sixtieth of a second of the game. `keys` has a bit for each key, in
    /// the order A, B, Select, Start, Right, Left, Up, Down, R, L.
    pub fn frame(&mut self, keys: u16) {
        if self.core == 0 {
            return;
        }
        if keys != self.keys {
            self.keys = keys;
            let press = function!(load(self.core + AT_SET_KEYS), fn(At, u32));
            press(self.core, u32::from(keys));
        }
        function!(load(self.core + AT_RUN_FRAME), fn(At))(self.core);
        if SYNCED.replace(false) && self.save != 0 {
            let content = bytes(load(self.save + FILE_BYTES), load(self.save + FILE_LEN));
            self.synced = Some(content);
        }
    }

    /// The saved game, when the game wrote it since the last call.
    pub fn new_save(&mut self) -> Option<Vec<u8>> {
        self.synced.take()
    }

    pub fn picture(&self) -> Option<Picture<'_>> {
        if self.core == 0 {
            return None;
        }
        let size = function!(load(self.core + AT_VIDEO_SIZE), fn(At, At, At));
        size(self.core, self.part, self.part + 4);
        let (width, height) = (load(self.part), load(self.part + 4));
        let len = (VIDEO_STRIDE * VIDEO_LINES) as usize;
        let fits = width <= VIDEO_STRIDE && height <= VIDEO_LINES;
        let at = place(self.video, len * 4).cast::<u32>();
        fits.then(|| Picture {
            width,
            height,
            stride: VIDEO_STRIDE,
            // SAFETY: the engine gave this place, whole and in step, to the
            // picture; it writes there only inside `frame`.
            points: unsafe { std::slice::from_raw_parts(at, len) },
        })
    }

    /// Adds what was heard since the last call: left and right in turn. The
    /// answer is how many pairs make a second.
    pub fn sound(&mut self, to: &mut Vec<i16>) -> u32 {
        if self.core == 0 {
            return 0;
        }
        let buffer = function!(load(self.core + AT_SOUND), fn(At) -> At)(self.core);
        loop {
            // SAFETY: `part` has room for this many pairs.
            let count = unsafe { mgba_mAudioBufferRead(buffer, self.part, SOUND_PART) };
            let heard = bytes(self.part, count * 4);
            let samples = heard.chunks_exact(2);
            to.extend(samples.map(|it| i16::from_le_bytes([it[0], it[1]])));
            if count < SOUND_PART {
                break;
            }
        }
        function!(load(self.core + AT_SOUND_RATE), fn(At) -> u32)(self.core)
    }

    /// The whole console as it stands, in the format of the page: a picture
    /// that carries the state.
    pub fn keep_state(&mut self) -> Option<Vec<u8>> {
        if self.core == 0 {
            return None;
        }
        KEPT.replace(None);
        store(self.core + AT_STATE_FOLDER, self.folder);
        // SAFETY: a game runs and the folder answers with a file in memory.
        let kept = unsafe { mgba_mCoreSaveState(self.core, 1, EVERYTHING) };
        store(self.core + AT_STATE_FOLDER, 0);
        KEPT.replace(None)
            .filter(|state| kept != 0 && !state.is_empty())
    }

    /// Puts the console back to a kept state. `false` changes nothing.
    pub fn take_state(&mut self, state: &[u8]) -> bool {
        if self.core == 0 || !state_is_whole(state) {
            return false;
        }
        let Some(content) = give(state) else {
            return false;
        };
        // SAFETY: the engine reads `content` until the file is closed.
        unsafe {
            let file = mgba_VFileFromConstMemory(content, state.len() as u32);
            let taken = file != 0 && mgba_mCoreLoadStateNamed(self.core, file, EVERYTHING) != 0;
            if file != 0 {
                self.close(file);
            }
            mgba_emscripten_builtin_free(content);
            taken
        }
    }

    /// How many instructions of the game ran since the last call: the measure
    /// of the work that the app had with it.
    pub fn work(&self) -> u32 {
        // SAFETY: reads and clears one number.
        unsafe { gba_engine_turns() }
    }
}
