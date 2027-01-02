//! Library as a sealed app: the folders and files of a person, on a screen that
//! Home draws (`elastos:ui@0.3`) and with nothing but Home's own service
//! `library` behind it (`docs/UI_V03.md`). It knows no path, no key and no web
//! address, and it reads a file only when the person opens or downloads it.
//!
//! - `object`, `names`, `folder`: what there is to show.
//! - `find`: what Home finds in all places while somebody searches.
//! - `window`, `app`: where a window stands, and what a person's action leads
//!   to. Nothing there waits.
//! - `work`, `steps`: everything that asks Home, one call at a time.
//! - `screen`: the elements and the rows.

mod app;
mod find;
mod folder;
mod home;
mod names;
mod object;
mod screen;
mod steps;
mod window;
mod words;
mod work;

#[cfg(test)]
mod tests;

use elastos_capsule_os::v3::{Answer, App, Event, Happening, Home, Row, Screen};
use serde_json::Value;

/// The program that Home starts.
pub struct Library(app::App);

impl Default for Library {
    fn default() -> Self {
        Self(app::App::new())
    }
}

impl App for Library {
    fn screen(&self, window: u32, page: &mut Screen) {
        screen::screen(&self.0, window, page);
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer<()> {
        match event {
            Event::Started(start) => self
                .0
                .started(&serde_json::from_slice(&start).unwrap_or(Value::Null)),
            Event::GrantEnded(right) if self.0.rights.contains(&right) => self.0.right_ended(),
            Event::GrantEnded(_) => {}
            Event::Did(event) => {
                let ends = event.window == 0 && event.what == Happening::WindowClosed;
                self.0.hear(event);
                if ends {
                    self.0.finish(home).await;
                }
            }
        }
        Ok(())
    }

    fn rows(&self, window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        screen::rows(&self.0, window, list, first, count)
    }

    fn windows(&self) -> Vec<u32> {
        self.0.windows.keys().copied().collect()
    }

    fn is_live(&self) -> bool {
        self.0.has_work()
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer<()> {
        self.0.go_on(home).await;
        Ok(())
    }
}

#[cfg(target_family = "wasm")]
elastos_capsule_os::export_screen_app!(Library);
