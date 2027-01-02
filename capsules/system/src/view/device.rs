//! This Home: its computer, its connection and the chains it asks.

use super::*;

impl System {
    pub(super) fn device(&self, page: &mut Paper) {
        self.of_home(page, |page, home| {
            page.section("id", "Device identity", |page| {
                if home.device.id.is_empty() {
                    page.text(
                        "id.none",
                        "Home could not read the ID of the computer that runs Home.",
                    );
                } else {
                    let shown = home
                        .device
                        .id
                        .strip_prefix("did:key:")
                        .unwrap_or(&home.device.id);
                    let mut spans = plain(shown);
                    spans[0].style = Style::CODE;
                    let role = TextRole::Paragraph;
                    page.put("id.value", Body::Text(Text { role, spans }));
                    page.copy_button("id.copy", "Copy", &home.device.id);
                }
                page.caption(
                    "id.about",
                    "The ID of the computer that runs Home. Sharing it gives no one access to \
                     your Home.",
                );
            });
            page.section("version", "Version", |page| {
                page.fact("version.now", "ElastOS", &home.device.version);
                if !home.device.installed.is_empty() {
                    page.fact(
                        "version.installed",
                        "Installed version",
                        &home.device.installed,
                    );
                }
                page.button("open.licences", "Licences and sources", Look::Plain, true);
            });
        });
        // Home's own page has the choice, and only for the owner.
        let owner = self.home.is.as_ref().is_some_and(Home::admin);
        let known = self
            .home
            .is
            .as_ref()
            .and_then(|home| home.connection.as_ref());
        if owner && known.is_none_or(|connection| connection.now != "unavailable") {
            page.section("connection", "Connection", |page| {
                match known {
                    Some(now) => connection(page, now),
                    None => page.status(
                        "connection.unread",
                        "Home could not say which connection it uses.",
                        Tone::Warning,
                    ),
                }
                page.caption(
                    "connection.about",
                    "How your Home reaches other people's Homes. Home itself keeps this choice.",
                );
                page.button(
                    "open.connection",
                    "Choose the connection",
                    Look::Plain,
                    true,
                );
            });
        }
        if let Some(home) = &self.home.is {
            let caption = match home.device.number_section.as_str() {
                // Older Homes say whether numbers are on, but not who keeps them.
                "" if home.device.numbers => "Numbers are on.",
                "" if owner => "Numbers are off on this Home.",
                "off" => "Numbers are off on this Home.",
                "here" => "This Home keeps the numbers.",
                "home" => "Another Home keeps the numbers.",
                "connection" => "The connection in use keeps the numbers.",
                "unread" => "Home could not read the number setting.",
                _ => "",
            };
            if !caption.is_empty() {
                page.section("numbers", "Elastos Numbers", |page| {
                    page.caption("numbers.about", caption);
                    page.button("open.numbers", "Your number", Look::Plain, true);
                });
            }
        }
        if owner {
            page.section("speed", "Speed and memory", |page| {
                if self
                    .speed
                    .wrong
                    .as_ref()
                    .is_some_and(|no| no.code == "passkey")
                {
                    page.status(
                        "speed.passkey",
                        "Sign in with your passkey to see speed and memory.",
                        Tone::Warning,
                    );
                    return;
                }
                self.kept(page, "speed", &self.speed, |page, speed| {
                    if speed.rows.is_empty() {
                        page.text("speed.none", "Home has no speed and memory readings yet.");
                        return;
                    }
                    for (index, row) in speed.rows.iter().enumerate() {
                        let id = format!("speed.row.{index}");
                        let title = if row.title.is_empty() {
                            row.limit.as_str()
                        } else {
                            row.title.as_str()
                        };
                        let value = format_speed_value(row.value, &row.unit);
                        let most = format_speed_most(row.most, &row.unit);
                        let state = speed_state_text(row, speed.has_programs);
                        page.fact(&id, title, &format!("{value} (at most {most}) — {state}"));
                    }
                    page.caption(
                        "speed.about",
                        "The four limits promised for every Home. Run `elastos speed` in a \
                         terminal for the full breakdown.",
                    );
                });
            });
        }
        page.section("chains.part", "Blockchains", |page| {
            page.text(
                "chains.about",
                "The chains that Wallet uses, and how they are now.",
            );
            self.kept(page, "chains", &self.chains, |page, all| {
                if all.chains.is_empty() {
                    page.text("chains.none", "No blockchain is set up.");
                }
                cards(page, "chains", &all.chains, |page, id, chain| {
                    self.chain_card(page, id, chain)
                });
            });
        });
        // This is what a person needs when Home gives no answer, so it stands
        // here whatever Home said.
        page.section("start", "Start Home", |page| {
            if let Some(on) = self
                .home
                .is
                .as_ref()
                .and_then(|home| home.device.start_with_computer)
            {
                page.text(
                    "start.how",
                    if on {
                        "Home starts with its computer. Open the ElastOS Home icon there to return."
                    } else {
                        "Automatic startup is off. After a restart, open the ElastOS Home icon."
                    },
                );
                return;
            }
            page.text(
                "start.how",
                "Home does not start with its computer. After a restart, open a terminal there \
                 and run:",
            );
            let command = "elastos home --browser";
            let mut spans = plain(command);
            spans[0].style = Style::CODE;
            let role = TextRole::Paragraph;
            page.put("start.command", Body::Text(Text { role, spans }));
            page.copy_button("start.copy", "Copy the command", command);
            page.caption(
                "start.note",
                "System is not there while Home is stopped, so write the line down.",
            );
        });
        page.section("help", "Help", |page| {
            let source = self.home.is.as_ref().map(|home| &home.source);
            let other = source.is_some_and(|source| source.configured && !source.is_known());
            let ask = match other {
                true => {
                    "This is not an official version of ElastOS. Ask the people you got it from. \
                     Say your version, your system and the exact words you saw."
                }
                false => {
                    "Ask at https://github.com/elastos/elastos-runtime/issues. Everybody can read \
                     what you write there. Say your version, your system and the exact words you \
                     saw."
                }
            };
            page.text("help.ask", ask);
            page.text(
                "help.log",
                "Home's log is the file update-controller/runtime.log in Home's data folder. It \
                 can name people and folders, so do not post it in public.",
            );
            page.text("help.nobody", NOBODY_ASKS);
        });
    }

