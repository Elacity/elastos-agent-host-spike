//! Browser, one of Home's own apps: websites in tabs.
//!
//! It runs apart from Home and gets no connection, no address of Home, no key
//! and no picture of a page. It says what the person wants to Home's service
//! `browser`, which owns the Engine, and names the picture that Home draws in
//! its window. So a website and this app never meet.

#[macro_use]
mod words_en;

mod app;
mod page;
mod state;

#[cfg(test)]
mod tests;

use app::{refused, Browser, Pace};
use elastos_capsule_os::v3::words::{Element, RowsPart};
use elastos_capsule_os::v3::{Answer, App, Event, Home, NewFile, Screen, Service};
use elastos_capsule_os::HostError as BusError;
use serde_json::Value;

/// The window an app starts with.
const WINDOW: u32 = 0;
/// Until the app asks again for what Home was too busy to give.
const SOON_MS: u64 = 2_000;

/// What Home does for the app. The library draws the screen after each step,
/// with its name, so the keyboard goes to its place after that.
struct Line<'a, H> {
    home: &'a mut H,
    focus: &'a mut Option<String>,
}

impl<H: Home> app::Home for Line<'_, H> {
    async fn show(&mut self, _: Vec<Element>) -> Result<(), BusError> {
        Ok(())
    }

    async fn name(&mut self, _: &str) -> Result<(), BusError> {
        Ok(())
    }

    async fn focus(&mut self, id: &str) -> Result<(), BusError> {
        *self.focus = Some(id.into());
        Ok(())
    }

    async fn rows(&mut self, part: RowsPart) -> Result<(), BusError> {
        let put = self
            .home
            .put_rows(WINDOW, &part.id, part.version, part.first, part.rows);
        put.await.map_err(refused)
    }

    async fn browser(&mut self, operation: &str, params: Value) -> Result<Value, BusError> {
        let params = params.to_string();
        let asked = self.home.ask(Service::Browser, operation, &params);
        let answer = asked.await.map_err(refused)?;
        serde_json::from_str(&answer).map_err(|error| {
            BusError::Internal(format!(
                say!("browser-app.home_s_answer_could_not_be_read_error"),
                error = error
            ))
        })
    }

    async fn open_app(
        &mut self,
        press: Option<u64>,
        app: &str,
        start: &Value,
    ) -> Result<(), BusError> {
        let start = start.to_string();
        let opened = self.home.open_app(press, app, &start);
        opened.await.map_err(refused)
    }

    async fn read_file(&mut self, grant: &str, from: u64, max: u32) -> Result<Vec<u8>, BusError> {
        let part = self.home.read_part(grant, from, max);
        part.await.map_err(refused)
    }

    async fn save(&mut self, press: Option<u64>, file: NewFile) -> Result<u64, BusError> {
        self.home.start_save(press, file).await.map_err(refused)
    }

    async fn put(&mut self, save: u64, from: u64, part: Vec<u8>) -> Result<(), BusError> {
        let put = self.home.put_part(save, from, part);
        put.await.map_err(refused)
    }

    async fn end_save(&mut self, save: u64) -> Result<(), BusError> {
        self.home.cancel_save(save).await.map_err(refused)
    }
}

/// The program that Home starts.
pub struct Program {
    browser: Browser,
    /// The app has looked at what Home has. Before that nobody knows what to
    /// show.
    looked: bool,
    pace: Pace,
    focus: Option<String>,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            browser: Browser::default(),
            looked: false,
            pace: Pace::Now,
            focus: None,
        }
    }
}

impl Program {
    async fn look<H: Home>(&mut self, home: &mut H) -> Answer {
        if !std::mem::replace(&mut self.looked, true) {
            let focus = &mut self.focus;
            self.browser.start(&mut Line { home, focus }).await?;
        }
        Ok(())
    }
}

impl App for Program {
    fn screen(&self, _: u32, page: &mut Screen) {
        page.title(&page::title(&self.browser));
        if !self.looked {
            return;
        }
        for element in page::screen(&self.browser) {
            let put = page.put(&element.id, element.body);
            (put.parent, put.shown_on) = (element.parent, element.shown_on);
        }
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        self.look(home).await?;
        let focus = &mut self.focus;
        let mut home = Line { home, focus };
        match event {
            Event::Started(start) => self.browser.message(&mut home, &start).await?,
            Event::GrantEnded(_) => self.browser.right_ended(&mut home).await?,
            Event::Did(event) => self.browser.event(&mut home, event).await?,
        }
        self.pace = Pace::Now;
        Ok(())
    }

    fn wakes_in(&self) -> Option<u64> {
        match self.pace {
            _ if self.focus.is_some() => Some(0),
            Pace::Now => Some(0),
            Pace::Soon => Some(SOON_MS),
            Pace::Idle => None,
        }
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        self.look(home).await?;
        if let Some(id) = self.focus.take() {
            // It can be gone again by now. Then nobody waits for the keyboard.
            let _ = home.focus(WINDOW, &id).await;
        }
        let focus = &mut self.focus;
        self.pace = self.browser.work(&mut Line { home, focus }).await?;
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
elastos_capsule_os::export_screen_app!(Program);
