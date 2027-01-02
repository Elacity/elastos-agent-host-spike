//! Paid apps. Only the first press sends terms. Every later check names just
//! the app, even if Home's first answer was lost.
#[macro_use]
mod words_en;
mod screen;

use super::{Market, Sheet, Want, LOOK_AT_PURCHASE, PURCHASE_FOR};
use crate::pass::Pass;
use crate::store::text;
use elastos_capsule_os::v3::{FormValue, Value as Input};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const TITLE: &str = say!("marketplace.paid_apps");
pub(crate) const OFF: &str = say!("marketplace.paid_apps_are_off_in_this_home_so_it_neither");

#[derive(Clone, Copy, Default, Debug, PartialEq)]
enum Asked {
    #[default]
    Rows,
    Channels,
    Form,
}

#[derive(Default, Debug)]
pub(crate) struct Sales {
    on: Option<bool>,
    switching: bool,
    generation: u64,
    loading: bool,
    list: Value,
    draft: BTreeMap<String, String>,
    channels: Value,
    finding: bool,
    pending: Option<String>,
    submitted: bool,
    until: u64,
    pub(super) due: Option<u64>,
    silent: u8,
    stage: String,
    message: String,
    /// Which part of the sheet the person pressed last. Its answer stands there,
    /// because the rest of a long sheet can be out of sight.
    asked: Asked,
    read_error: String,
    switch_message: String,
}

impl Sales {
    pub(super) fn edit(&mut self, id: &str, value: &str) {
        if self.pending.is_none() {
            self.draft.insert(id.into(), value.into());
            self.message.clear();
        }
    }

    fn field(&self, id: &str) -> &str {
        self.draft.get(id).map_or("", String::as_str)
    }

    fn currencies(&self) -> impl Iterator<Item = &Value> {
        self.list["currencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|coin| coin["address"].is_string() && coin["symbol"].is_string())
    }

    fn rows(&self) -> impl Iterator<Item = &Value> {
        self.list["passes"].as_array().into_iter().flatten()
    }
}

impl Market {
    pub(super) fn open_sales(&mut self) {
        self.sales.asked = Asked::Rows;
        self.load_sales();
    }

    pub(super) fn load_sales(&mut self) {
        self.sales.generation += 1;
        self.sales.loading = true;
        self.ask_first(Want::Sales(self.sales.generation), "passes", json!({}));
    }

    fn can_switch_paid(&self, on: bool) -> bool {
        let offered = match &self.sheet {
            Some(Sheet::Offer(id)) => {
                on && matches!(self.passes.get(id),Some(Pass::Refused(reason)) if reason.off())
            }
            Some(Sheet::Paid) => self.sales.on == Some(!on) && !self.sales.loading,
            _ => false,
        };
        offered && !self.sales.switching && self.sales.pending.is_none()
    }

    pub(super) fn switch_paid(&mut self, on: bool) {
        if self.can_switch_paid(on) {
            self.sales.switch_message.clear();
            self.sales.switching = true;
            self.ask_first(Want::Switch(on), "paid-apps", json!({"on":on}));
        }
    }

    pub(super) fn submit_sale(&mut self, fields: &[FormValue]) {
        if !self.owner
            || self.sheet != Some(Sheet::Paid)
            || self.sales.on != Some(true)
            || self.sales.switching
            || self.sales.loading
            || self.sales.pending.is_some()
        {
            return;
        }
        for field in fields {
            match &field.value {
                Input::Text(value) => self.sales.edit(&field.id, value),
                Input::Chosen(keys) if field.id == "sale-coin" && keys.len() == 1 => {
                    self.sales.edit(&field.id, &keys[0])
                }
                _ => {}
            }
        }
        self.sales.asked = Asked::Form;
        let read = |id| self.sales.field(id).trim();
        let number = read("sale-copies");
        let copies = number.parse::<u64>().ok().filter(|n| {
            (1..=1_000_000_000).contains(n)
                && number.len() <= 10
                && number.bytes().all(|b| b.is_ascii_digit())
        });
        let Some(copies) = copies else {
            self.sales.message = refusal("bad_copies").into();
            return;
        };
        let coin = read("sale-coin");
        if !self.sales.currencies().any(|row| row["address"] == coin) {
            return;
        }
        let terms = json!({"price":read("sale-price"),"copies":copies,"pay_token":coin,"channel":read("sale-channel")});
        let name = read("sale-name").into();
        self.begin_sale(name, Some(terms));
    }