    fn chain_card(&self, page: &mut Paper, id: &str, chain: &Chain) {
        let name = match chain.symbol.is_empty() {
            true => chain.name.clone(),
            false => format!("{} ({})", chain.name, chain.symbol),
        };
        let now = self.chain.get(&chain.id).cloned().unwrap_or_default();
        let state = now.state.as_ref();
        let place = state
            .and_then(|state| state.place.as_deref())
            .map(|place| match place {
                "managed_local" => "It runs on the computer that runs Home.",
                "external_loopback" => "It is a node next to Home.",
                "remote_backend" => "It runs somewhere else.",
                "not_configured" => "Not configured.",
                _ => "It cannot be controlled from here.",
            });
        let (tone, short) = match (now.doing.as_deref(), state) {
            (Some("start"), _) => (Tone::Neutral, "Starting…"),
            (Some("stop"), _) => (Tone::Neutral, "Stopping…"),
            (Some(_), _) => (Tone::Neutral, "Restarting…"),
            _ if now.busy => (Tone::Neutral, "Asking…"),
            _ if !chain.tells => (Tone::Neutral, "Listed"),
            (_, None) => (Tone::Neutral, "Not asked yet"),
            (_, Some(state)) if state.online => (Tone::Good, "Online"),
            (_, Some(_)) => (Tone::Warning, "No answer"),
        };
        page.group(format!("{id}.card"), &name, Arrangement::Card, |page| {
            page.row(format!("{id}.head"), |page| {
                page.heading(format!("{id}.name"), 3, &name);
                page.badge(format!("{id}.state"), short, tone);
            });
            let block = state.filter(|state| state.online);
            if let Some(block) = block.and_then(|state| state.block) {
                page.text(format!("{id}.block"), &format!("Block {}", count(block)));
            }
            if !chain.tells {
                page.text(format!("{id}.silent"), "It does not say how it is.");
            }
            if let Some(place) = place {
                page.text(format!("{id}.place"), place);
            }
            if !now.wrong.is_empty() {
                page.status(format!("{id}.wrong"), &now.wrong, Tone::Bad);
            }
            page.caption(
                format!("{id}.address"),
                &format!("elastos://chain/{}/status", chain.id),
            );
            let can = state.is_some_and(|state| state.can_control);
            if !chain.tells && !can {
                return;
            }
            page.row(format!("{id}.row"), |page| {
                let mut button = |what: &str, name: &str| {
                    page.button(act("chains", what, &chain.id), name, Look::Plain, !now.busy);
                };
                if chain.tells {
                    button("ask", "Ask again");
                }
                if can {
                    button("start", "Start");
                    button("stop", "Stop");
                    button("restart", "Restart");
                }
            });
        });
    }
}

