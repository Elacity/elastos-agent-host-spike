//! The engine with a plain interface: numbers in, numbers out. A test runs it
//! beside the page's own engine and compares every picture, every sound, every
//! saved game and every kept state.

use gba_engine::{Console, Moment};
use std::cell::{Cell, RefCell};

thread_local! {
    static CONSOLE: RefCell<Option<Console>> = const { RefCell::new(None) };
    static CLOCK: Cell<Moment> = const { Cell::new(Moment { unix_ms: 0.0, minutes_east: 0 }) };
    static SHARED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn with<T>(run: impl FnOnce(&mut Console) -> T) -> T {
    CONSOLE.with_borrow_mut(|console| {
        run(console.get_or_insert_with(|| Console::start(|| CLOCK.get())))
    })
}

/// Makes room for bytes from the test, or tells where the answer stands.
#[no_mangle]
pub extern "C" fn shared(len: usize) -> usize {
    SHARED.with_borrow_mut(|shared| {
        shared.clear();
        shared.resize(len, 0);
        shared.as_ptr() as usize
    })
}

fn tell(bytes: Vec<u8>) -> u64 {
    SHARED.with_borrow_mut(|shared| {
        *shared = bytes;
        (shared.as_ptr() as u64) << 32 | shared.len() as u64
    })
}

#[no_mangle]
pub extern "C" fn clock(unix_ms: f64, minutes_east: i32) {
    CLOCK.set(Moment {
        unix_ms,
        minutes_east,
    });
}

/// The shared bytes go into the cartridge.
#[no_mangle]
pub extern "C" fn cartridge() -> i32 {
    SHARED.with_borrow(|shared| {
        with(|console| match console.cartridge(shared.len()) {
            Ok(()) => {
                // In parts, as the app does.
                for (at, part) in (0..).step_by(700_001).zip(shared.chunks(700_001)) {
                    console.fill(at, part);
                }
                0
            }
            Err(why) => why as i32 + 1,
        })
    })
}

/// The shared bytes are the saved game.
#[no_mangle]
pub extern "C" fn power_on() -> i32 {
    let save = SHARED.take();
    with(|console| match console.power_on(&save) {
        Ok(()) => 0,
        Err(why) => why as i32 + 1,
    })
}

/// The same game again, with the shared bytes as its saved game.
#[no_mangle]
pub extern "C" fn restart() -> i32 {
    let save = SHARED.take();
    with(|console| match console.restart(&save) {
        Ok(()) => 0,
        Err(why) => why as i32 + 1,
    })
}

#[no_mangle]
pub extern "C" fn frame(keys: u32) -> u32 {
    with(|console| {
        console.frame(keys as u16);
        console.work()
    })
}

#[no_mangle]
pub extern "C" fn picture() -> u64 {
    tell(with(|console| {
        let mut out = Vec::new();
        let Some(picture) = console.picture() else {
            return out;
        };
        out.extend(picture.width.to_le_bytes());
        out.extend(picture.height.to_le_bytes());
        for line in picture.points.chunks(picture.stride as usize) {
            if out.len() < 8 + (picture.width * picture.height * 4) as usize {
                let line = &line[..picture.width as usize];
                out.extend(line.iter().flat_map(|point| point.to_le_bytes()));
            }
        }
        out
    }))
}

/// The rate, then the samples.
#[no_mangle]
pub extern "C" fn sound() -> u64 {
    let mut samples = Vec::new();
    let rate = with(|console| console.sound(&mut samples));
    let mut out = rate.to_le_bytes().to_vec();
    out.extend(samples.iter().flat_map(|it| it.to_le_bytes()));
    tell(out)
}

#[no_mangle]
pub extern "C" fn new_save() -> u64 {
    tell(with(|console| console.new_save().unwrap_or_default()))
}

#[no_mangle]
pub extern "C" fn keep_state() -> u64 {
    tell(with(|console| console.keep_state().unwrap_or_default()))
}

/// The shared bytes are a kept state.
#[no_mangle]
pub extern "C" fn take_state() -> i32 {
    let state = SHARED.take();
    with(|console| console.take_state(&state)) as i32
}
