//! Assistant as a sealed app.
//!
//! A person's conversations with the models of their Home, of other people and
//! of services outside. Home draws the screen and keeps every right; this app
//! has no address, no key and no place on the disk. `docs/UI_V03.md` is the
//! contract between the two.

mod agents;
mod app;
mod compose;
mod context;
mod data;
#[cfg(test)]
mod drawn;
mod formula;
mod home;
mod lines;
mod list;
mod markdown;
mod merge;
mod migrate;
mod models;
mod person;
mod pictures;
mod rows;
mod screens;
mod sheet;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_kept;
#[cfg(test)]
mod tests_long;
#[cfg(test)]
mod tests_recovery;
#[cfg(test)]
mod tests_unread;
mod turn;
mod waiting;
mod workspace;

use elastos_capsule_os::v3::{Answer, App, Event, Home, Row, Screen};

pub use app::Assistant;

impl App for Assistant {
    fn screen(&self, _: u32, page: &mut Screen) {
        page.title("Assistant");
        for element in self.elements() {
            let put = page.put(&element.id, element.body.clone());
            *put = element;
        }
        self.drawn.set(true);
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer<()> {
        match event {
            Event::Started(start) => {
                self.hear_start(serde_json::from_slice(&start).unwrap_or_default());
            }
            Event::GrantEnded(grant) => self.right_ended(&grant),
            Event::Did(event) => self.hear(event, home).await,
        }
        self.refresh();
        Ok(())
    }

    fn rows(&self, _: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        self.some_rows(list, first, count)
    }

    fn is_live(&self) -> bool {
        self.has_steps() || !self.lines.stale.is_empty()
    }

    fn wakes_in(&self) -> Option<u64> {
        Some(self.wait())
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer<()> {
        self.tick(home.now());
        if self.drawn.get() && !self.lines.stale.is_empty() {
            self.bring_stale(home).await;
            return Ok(());
        }
        if self.waits_for_screen() {
            // It is for something that Home shows only after this.
            return Ok(());
        }
        self.work(home).await;
        self.refresh();
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(Assistant);
