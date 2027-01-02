use super::{refusal, Asked, Sales, TITLE};
use crate::market::Market;
use crate::store::text;
use crate::view::Say;
use crate::words::{decimal, shifted, short_address};
use elastos_capsule_os::v3::words::Look;
use elastos_capsule_os::v3::{
    words::{Body, Choice},
    ChoiceLook, OptionRow, Screen, Tone,
};
use serde_json::Value;

impl Market {
    pub(crate) fn switch_button(&self, page: &mut Screen, on: bool) {
        let title = if self.sales.switching {
            say!("marketplace.one_moment")
        } else if on {
            say!("marketplace.turn_on_paid_apps")
        } else {
            say!("marketplace.turn_off_paid_apps")
        };
        page.press(
            if on { "paid-on" } else { "paid-off" },
            title,
            None,
            Look::Plain,
            self.can_switch_paid(on),
        );
        if !self.sales.switch_message.is_empty() {
            page.tells("switch-answer", &self.sales.switch_message, Tone::Warning);
        }
    }
}

impl Sales {
    pub(crate) fn show(&self, page: &mut Screen, market: &Market) {
        page.sheet(TITLE, "", true, |page| {
            let status = match self.on {
                Some(true) => say!("marketplace.paid_apps_are_on_home_checks_buys_and_sells"),
                Some(false) => say!("marketplace.paid_apps_are_off_no_paid_app_opens_in_this"),
                None if self.loading => say!("marketplace.home_looks_whether_paid_apps_are_on"),
                None => say!("marketplace.home_did_not_say_whether_paid_apps_are_on"),
            };
            page.say("paid-state", status);
            if let Some(on) = self.on {
                market.switch_button(page, !on);
            } else if !self.read_error.is_empty() {
                page.tells("paid-error", &self.read_error, Tone::Warning);
            }
            if self.on == Some(true) {
                self.access(page, market);
            }
            if !self.loading && !self.list["passes"].is_array() {
                page.say(
                    "missing-sales",
                    say!("marketplace.home_could_not_look_at_your_passes_just_now"),
                );
            }
            if self.list["unread"].as_u64().unwrap_or_default() > 0 {
                page.say("unread-sales", refusal("unread"));
            }
            for (index, row) in self.rows().take(100).enumerate() {
                self.row(page, index, row);
            }
            page.press(
                "sales-again",
                say!("marketplace.look_again"),
                Some("refresh"),
                Look::Quiet,
                !self.loading,
            );
            let form = self.on == Some(true);
            if !form || self.asked == Asked::Rows {
                self.answer(page);
            }
            if form {
                self.form(page);
            }
        });
    }

    /// How far the sale is, and what became of the last press.
    fn answer(&self, page: &mut Screen) {
        if let Some(name) = &self.pending {
            let words = match self.stage.as_str() {
                "purchase_approval" => {
                    say!("marketplace.wallet_waits_for_your_answer_it_shows_the_2")
                }
                "external_wallet_result" => {
                    say!("marketplace.your_wallet_got_the_request_and_home_does_not")
                }
                "chain_settlement" => {
                    say!("marketplace.it_is_sent_the_chain_has_not_confirmed_the")
                }
                _ => say!("marketplace.home_is_at_work"),
            };
            page.say("sale-stage", &format!("{name}: {words}"));
            if self.stage == "purchase_approval" {
                page.press(
                    "wallet",
                    say!("marketplace.open_wallet"),
                    Some("card"),
                    Look::Primary,
                    true,
                );
            }
        }
        if !self.message.is_empty() {
            page.tells("sale-answer", &self.message, Tone::Warning);
        }
    }

    pub(crate) fn access(&self, page: &mut Screen, market: &Market) {
        if let Some(need) = &market.needed {
            page.say("paid-access", &need.text);
            if need.can_allow {
                page.press(
                    "paid-access-ask",
                    say!("marketplace.allow"),
                    None,
                    Look::Plain,
                    !market.allowing,
                );
            }
        }
    }

