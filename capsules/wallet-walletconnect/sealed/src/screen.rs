use super::{Line, LocalCode, Permission, Program, Stage, View};
use elastos_capsule_os::v3::{Picture, Screen, Size};

pub fn problem(code: &str) -> &'static str {
    match code {
        "phone_unreadable" => say!("wallet-walletconnect.screen_unreadable"),
        "phone_no_line_free" => say!("wallet-walletconnect.screen_busy"),
        "phone_not_asked" => say!("wallet-walletconnect.screen_not_asked"),
        "phone_line_closed" => say!("wallet-walletconnect.screen_line_closed"),
        "phone_not_connected" => say!("wallet-walletconnect.screen_not_connected"),
        "phone_connected_already" => say!("wallet-walletconnect.screen_already"),
        "phone_address_not_allowed" => say!("wallet-walletconnect.screen_wrong_address"),
        "phone_kind_not_allowed" => say!("wallet-walletconnect.screen_wrong_kind"),
        "phone_too_many_open" => say!("wallet-walletconnect.screen_full"),
        "phone_refused" => say!("wallet-walletconnect.screen_refused"),
        "walletconnect_internet_off" => say!("wallet-walletconnect.screen_off"),
        "walletconnect_update_finishing" => say!("wallet-walletconnect.screen_update"),
        _ => say!("wallet-walletconnect.screen_unavailable"),
    }
}

fn update(what: &str) -> &'static str {
    match what {
        "connected" => say!("wallet-walletconnect.screen_connected"),
        "connection_declined" => say!("wallet-walletconnect.screen_connection_declined"),
        "nothing_allowed" => say!("wallet-walletconnect.screen_nothing_allowed"),
        "connection_failed" => say!("wallet-walletconnect.screen_connection_failed"),
        "code_expired" => say!("wallet-walletconnect.screen_code_expired"),
        "answer_unclear" => say!("wallet-walletconnect.screen_unclear"),
        "no_answer" => say!("wallet-walletconnect.screen_no_answer"),
        "disconnected" => say!("wallet-walletconnect.screen_disconnected"),
        "disconnected_by_phone" => say!("wallet-walletconnect.screen_disconnected_by_phone"),
        "connection_expired" => say!("wallet-walletconnect.screen_connection_expired"),
        "linked" => say!("wallet-walletconnect.screen_linked"),
        "link_failed" => say!("wallet-walletconnect.screen_link_failed"),
        "link_declined" => say!("wallet-walletconnect.screen_link_declined"),
        "signature_unused" => say!("wallet-walletconnect.screen_signature_unused"),
        "paid_not_recorded" => say!("wallet-walletconnect.screen_paid_not_recorded"),
        "sent_after_dismissal" => say!("wallet-walletconnect.screen_sent_after_dismissal"),
        "declined" => say!("wallet-walletconnect.screen_declined"),
        "not_asked" => say!("wallet-walletconnect.screen_not_asked"),
        "paid" => say!("wallet-walletconnect.screen_paid"),
        "signed" => say!("wallet-walletconnect.screen_signed"),
        _ => say!("wallet-walletconnect.screen_unclear"),
    }
}

