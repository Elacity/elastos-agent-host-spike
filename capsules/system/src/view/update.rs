//! Updates, and where they come from.

use super::*;

impl System {
    pub(super) fn updates(&self, page: &mut Paper) {
        self.of_home(page, |page, home| {
            page.section("now", "Version", |page| {
                let version = match home.device.version.trim() {
                    "" => home.device.installed.trim(),
                    version => version,
                };
                let version = if version.is_empty() {
                    "unknown"
                } else {
                    version
                };
                page.fact("now.version", "ElastOS", version);
            });
            page.section("update", "Update", |page| self.update(page, home));
            page.section("from", "Update channel", |page| self.channel(page, home));
        });
    }

    fn update(&self, page: &mut Paper, home: &Home) {
        let update = &home.update;
        // Home tells a guest nothing about its updates.
        if !home.admin() && !update.configured {
            page.text(
                "update.now",
                "Only an admin of this Home sees its updates and starts them.",
            );
            return;
        }
        if !update.configured && home.source.configured {
            let text = "Home cannot look for updates now.";
            page.status("update.now", text, Tone::Neutral);
            return;
        }
        if !update.configured {
            page.text(
                "update.now",
                "Home has no update source, so it does not look for updates.",
            );
            return;
        }
        let to = match update.to.is_empty() {
            true => &update.version,
            false => &update.to,
        };
        if update.running {
            page.heading("update.to", 3, &format!("Updating to ElastOS {to}"));
            let said = match (update.phase.as_str(), update.said.trim()) {
                ("restarting", _) => {
                    "Restarting to finish the update. Home is usually back within two minutes."
                }
                (_, "") => "Checking the signed update. Keep Home open.",
                (_, said) => said,
            };
            page.status("update.now", said, Tone::Accent);
            match (update.done, update.of.filter(|of| *of > 0)) {
                (Some(done), Some(of)) => {
                    let progress = Progress {
                        label: format!("{} of {}", size(done.min(of)), size(of)),
                        done: done.min(of),
                        of,
                        cancel: false,
                    };
                    page.put("update.progress", Body::Progress(progress));
                }
                // How much there is in all, nobody has said yet.
                (Some(done), None) if done > 0 => {
                    page.text("update.got", &format!("{} so far.", size(done)));
                }
                _ => {}
            }
            page.button("open.update", "Show the update", Look::Plain, true);
            return;
        }
        if update.available {
            page.heading(
                "update.to",
                3,
                &format!("ElastOS {} is ready", update.version),
            );
        }
        // An older Home does not say whether it can start this one.
        let can_start = update.can_start.unwrap_or(true) && update.start_needed.is_empty();
        // How the last update ended says nothing about another release, and after
        // one that worked the news is what Home finds now.
        let ended = matches!(update.phase.as_str(), "restored" | "failed")
            && !update.is_other
            && !update.said.is_empty();
        let now = match () {
            _ if !update.start_needed.is_empty() => update.start_needed.as_str(),
            _ if ended => update.said.as_str(),
            _ if update.available && can_start => {
                "Home asks for your passkey, gets the update and starts again."
            }
            _ if !update.message.is_empty() => update.message.as_str(),
            _ if update.available => "Home cannot start this update now.",
            _ => "Home cannot look for updates now.",
        };
        let failed = ended && update.phase == "failed" || update.available && !can_start;
        page.status(
            "update.now",
            now,
            if failed { Tone::Warning } else { Tone::Neutral },
        );
        if update.available {
            match can_start {
                true => page.button("open.update", "Update Home", Look::Primary, home.admin()),
                // The page of Home says more, and has nothing to press for it.
                false => page.button("open.update", "Open updates", Look::Plain, true),
            }
            if !home.admin() {
                page.caption("update.who", "Only an admin of this Home can update it.");
            }
            page.heading("update.new", 3, "What's new");
            let notes: Vec<_> = update
                .changes
                .iter()
                .filter_map(|note| note_line(note))
                .collect();
            if notes.is_empty() {
                page.text(
                    "update.no-notes",
                    "The publisher has not written what is new.",
                );
            }
            for (at, (heading, note)) in notes.iter().enumerate() {
                match heading {
                    true => page.heading(format!("update.note.{at}"), 4, note),
                    false => page.text(format!("update.note.{at}"), &format!("• {note}")),
                }
            }
            if !update.publisher.is_empty() {
                page.fact("update.publisher", "Publisher", &update.publisher);
            }
        }
        if let Some(checks) = &update.checks {
            let name = match checks.label.trim() {
                "" => "Look for updates by itself",
                label => label,
            };
            page.toggle("checks", name, checks.on, home.admin() && self.can_set());
            page.caption("checks.about", &checks.message);
        }
    }

    fn channel(&self, page: &mut Paper, home: &Home) {
        const SIGNED: &str = "Home installs only updates signed by its configured publisher.";
        let source = &home.source;
        let about = match () {
            _ if !source.configured => {
                "Home has no update source, so it does not look for updates.".to_string()
            }
            _ if !source.is_known() => {
                "This Home stays with the versions of its own channel.".into()
            }
            _ if source.development => {
                "This is a development build, so System does not look for updates.".into()
            }
            _ if !source.checks => {
                "Home cannot look for updates because its update source names no publisher.".into()
            }
            _ if source.channel == "canary" => {
                format!("Test versions arrive here before they become stable. {SIGNED}")
            }
            _ => SIGNED.into(),
        };
        page.text("from.about", &about);
        if !source.configured {
            return;
        }
        // A Home of a channel that is not in the list stays with it.
        if !source.is_known() {
            page.fact("from.channel", "Channel", &source.channel);
            return;
        }
        if source.channel == "jetson-test" {
            let ended = "This channel has ended. Choose Stable or Test versions.";
            page.status("from.ended", ended, Tone::Warning);
        }
        let options = vec![
            option("stable", "Stable", "Finished versions"),
            option("canary", "Test versions", "Newer, and less tried"),
        ];
        let can = home.admin() && !home.update.running;
        let (radio, chosen) = (ChoiceLook::Radio, Some(source.channel.as_str()));
        page.choice(
            "channel",
            "Which versions",
            radio,
            options,
            chosen,
            can && self.can_set(),
        );
        if can {
            page.caption("from.how", "Home asks for your passkey when you change it.");
        }
    }
}