/// How this Home reaches others now, what the next start uses, and what is wrong.
fn connection(page: &mut Paper, now: &Connection) {
    let named = |module: &Option<Module>| match module {
        Some(module) if module.name.is_empty() => "A module that is no longer approved".into(),
        Some(module) if module.maker.is_empty() => {
            format!("{} (comes with ElastOS)", line(&module.name, LONGEST_NAME))
        }
        Some(module) => {
            let mut name = line(&module.name, LONGEST_NAME);
            if !module.version.is_empty() {
                name += &format!(
                    " {} · …{}",
                    line(&module.version, LONGEST_NAME),
                    module.bundle_suffix
                );
            }
            format!("{name} (publisher {}…)", module.maker)
        }
        None => "Built-in connection".to_string(),
    };
    let uses = match now.now.as_str() {
        "module" => named(&now.module),
        "built_in" => named(&None),
        "passkey" => {
            page.text("connection.now", "Sign in with your passkey to see it.");
            return;
        }
        _ => "Not connected".into(),
    };
    page.fact("connection.now", "In use", &uses);
    if !now.problem.is_empty() {
        let (meanwhile, again) = match now.several {
            true => (
                "Your Home reaches nobody by this connection.",
                "To replace it,",
            ),
            false => (
                "Your Home works, but it cannot reach other people.",
                "To connect again,",
            ),
        };
        let mut text = format!("{} {meanwhile}", now.problem);
        if !now.restart {
            text += &format!(" {again} choose the built-in connection and restart Home.");
        }
        page.status("connection.problem", &text, Tone::Warning);
    }
    if now.restart {
        page.fact("connection.next", "After a restart", &named(&now.next));
        let text = "Restart Home to use your choice.";
        page.status("connection.restart", text, Tone::Accent);
    } else if !now.unsupported.is_empty() {
        page.caption("connection.cannot", &now.unsupported);
    }
}

fn format_speed_value(value: Option<f64>, unit: &str) -> String {
    match value.filter(|v| v.is_finite() && *v > 0.0) {
        None => "-".into(),
        Some(v) if v < 10.0 => format!("{v:.1} {unit}"),
        Some(v) => format!("{v:.0} {unit}"),
    }
}

fn format_speed_most(most: f64, unit: &str) -> String {
    if (most - most.round()).abs() < 0.01 {
        format!("{most:.0} {unit}")
    } else {
        format!("{most:.1} {unit}")
    }
}

fn speed_state_text(row: &SpeedRow, has_programs: bool) -> &'static str {
    match row.state.as_str() {
        "holds" => "holds",
        "tight" => "holds, with little room",
        "lost" => "over limit",
        "unread" if row.limit == "open" => "not read yet: open an app, then look again",
        "unread" if row.limit == "helper" => "not read: no app is open",
        "unread" if row.limit == "idle" && has_programs => "not read yet: an app is running",
        _ => "not read yet",
    }
}