fn reference(page: &mut Screen, id: &str, request: Option<&str>, hash: Option<&str>) {
    if let Some(value) = request.filter(|s| super::request_id(s)) {
        page.code(&format!("{id}-request"), value);
    }
    if let Some(value) = hash.filter(|s| {
        s.len() == 66 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        page.caption(
            &format!("{id}-label"),
            say!("wallet-walletconnect.screen_transaction"),
        );
        page.code(&format!("{id}-hash"), value);
    }
}

impl Program {
    pub fn draw(&self, page: &mut Screen) {
        page.title(say!("wallet-walletconnect.screen_title"));
        page.column("main", |p| {
            p.heading("title", 1, say!("wallet-walletconnect.screen_title"));
            if let Some(v) = &self.view {
                self.connection(p, v);
                requests(p, v);
            } else {
                p.status(
                    "state",
                    self.error
                        .unwrap_or(say!("wallet-walletconnect.screen_starting")),
                );
                match self.permission {
                    Some(Permission::Ask) => {
                        p.button("connect", say!("wallet-walletconnect.screen_connect"))
                            .primary();
                    }
                    Some(Permission::Admin) => {
                        p.text("permission", say!("wallet-walletconnect.screen_admin"));
                    }
                    Some(Permission::Cleanup) => {
                        p.text("permission", say!("wallet-walletconnect.screen_cleanup"));
                    }
                    None => {}
                }
            }
            let unclear = self.news.iter().any(|n| {
                n.number > self.history_until
                    && matches!(n.what.as_str(), "no_answer" | "answer_unclear")
            });
            if self.payment || unclear {
                p.text(
                    "payment-warning",
                    say!("wallet-walletconnect.screen_open_payment"),
                );
            }
            p.row("controls", |p| {
                p.button("refresh", say!("wallet-walletconnect.screen_refresh"));
                if self.can_end() {
                    p.button("disconnect", say!("wallet-walletconnect.screen_disconnect"))
                        .danger();
                }
            });
            let (saved, new) = self.news.split_at(
                self.news
                    .partition_point(|n| n.number <= self.history_until),
            );
            for (items, heading, label) in [
                (new, "updates", say!("wallet-walletconnect.screen_news")),
                (
                    saved,
                    "history",
                    say!("wallet-walletconnect.screen_history"),
                ),
            ] {
                if items.is_empty() {
                    continue;
                }
                p.heading(heading, 2, label);
                for n in items.iter().rev() {
                    let id = format!("news-{}", n.number);
                    p.card(&id, |p| {
                        p.text(&format!("{id}-text"), update(&n.what));
                        reference(
                            p,
                            &id,
                            n.request_id.as_deref(),
                            n.transaction_hash.as_deref(),
                        );
                    });
                }
            }
            if let Some(v) = &self.view {
                addresses(p, v, self.link_base);
            }
        });
    }

    fn connection(&self, p: &mut Screen, v: &View) {
        let heading = match v.stage {
            Stage::None => say!("wallet-walletconnect.screen_none"),
            Stage::Code if v.picture.is_some() => say!("wallet-walletconnect.screen_scan"),
            Stage::Code if matches!(self.own_code, Some(LocalCode::Cleared)) => {
                say!("wallet-walletconnect.screen_hidden")
            }
            Stage::Code if self.own_code.is_some() || v.code_id.is_none() => {
                say!("wallet-walletconnect.screen_missing")
            }
            Stage::Code => say!("wallet-walletconnect.screen_other"),
            Stage::Settling => say!("wallet-walletconnect.screen_settling"),
            Stage::Connected => say!("wallet-walletconnect.screen_connected"),
        };
        p.status("state", heading);
        if let Some(name) = &v.picture {
            p.image(
                "square",
                Picture::Home(name.clone()),
                say!("wallet-walletconnect.screen_alt"),
            )
            .size(Size::Large);
        }
        if let Some(name) = v.phone.as_deref().filter(|_| v.stage == Stage::Connected) {
            let clean: String = name
                .chars()
                .filter(|&c| {
                    !c.is_control()
                        && !matches!(
                            c,
                            '\u{061c}' | '\u{200b}'..='\u{200f}' |
                            '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                        )
                })
                .take(80)
                .collect();
            if !clean.trim().is_empty() {
                p.text("peer", &format!("\u{2068}{clean}\u{2069}"));
            }
        }
        if matches!(v.line, Line::Closed) && v.stage != Stage::None {
            p.caption("line", say!("wallet-walletconnect.screen_closed"));
        }
        if self.can_connect() {
            let label = if v.stage == Stage::None {
                say!("wallet-walletconnect.screen_connect")
            } else {
                say!("wallet-walletconnect.screen_new")
            };
            p.button("connect", label).primary();
        }
        if let Some(request) = self.review() {
            p.card("selected", |p| {
                p.heading("selection", 2, say!("wallet-walletconnect.screen_selected"));
                p.code("request", request);
                p.button("review", say!("wallet-walletconnect.screen_review"))
                    .primary();
            });
        }
    }
}

fn requests(p: &mut Screen, v: &View) {
    if !v.asked.is_empty() {
        p.heading("asked", 2, say!("wallet-walletconnect.screen_asked"));
        for (i, q) in v.asked.iter().enumerate() {
            let id = format!("ask-{i}");
            p.card(&id, |p| {
                p.heading(
                    &format!("{id}-kind"),
                    3,
                    match q.kind.as_str() {
                        "payment" => say!("wallet-walletconnect.screen_payment"),
                        "signature" => say!("wallet-walletconnect.screen_signature"),
                        "link" => say!("wallet-walletconnect.screen_linking"),
                        _ => say!("wallet-walletconnect.screen_request"),
                    },
                );
                p.text(
                    &format!("{id}-state"),
                    match q.state.as_str() {
                        "waiting" => say!("wallet-walletconnect.screen_waiting"),
                        "late" if q.kind == "payment" => say!("wallet-walletconnect.screen_late"),
                        "answered" if q.kind == "payment" => {
                            say!("wallet-walletconnect.screen_recording")
                        }
                        "answered" => say!("wallet-walletconnect.screen_answered"),
                        _ => say!("wallet-walletconnect.screen_unclear"),
                    },
                );
                reference(
                    p,
                    &id,
                    q.request_id.as_deref(),
                    q.transaction_hash.as_deref(),
                );
            });
        }
    }
}

fn addresses(p: &mut Screen, v: &View, link_base: usize) {
    if v.stage == Stage::Connected && !v.accounts.is_empty() {
        p.heading(
            "addresses",
            2,
            say!("wallet-walletconnect.screen_addresses"),
        );
        for (i, a) in v.accounts.iter().enumerate() {
            p.card(&format!("account-{i}"), |p| {
                p.code(&format!("address-{i}"), &a.address);
                p.caption(&format!("chain-{i}"), &a.chain_namespace);
                if a.link().is_some() {
                    p.button(
                        &format!("link-{}", link_base + i),
                        say!("wallet-walletconnect.screen_link"),
                    );
                }
            });
        }
    }
}
