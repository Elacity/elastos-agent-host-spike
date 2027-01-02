//! A timer. An app's clock moves only while the app sleeps, so sleeping is how it counts time.

use elastos_capsule_os::{export_app, App, Bus, Document, Event, HostError};

#[derive(Default)]
struct Timer {
    rings: u32,
    slept: u64,
}

impl App for Timer {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Timer")?;
        page.paragraph(&format!(
            "Rang {} times. Slept {} ms.",
            self.rings, self.slept
        ))?;
        page.button("start", "Ring in one second")?;
        Ok(page)
    }

    // [sleep]
    async fn on_event<B: Bus>(&mut self, event: Event, home: &mut B) -> Result<(), HostError> {
        if let Event::Pressed(_) = event {
            let start = home.now_ms();
            home.sleep(1_000).await;
            self.slept += home.now_ms() - start;
            self.rings += 1;
        }
        Ok(())
    }
    // [/sleep]
}

export_app!(Timer);

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_capsule_os::fake::{drive, FakeHost};

    #[test]
    fn each_press_waits_one_second_from_now() {
        let (mut app, mut home) = (Timer::default(), FakeHost::new());
        home.now = 50;
        for rings in 1_u32..=2 {
            drive(app.on_event(Event::Pressed("start".into()), &mut home)).unwrap();
            let elapsed = u64::from(rings) * 1_000;
            assert_eq!(
                (app.rings, app.slept, home.now),
                (rings, elapsed, 50 + elapsed)
            );
            app.screen().unwrap();
        }
    }

    #[test]
    fn the_first_screen_says_that_nothing_rang() {
        assert_eq!(Timer::default().screen().unwrap().blocks().len(), 3);
    }
}