    fn row(&self, page: &mut Screen, index: usize, row: &Value) {
        let name = text(row, "app_name", 64);
        let status = match row["state"].as_str() {
            Some("on_sale") => say!("marketplace.on_sale"),
            Some("sold_out") => say!("marketplace.sold_out"),
            Some("stock_unknown") => say!("marketplace.unknown"),
            _ => say!("marketplace.not_on_sale_yet"),
        };
        page.head(format!("sale-{index}"), 3, &format!("{name}: {status}"));
        let currency = &row["currency"];
        if let Some(units) = row["price"].as_str().and_then(decimal) {
            let price = match currency["decimals"].as_u64().filter(|n| *n <= 36) {
                Some(n) => format!(
                    "{} {}",
                    shifted(&units, n as usize),
                    text(currency, "symbol", 40)
                ),
                None => format!(
                    say!("marketplace.uint256decimal_of_the_smallest_unit_of_pay"),
                    uint256Decimal = units,
                    pay_token = short_address(&text(row, "pay_token", 42))
                ),
            };
            let copies = row["copies"].as_u64().unwrap_or_default();
            let terms = if copies == 1 {
                format!(
                    say!("marketplace.price_for_one_pass_copies_passes_in_all", one),
                    price = price,
                    copies = copies
                )
            } else {
                format!(
                    say!("marketplace.price_for_one_pass_copies_passes_in_all", other),
                    price = price,
                    copies = copies
                )
            };
            page.say(format!("terms-{index}"), &terms);
        }
        if row["item"].is_object() {
            let item = &row["item"];
            let contract = short_address(&text(item, "contract", 42)).replace("...", "…");
            let line = format!(
                say!("marketplace.item_item_id_in_the_channel_contract"),
                item_id = text(item, "item_id", 80),
                contract = contract
            );
            page.say(format!("item-{index}"), &line);
            page.small(
                format!("next-{index}"),
                say!("marketplace.to_let_the_app_open_for_this_pass_run_this_in"),
            );
            let command = say!("marketplace.elastos_capsule_pass");
            page.field(
                &format!("command-{index}"),
                say!("marketplace.what_to_run_in_the_apps_folder"),
            )
            .value(command)
            .enabled(false);
            page.button(&format!("copy-command-{index}"), say!("shared.copy"))
                .icon("copy")
                .copies(command);
        } else if row["mine"] != true {
            page.small(format!("owner-{index}"), refusal("other_person"));
        } else if self.pending.is_none() && self.on == Some(true) {
            let state = if row["state"] == "sent" {
                say!("marketplace.it_was_sent_and_home_has_not_looked_yet_if")
            } else {
                say!("marketplace.wallet_was_asked_and_home_has_not_looked_yet")
            };
            page.small(format!("progress-{index}"), state);
            page.press(
                format!("resume-{}-{index}", self.generation),
                say!("marketplace.continue"),
                None,
                Look::Plain,
                true,
            );
        }
    }

    fn form(&self, page: &mut Screen) {
        let ready = self.pending.is_none() && !self.switching;
        let options: Vec<_> = self
            .currencies()
            .map(|coin| OptionRow {
                key: text(coin, "address", 42),
                label: text(coin, "symbol", 40),
                detail: String::new(),
                icon: None,
            })
            .collect();
        let known = !options.is_empty();
        let selected = options
            .iter()
            .any(|coin| coin.key == self.field("sale-coin"));
        if !known {
            page.say(
                "no-coin",
                say!("marketplace.home_does_not_know_yet_in_which_currency_a"),
            );
        }
        let title = say!("marketplace.sell_the_pass_of_your_app");
        page.head("sell-title", 3, title);
        page.small(
            "sale-help",
            say!("marketplace.the_app_opens_for_whoever_holds_the_pass_you"),
        );
        page.press(
            "sale-find",
            say!("marketplace.find_my_channels"),
            None,
            Look::Plain,
            ready && !self.finding,
        );
        if self.asked == Asked::Channels {
            self.answer(page);
        }
        let mut seen = std::collections::BTreeSet::new();
        for channel in self.channels["channels"]
            .as_array()
            .into_iter()
            .flatten()
            .take(20)
        {
            let address = text(channel, "address", 42).to_ascii_lowercase();
            if crate::media::is_address(&address) && seen.insert(address.clone()) {
                let name = text(channel, "name", 50);
                page.press(
                    format!("channel-{address}"),
                    &format!("{name} {address}"),
                    None,
                    Look::Quiet,
                    ready,
                );
            }
        }
        page.form("sell", title, say!("marketplace.put_up_for_sale"), |page| {
            let field = |page: &mut Screen, id: &str, label: &str, limit| {
                page.field(id, label)
                    .required()
                    .max_bytes(limit)
                    .while_typing()
                    .value(self.field(id))
                    .enabled(ready);
            };
            field(page, "sale-name", say!("marketplace.name_of_the_app"), 64);
            page.small(
                "name-hint",
                say!("marketplace.the_one_that_you_gave_it_when_you_began_it"),
            );
            field(
                page,
                "sale-price",
                say!("marketplace.price_of_one_pass"),
                60,
            );
            if known {
                page.put(
                    "sale-coin",
                    Body::Choice(Choice {
                        label: say!("marketplace.currency").into(),
                        look: ChoiceLook::Menu,
                        options,
                        chosen: if selected {
                            vec![self.field("sale-coin").into()]
                        } else {
                            Vec::new()
                        },
                        many: false,
                        enabled: ready,
                    }),
                );
                if !selected {
                    page.tells(
                        "sale-currency",
                        say!("marketplace.choose_a_currency_and_check_the_price"),
                        Tone::Warning,
                    );
                }
            }
            field(
                page,
                "sale-copies",
                say!("marketplace.number_of_passes"),
                10,
            );
            field(page, "sale-channel", say!("marketplace.channel"), 42);
            page.small(
                "channel-hint",
                say!("marketplace.the_address_on_the_chain_where_the_pass_is"),
            );
        })
        .enabled(ready && selected && !self.loading);
        if self.asked == Asked::Form {
            self.answer(page);
        }
    }
}
