//! What a person sets by pulling: a colour and the shade over the background.

use super::*;

impl System {
    pub(super) fn slid(&mut self, slider: &str, value: i64) -> Vec<Step> {
        let at = match slider {
            "strength" => {
                let strength = value.clamp(0, 80) as u8;
                return self.pulled(Pull::Dark, |home| home.background.strength = strength);
            }
            "tint.turn" => 0,
            "tint.strong" => 1,
            "tint.bright" => 2,
            _ => return Vec::new(),
        };
        let mut tint = self.tint();
        tint[at] = value.clamp(0, if at == 0 { 359 } else { 100 });
        let colour = colour_of(tint);
        self.tint = Some((colour.clone(), tint));
        self.colour_problem.clear();
        self.pulled(Pull::Colour, |home| home.appearance.accent_custom = colour)
    }

    /// Where the three sliders of the person's own colour stand.
    pub fn tint(&self) -> [i64; 3] {
        let home = self.home.is.as_ref();
        let colour = home.map_or("", |home| home.appearance.accent_custom.as_str());
        match &self.tint {
            Some((known, tint)) if known == colour => *tint,
            _ => tint_of(colour),
        }
    }

    /// Whether the person can pull this now. They can while the place before is
    /// still on its way to Home, but not while Home changes something else.
    pub fn can_pull_dark(&self) -> bool {
        self.can_set() || self.pull == Some(Pull::Dark)
    }

    pub fn can_pull_colour(&self) -> bool {
        self.can_set() || self.pull == Some(Pull::Colour)
    }

    /// The person pulled something to another place. Only one place is on its
    /// way to Home at a time, and the last one always gets there.
    pub(super) fn pulled(&mut self, what: Pull, with: impl FnOnce(&mut Home)) -> Vec<Step> {
        if self.pull == Some(what) {
            if let Some(home) = &mut self.home.is {
                with(home);
            }
            self.pulled_on = true;
            return Vec::new();
        }
        match self.set(with) {
            true => vec![self.send_pull(what)],
            false => Vec::new(),
        }
    }

    fn send_pull(&mut self, what: Pull) -> Step {
        (self.pull, self.pulled_on) = (Some(what), false);
        self.pull_sent = self.home.is.clone();
        let home = self.home.is.clone().unwrap_or_default();
        match what {
            Pull::Dark => self.dark_step(&home.background),
            Pull::Colour => {
                let params = json!({"accent_custom": home.appearance.accent_custom});
                let then = Then::Saved(Appearance, String::new());
                settings("appearance", params, then)
            }
        }
    }

    pub(super) fn dark_step(&self, now: &Background) -> Step {
        let params = json!({"contrast": {"on": now.contrast, "strength": now.strength}});
        change(params, Then::Background(""))
    }

    /// Home took a place of a pull while the person went on. What it took is
    /// how Home is now, and the last place is sent.
    pub(super) fn pull_goes_on(&mut self, worked: bool) -> Option<Step> {
        let what = self.pull.take()?;
        let on = std::mem::take(&mut self.pulled_on);
        let sent = self.pull_sent.take();
        if !worked || !on {
            return None;
        }
        self.before = sent;
        Some(self.send_pull(what))
    }
}

/// A colour as its place on the wheel and how strong and how bright it is.
pub fn tint_of(colour: &str) -> [i64; 3] {
    let part = |at: usize| {
        let digits = colour.get(at..at + 2).unwrap_or("00");
        f64::from(u8::from_str_radix(digits, 16).unwrap_or(0))
    };
    let (red, green, blue) = (part(1), part(3), part(5));
    let most = red.max(green).max(blue);
    let wide = most - red.min(green).min(blue);
    let turn = match wide {
        wide if wide <= 0.0 => 0.0,
        _ if most == red => ((green - blue) / wide).rem_euclid(6.0),
        _ if most == green => (blue - red) / wide + 2.0,
        _ => (red - green) / wide + 4.0,
    };
    let strong = if most > 0.0 { wide / most } else { 0.0 };
    let round = |value: f64| value.round() as i64;
    [
        round(turn * 60.0) % 360,
        round(strong * 100.0),
        round(most / 2.55),
    ]
}

pub fn colour_of([turn, strong, bright]: [i64; 3]) -> String {
    let (turn, bright) = (turn.rem_euclid(360) as f64 / 60.0, bright as f64 / 100.0);
    let strong = strong as f64 / 100.0;
    let part = |shift: f64| {
        let at = (shift + turn).rem_euclid(6.0);
        let shade = at.min(4.0 - at).clamp(0.0, 1.0);
        ((bright - bright * strong * shade) * 255.0).round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", part(5.0), part(3.0), part(1.0))
}