    fn begin_sale(&mut self, name: String, terms: Option<Value>) {
        let mut body = json!({"app_name":name});
        self.sales.submitted = terms.is_some();
        if let Some(terms) = terms {
            body["terms"] = terms;
        }
        self.sales.silent = 0;
        self.sales.pending = Some(name);
        self.sales.message.clear();
        self.sales.until = self.now + PURCHASE_FOR;
        self.ask_first(Want::Sell, "sell-pass", body);
    }

    pub(super) fn sale_button(&mut self, id: &str) {
        if !self.owner {
            return;
        }
        if id == "sales-again" {
            return self.load_sales();
        }
        if self.sales.on != Some(true) || self.sales.pending.is_some() || self.sales.switching {
            return;
        }
        if id == "sale-find" && !self.sales.finding {
            self.sales.finding = true;
            self.sales.message.clear();
            self.sales.asked = Asked::Channels;
            self.ask_first(Want::PassChannels, "pass-channels", json!({}));
        }
        // The list may have changed since this button was drawn. A name
        // can itself exhaust the 64 bytes available for a control id.
        let prefix = format!("resume-{}-", self.sales.generation);
        if let Some(index) = id
            .strip_prefix(&prefix)
            .and_then(|index| index.parse::<usize>().ok())
        {
            let name = self
                .sales
                .rows()
                .nth(index)
                .filter(|row| {
                    row["mine"] == true && matches!(row["state"].as_str(), Some("asked" | "sent"))
                })
                .map(|row| text(row, "app_name", 64));
            if let Some(name) = name {
                self.sales.asked = Asked::Rows;
                self.begin_sale(name, None);
            }
        }
        if let Some(address) = id.strip_prefix("channel-") {
            let found = self.sales.channels["channels"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|one| {
                    one["address"]
                        .as_str()
                        .is_some_and(|a| a.eq_ignore_ascii_case(address))
                });
            if found {
                self.sales.edit("sale-channel", address);
            }
        }
    }

    pub(super) fn poll_sale(&mut self) {
        if self.sales.due.is_some_and(|due| due <= self.now) {
            self.sales.due = None;
            let body = json!({"app_name":self.sales.pending});
            self.ask_first(Want::Sell, "sell-pass", body);
        }
    }

