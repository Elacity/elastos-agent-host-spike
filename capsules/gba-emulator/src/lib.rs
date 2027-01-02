//! GBA Emulator: games for a hand-held console, from Home or from Library.
//!
//! The engine runs inside this app. Home shows its picture, plays its sound,
//! brings the keys, and keeps the saved games.

// There is nothing here for a computer itself but the tests.
#![cfg(any(test, target_arch = "wasm32"))]

#[cfg(target_arch = "wasm32")]
mod clock;
mod games;
mod keys;
mod machine;
mod pace;
mod picture;
mod saves;
mod screen;
mod sound;
mod start;

#[cfg(test)]
mod tests;

#[cfg(target_arch = "wasm32")]
mod program {
    use crate::games::Games;
    use crate::machine::Engine;
    use elastos_capsule_os::v3::{Answer, App, Event, Home, Row, Screen};

    /// The app with the real console and the real clock.
    pub struct Program(Games<Engine>);

    impl Default for Program {
        fn default() -> Self {
            Self(Games::new(Engine::default(), crate::clock::set))
        }
    }

    impl App for Program {
        fn screen(&self, window: u32, page: &mut Screen) {
            self.0.screen(window, page);
        }

        async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer<()> {
            self.0.on_event(event, home).await
        }

        fn rows(&self, window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
            self.0.rows(window, list, first, count)
        }

        fn is_live(&self) -> bool {
            self.0.is_live()
        }

        async fn beat<H: Home>(&mut self, home: &mut H) -> Answer<()> {
            self.0.beat(home).await
        }
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(crate::program::Program);
