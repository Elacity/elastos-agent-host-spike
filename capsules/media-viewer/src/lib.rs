//! Media Viewer: the pictures, comics, books, models and plain sounds of a
//! person, one file in one window. It reads the file they opened and nothing else.

// There is nothing here for a computer itself but the tests.
#![cfg(any(test, target_arch = "wasm32"))]

mod book;
#[cfg(target_arch = "wasm32")]
mod clock;
mod comic;
mod markup;
mod model;
mod pace;
mod screen;
mod stage;
mod viewer;
mod wav;
mod zip;

#[cfg(test)]
mod tests;

#[cfg(target_arch = "wasm32")]
mod program {
    use crate::viewer::Viewer;
    use elastos_capsule_os::v3::{Answer, App, Event, Home, Screen};

    /// The app with the clock of its program.
    pub struct Program(Viewer);

    impl Default for Program {
        fn default() -> Self {
            Self(Viewer::new(crate::clock::now))
        }
    }

    impl App for Program {
        fn screen(&self, window: u32, page: &mut Screen) {
            self.0.screen(window, page);
        }

        async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer<()> {
            self.0.on_event(event, home).await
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