    pub(super) fn sale_answer(&mut self, want: Want, answer: &Value, problem: Option<String>) {
        let error = || {
            problem
                .clone()
                .or_else(|| answer["message"].as_str().map(str::to_owned))
                .unwrap_or_else(|| refusal(&text(answer, "code", 64)).into())
        };
        match want {
            Want::Sales(number) if number == self.sales.generation => {
                self.sales.loading = false;
                self.sales.on = answer["on"].as_bool();
                self.sales.read_error = if self.sales.on.is_none() {
                    error()
                } else {
                    String::new()
                };
                self.sales.list = answer.clone();
                let chosen = self.sales.field("sale-coin");
                // Default only a new form. A failed refresh or a change of
                // currencies cannot put the typed price in a different coin.
                if chosen.is_empty() && self.sales.field("sale-price").trim().is_empty() {
                    let first = self
                        .sales
                        .currencies()
                        .next()
                        .map(|row| text(row, "address", 42))
                        .unwrap_or_default();
                    self.sales.draft.insert("sale-coin".into(), first);
                }
            }
            Want::Switch(on) => {
                self.sales.switching = false;
                if answer["on"] != on {
                    self.sales.switch_message = error();
                }
                self.look_access();
                match self.sheet.clone() {
                    Some(Sheet::Paid) => self.load_sales(),
                    Some(Sheet::Offer(id)) if answer["on"] == true => self.look_at_pass(&id),
                    _ => {}
                }
            }
            Want::PassChannels => {
                self.sales.finding = false;
                self.sales.channels = answer.clone();
                if self.sales.asked != Asked::Channels {
                    return;
                }
                self.sales.message = if answer["state"] == "refused" {
                    error()
                } else if answer["needs_approval"] == true {
                    say!("marketplace.home_may_not_ask_the_directory_of_channels").into()
                } else if answer["known"] != true {
                    say!("marketplace.the_directory_of_channels_did_not_answer_you").into()
                } else if answer["channels"].as_array().is_none_or(Vec::is_empty) {
                    say!("marketplace.the_directory_knows_no_channel_where_your").into()
                } else {
                    String::new()
                };
            }
            Want::Sell => {
                // Home may already have asked Wallet when a reply is lost.
                // As on the page, try twice more, using only the recorded name.
                if answer.is_null() && self.now < self.sales.until && self.sales.silent < 2 {
                    self.sales.silent += 1;
                    self.sales.due = Some(self.now + LOOK_AT_PURCHASE);
                    return;
                }
                if answer["state"] == "waiting" && self.now < self.sales.until {
                    self.sales.silent = 0;
                    self.sales.stage = text(answer, "stage", 64);
                    self.sales.due = Some(self.now + LOOK_AT_PURCHASE);
                } else {
                    let name = self.sales.pending.take().unwrap_or_default();
                    self.sales.stage.clear();
                    if answer["state"] == "on_sale" {
                        if self.sales.submitted && self.sales.field("sale-name").trim() == name {
                            for id in ["sale-name", "sale-copies", "sale-price"] {
                                self.sales.draft.remove(id);
                            }
                        }
                    } else {
                        self.sales.message = format!("{name}: {}", error());
                    }
                }
                self.load_sales();
            }
            _ => {}
        }
    }
}

fn refusal(code: &str) -> &'static str {
    match code {
        "paid_apps_off" => say!("marketplace.paid_apps_are_off_in_this_home_turn_them_on"),
        "not_switched" => say!("marketplace.home_could_not_turn_this_on_or_off_so_all_is"),
        "bad_name" => say!("marketplace.an_app_cannot_have_this_name_write_the_name"),
        "bad_price" => say!("marketplace.write_the_price_as_a_number_with_a_point_for"),
        "bad_copies" => say!("marketplace.write_how_many_passes_there_are_a_whole"),
        "bad_channel" => say!("marketplace.write_the_address_of_your_channel_it_starts"),
        "pass_unchecked" => say!("marketplace.the_chain_or_wallet_gave_no_answer_so_nothing"),
        "web_access" => say!("marketplace.home_may_not_ask_the_chain_yet_allow_the"),
        "no_wallet" => say!("marketplace.you_need_a_wallet_to_sell_a_pass_make_one_in"),
        "not_enough_money" => say!("marketplace.your_wallet_has_less_than_the_fee_of_the"),
        "channel_refused" => say!("marketplace.the_chain_would_refuse_this_so_nothing_was"),
        "other_terms" => say!("marketplace.this_app_has_a_pass_already_or_gets_one_and"),
        "other_person" => say!("marketplace.another_person_of_this_home_sells_the_pass_of"),
        "unread" => say!("marketplace.home_cannot_read_what_it_saved_about_this"),
        "not_started" => say!("marketplace.no_pass_is_on_its_way_for_this_app"),
        "chain_refused" => say!("marketplace.the_chain_refused_this_nothing_is_for_sale"),
        "made_otherwise" => say!("marketplace.the_chain_has_a_pass_for_this_app_and_not_at"),
        "declined" => say!("marketplace.you_declined_this_in_your_wallet"),
        "approval_rejected" => say!("marketplace.you_declined_this_in_your_wallet"),
        "approval_expired" => say!("marketplace.the_request_ran_out_before_you_answered_it"),
        "maybe_sent" => say!("marketplace.this_request_may_be_sent_already_look_in"),
        "not_owner" => say!("marketplace.only_the_owner_of_this_home_can_do_this"),
        _ => say!("marketplace.home_could_not_finish_this_look_at_the_list"),
    }
}
