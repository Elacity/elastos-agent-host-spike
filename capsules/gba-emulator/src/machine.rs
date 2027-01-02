//! The console as the app sees it. The program has the engine, and the tests
//! have a stand-in that is easy to look into.

pub use gba_engine::Refused;

pub trait Machine {
    /// Takes the game out and makes room for one of this many bytes.
    fn cartridge(&mut self, size: usize) -> Result<(), Refused>;
    /// Writes a part of the game there.
    fn fill(&mut self, from: usize, part: &[u8]);
    /// Starts the game with its saved game; empty when there is none.
    fn power_on(&mut self, save: &[u8]) -> Result<(), Refused>;
    /// Starts the same game again with another saved game.
    fn restart(&mut self, save: &[u8]) -> Result<(), Refused>;
    fn eject(&mut self);
    /// One picture of the game. The answer is how many instructions it ran.
    fn frame(&mut self, keys: u16) -> u32;
    /// The size of the screen, and its points as [`crate::picture::point`].
    fn picture(&self, points: &mut Vec<u16>) -> (u32, u32);
    /// Adds what was heard, left and right in turn. The answer is the rate.
    fn sound(&mut self, heard: &mut Vec<i16>) -> u32;
    /// The saved game, when the game wrote it since the last call.
    fn new_save(&mut self) -> Option<Vec<u8>>;
    fn keep_state(&mut self) -> Option<Vec<u8>>;
    /// `false` changes nothing.
    fn take_state(&mut self, state: &[u8]) -> bool;
}

#[cfg(target_arch = "wasm32")]
mod engine {
    use super::{Machine, Refused};
    use crate::{clock, picture::point};
    use gba_engine::Console;

    /// The console, switched on when the first game comes.
    #[derive(Default)]
    pub struct Engine(Option<Console>);

    impl Engine {
        fn on(&mut self) -> &mut Console {
            self.0.get_or_insert_with(|| Console::start(clock::moment))
        }
    }

    impl Machine for Engine {
        fn cartridge(&mut self, size: usize) -> Result<(), Refused> {
            self.on().cartridge(size)
        }

        fn fill(&mut self, from: usize, part: &[u8]) {
            self.on().fill(from, part);
        }

        fn power_on(&mut self, save: &[u8]) -> Result<(), Refused> {
            self.on().power_on(save)
        }

        fn restart(&mut self, save: &[u8]) -> Result<(), Refused> {
            self.on().restart(save)
        }

        fn eject(&mut self) {
            self.on().eject();
        }

        fn frame(&mut self, keys: u16) -> u32 {
            let console = self.on();
            console.frame(keys);
            console.work()
        }

        fn picture(&self, points: &mut Vec<u16>) -> (u32, u32) {
            points.clear();
            let Some(picture) = self.0.as_ref().and_then(Console::picture) else {
                return (0, 0);
            };
            let lines = picture.points.chunks_exact(picture.stride as usize);
            for line in lines.take(picture.height as usize) {
                let line = &line[..picture.width as usize];
                points.extend(line.iter().map(|rgb| point(*rgb)));
            }
            (picture.width, picture.height)
        }

        fn sound(&mut self, heard: &mut Vec<i16>) -> u32 {
            self.on().sound(heard)
        }

        fn new_save(&mut self) -> Option<Vec<u8>> {
            self.on().new_save()
        }

        fn keep_state(&mut self) -> Option<Vec<u8>> {
            self.on().keep_state()
        }

        fn take_state(&mut self, state: &[u8]) -> bool {
            self.on().take_state(state)
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use engine::Engine;
