//! One request as Inbox shows it, and the answers there are to it.
//!
//! Home decides here which answers a request has, in which words, and what the
//! person confirms first. An app gets the words and a name for each answer. It
//! never gets the name of the action that Home then does.

use std::borrow::Cow;

use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use super::super::*;

/// A line of a request: what it is and what it says. Without a label it is a
/// sentence. `at` stands instead of a value for a point in time, because only
/// Home's page knows the person's zone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(in crate::api) struct Fact {
    pub label: String,
    pub value: String,
    /// Milliseconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    /// Stands under "Details".
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

impl Fact {
    fn new(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            at: None,
            more: false,
        }
    }

    fn time(label: &str, seconds: u64) -> Self {
        Self {
            at: time(seconds),
            ..Self::new(
                label,
                if seconds == 0 {
                    say!("server.unavailable")
                } else {
                    ""
                },
            )
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api) enum Says {
    Yes,
    No,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::api) enum Look {
    Plain,
    Primary,
    Danger,
}

impl Look {
    fn name(self) -> &'static str {
        match self {
            Look::Plain => "plain",
            Look::Primary => "primary",
            Look::Danger => "danger",
        }
    }
}

/// The passkey step of an answer, over the request that Home itself has.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Passkey {
    Over(&'static str, Value),
    Browser(&'static str),
    WalletConnect(&'static str),
}

/// What Home does with an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Act {
    /// This action of Inbox.
    Send(String),
    /// Home makes the request again first, and the answer goes to the new one.
    AskBrowserAgain,
    AskWalletConnectAgain,
}

/// Another app that shows the thing itself, and what it is opened with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(in crate::api) struct Opens {
    pub label: String,
    pub app: String,
    pub start: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reply {
    pub id: Cow<'static, str>,
    pub label: Cow<'static, str>,
    pub says: Says,
    pub look: Look,
    pub act: Act,
    /// The question before something is taken away.
    pub sure: Option<&'static str>,
    pub passkey: Option<Passkey>,
    /// What Home opens after it.
    pub then: Option<Opens>,
    /// What the action sends back: exactly the steps of an agent's plan that
    /// this answer is about.
    pub binding: Option<Value>,
}

impl Reply {
    fn yes(
        id: impl Into<Cow<'static, str>>,
        label: impl Into<Cow<'static, str>>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            says: Says::Yes,
            look: Look::Primary,
            act: Act::Send(action.into()),
            sure: None,
            passkey: None,
            then: None,
            binding: None,
        }
    }

    fn no(
        id: impl Into<Cow<'static, str>>,
        label: impl Into<Cow<'static, str>>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            says: Says::No,
            look: Look::Danger,
            ..Self::yes(id, label, action)
        }
    }

    fn look(mut self, look: Look) -> Self {
        self.look = look;
        self
    }

    fn passkey(mut self, passkey: Passkey) -> Self {
        self.passkey = Some(passkey);
        self
    }

    fn binding(mut self, binding: Value) -> Self {
        self.binding = Some(binding);
        self
    }

    fn sure(mut self, question: &'static str) -> Self {
        self.sure = Some(question);
        self
    }

    /// Whether Home puts its own question before this answer.
    pub(super) fn asks(&self) -> bool {
        self.says == Says::Yes || self.sure.is_some() || self.passkey.is_some()
    }
}

/// What the answers depend on beside the request itself.
#[derive(Clone, Copy, Default)]
pub(super) struct Standing {
    /// The person signed in with a wallet, so a yes needs the account's passkey.
    pub wallet_session: bool,
    /// Turning Browser off only finishes what the passkey allowed before.
    pub browser_is_stopping: bool,
    /// The same for WalletConnect.
    pub walletconnect_is_stopping: bool,
}

pub(super) struct Card {
    pub id: String,
    pub app: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    /// The parts of the title and the body that somebody else wrote.
    pub outside: Vec<String>,
    pub facts: Vec<Fact>,
    /// The body ends with this point in time.
    pub on: Option<u64>,
    pub site: Option<String>,
    pub severity: String,
    pub elsewhere: bool,
    pub read: bool,
    pub at: u64,
    /// Counts as a request, not only as news.
    pub counts: bool,
    /// Being shown is all it needs.
    pub reads: bool,
    pub dismiss: bool,
    pub replies: Vec<Reply>,
    pub opens: Vec<Opens>,
    pub approved: Option<Value>,
    /// Names exactly this content with these answers.
    pub mark: String,
}

const CUSTODY: [&str; 5] = [
    crate::custody_surface::INBOX_KIND_NODE_REQUEST,
    crate::custody_surface::INBOX_KIND_NODE_APPROVING,
    crate::custody_surface::INBOX_KIND_NODE_RESUMABLE,
    crate::custody_surface::INBOX_KIND_NODE_INCOMPLETE,
    crate::custody_surface::INBOX_KIND_NODE_TAKEN,
];

const STOP_SHARING: &str = say!("server.stop_sharing_minted_assets_metadata_on_public");
const STOP_EXIT: &str = say!("server.turn_off_browser_exit_contacts_using_this");
const STOP_BROWSER: &str = say!("server.turn_off_web_access_for_browser_open_browser");
const STOP_WALLETCONNECT: &str = say!("server.turn_off_web_access_for_walletconnect_any");
const END_HOSTED: &str = say!("server.end_this_access_nothing_goes_to_this_ai");
const REVOKE_SERVICE: &str = say!("server.revoke_this_access_your_contact_can_no_longer");
const NOT_THE_UPDATE: &str = say!("server.the_update_details_do_not_match_the_request");

impl Card {
    pub(super) fn read(entry: HomeNotificationEntrySummary, standing: Standing) -> Self {
        let action = entry
            .action_ref
            .as_ref()
            .map(|action| action.action_id.clone())
            .unwrap_or_default();
        let custody = CUSTODY.contains(&entry.kind.as_str());
        // While Home loads a new version of an app, there is nothing to press.
        let loads = entry.kind == "app_update_available" && action.is_empty();
        let mut card = Card {
            outside: outside_words(&entry),
            title: some_words(&entry.title, "Request"),
            body: some_words(&entry.body, say!("server.this_request_needs_your_review")),
            facts: Vec::new(),
            on: None,
            site: site(&entry),
            counts: !matches!(
                entry.kind.as_str(),
                "carrier_www_refusal"
                    | "home_update_available"
                    | "home_storage_low"
                    | "app_update_available"
                    | "walletconnect_internet_decision"
                    | "service_access_grant"
                    | "hosted_route_history"
                    | "browser_internet_decision"
            ),
            reads: !custody
                && !matches!(
                    entry.kind.as_str(),
                    "wallet_approval_request"
                        | "app_update_request"
                        | "browser_internet_request"
                        | "walletconnect_internet_request"
                        | "contact_request"
                        | "service_access_request"
                ),
            dismiss: entry.kind != "home_storage_low"
                && !custody
                && !loads
                && !matches!(
                    entry.kind.as_str(),
                    "installed_apps_unreadable"
                        | "agents_unreadable"
                        | "app_messages_unreadable"
                        | "home_config_unreadable"
                        | "provider_install_request"
                        | "app_update_request"
                        | "browser_internet_request"
                        | "browser_internet_decision"
                        | "walletconnect_internet_request"
                        | "walletconnect_internet_decision"
                        | "carrier_www_refusal"
                        | "wallet_approval_request"
                        | "capability_request"
                        | "inspect_action_request"
                        | "agent_plan"
                        | "external_http_request"
                        | "hosted_route_decision"
                        | "hosted_route_history"
                        | "contact_request"
                        | "service_access_request"
                        | "service_access_grant"
                        | "community_presence_request"
                        | "public_metadata_consent"
                        | "public_metadata_sharing"
                        | "public_metadata_paused"
                        | "public_metadata_stopping"
                        | "public_metadata_unreadable"
                ),
            replies: Vec::new(),
            opens: opens(&entry, &action),
            approved: None,
            mark: String::new(),
            id: entry.id.clone(),
            app: entry.source_app.clone(),
            kind: entry.kind.clone(),
            severity: entry.severity.clone(),
            elsewhere: entry.asked_in.is_some(),
            read: entry.read,
            at: entry.created_at,
        };
        match entry.kind.as_str() {
            _ if custody => card.custody(&entry),
            "app_update_request" | "provider_install_request" => {
                card.facts = facts_of(&card.body);
            }
            "agent_plan" => card.facts = facts_of_a_plan(&card.body),
            "community_presence_request" => card.facts = facts_of_community(&entry, &card.body),
            "browser_internet_request" => {
                card.title = say!("server.allow_browser_to_open_websites").into()
            }
            "browser_internet_decision" => card.on = time(entry.created_at),
            "walletconnect_internet_request" => {
                card.title = say!("server.allow_walletconnect_to_connect_wallets").into();
            }
            "walletconnect_internet_decision" => {
                card.title = say!("server.walletconnect_web_access").into();
                card.body = card
                    .body
                    .replace("internet access", "web access")
                    .replace("the internet", "the web");
            }
            _ => {}
        }
        card.replies = replies(&entry, &action, standing);
        if entry.kind == "app_update_request" && card.replies.is_empty() {
            card.facts.push(Fact::new("", NOT_THE_UPDATE));
        }
        if standing.wallet_session {
            for reply in &mut card.replies {
                let Act::Send(action) = &reply.act else {
                    continue;
                };
                if super::super::gateway_inbox::needs_account_passkey(action) {
                    let over = json!({ "action_id": action });
                    reply.passkey = Some(Passkey::Over("inbox.approve", over));
                }
            }
        }
        card.approved = entry.step_up_request;
        card.mark = card.name();
        card
    }

    /// The fields of the request that the admin's passkey approves, as Home
    /// rebuilt them from its own record.
    fn custody(&mut self, entry: &HomeNotificationEntrySummary) {
        let Some(request) = custody_request(entry) else {
            self.title = say!("server.custody_request").into();
            return;
        };
        let text = |name: &str| request[name].as_str().unwrap_or_default().to_string();
        let days = format!("{} days", request["term_days"]);
        self.body = format!("{days}, run by {} in {}", text("run_by"), text("location"));
        for name in ["run_by", "location"] {
            self.outside.push(text(name));
        }
        let note = match entry.kind.as_str() {
            crate::custody_surface::INBOX_KIND_NODE_INCOMPLETE => {
                say!("server.this_homes_custody_setup_did_not_finish_and")
            }
            crate::custody_surface::INBOX_KIND_NODE_TAKEN => {
                say!("server.this_home_already_serves_another_owner")
            }
            // One yes is a yes to all three duties.
            _ => crate::custody_surface::NODE_REQUEST_DUTIES,
        };
        self.facts.push(Fact::new("", note));
        self.facts
            .push(Fact::new(say!("server.owner"), text("owner_name")));
        self.facts.push(Fact::new(say!("server.term"), days));
        self.facts
            .push(Fact::new(say!("server.run_by"), text("run_by")));
        self.facts
            .push(Fact::new(say!("server.location"), text("location")));
        // An approval that began goes on past the end of its request.
        if entry.kind == crate::custody_surface::INBOX_KIND_NODE_REQUEST {
            let ends = request["expires_at"].as_u64().unwrap_or_default();
            self.facts.push(Fact::time(say!("server.expires"), ends));
        }
        self.facts.push(Fact {
            more: true,
            ..Fact::new(say!("server.owners_home"), text("owner_home"))
        });
    }

    /// A hosted decision, or what became of one. These are the owner's own
    /// records and not notifications.
    #[cfg(unix)]
    pub(super) fn hosted(
        route: &crate::api::model_provider_egress_decision::HostedRouteSummary,
        standing: Standing,
    ) -> Option<Self> {
        let route = serde_json::to_value(route).ok()?;
        let text = |name: &str| route[name].as_str().unwrap_or_default();
        let (id, status) = (text("id"), text("status"));
        let named = (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b":-".contains(&byte));
        let word = match status {
            "pending" => "Pending",
            "approved" => "Approved",
            "denied" => "Denied",
            "ended" => "Ended",
            "expired" => "Expired",
            _ => return None,
        };
        if !named {
            return None;
        }
        let pending = status == "pending";
        let connection = route["connection"] == true;
        let provider = some_words(text("provider"), say!("server.hosted_model"));
        let expires_at = route["expires_at"].as_u64().unwrap_or_default();
        let mut facts = Vec::new();
        if route["once_more"] == true {
            facts.push(Fact::new(
                "",
                say!("server.home_was_started_again_allow_it_once_more"),
            ));
        }
        facts.push(Fact::new(say!("server.provider"), provider.clone()));
        if connection {
            facts.push(Fact::new(
                say!("server.approved_https_origin"),
                text("origin"),
            ));
            facts.push(Fact::new(
                "",
                say!("server.runtime_may_check_the_key_and_send_configured"),
            ));
        } else {
            let path = format!("{} {}{}", text("method"), text("origin"), text("path"));
            facts.push(Fact::new(say!("server.route"), path));
            facts.push(Fact::new(
                say!("server.exact_url_sha256"),
                text("url_sha256"),
            ));
            facts.push(Fact::new(say!("server.origin"), text("origin")));
        }
        facts.push(Fact::new(say!("server.recipient"), text("recipient")));
        facts.push(Fact::new(say!("server.payer"), text("payer")));
        if !connection {
            facts.push(Fact::new(say!("server.purpose"), text("purpose")));
        }
        if connection && expires_at == 0 {
            facts.push(Fact::new(
                say!("server.expires"),
                say!("server.until_end_or_configuration_change"),
            ));
        } else if status != "expired" || expires_at > 0 {
            // One that ended before its time has no time here that would be true.
            facts.push(Fact::time(say!("server.expires"), expires_at));
        }
        let what = if connection { "connection" } else { "route" };
        let system = text("offer_id").starts_with("validation:");
        let entry = HomeNotificationEntrySummary {
            id: format!("external-http-request:{id}"),
            source_app: if system {
                SYSTEM_CAPSULE_ID
            } else {
                "assistant"
            }
            .into(),
            kind: if pending {
                "hosted_route_decision"
            } else {
                "hosted_route_history"
            }
            .into(),
            title: format!("{provider} {what} · {word}"),
            body: format!("{} {}", text("origin"), text("purpose"))
                .trim()
                .into(),
            action_ref: match status {
                "pending" => Some(format!("model-egress-approve:{id}")),
                "approved" => Some(format!("model-egress-end:{id}")),
                _ => None,
            }
            .map(|action_id| HomeNotificationActionSummary {
                app: INBOX_CAPSULE_ID.into(),
                action_id,
            }),
            severity: if pending { "attention" } else { "info" }.into(),
            read: true,
            created_at: route["requested_at"].as_u64().unwrap_or_default(),
            ..Default::default()
        };
        let mut card = Card::read(entry, standing);
        card.outside.push(provider);
        card.facts = facts;
        card.mark = card.name();
        Some(card)
    }

    /// Two cards with one name ask the person for the same.
    fn name(&self) -> String {
        // Whether the app waits at this moment comes and goes, and changes
        // nothing about what the person answers.
        let went_on = super::super::gateway_inbox::WENT_ON;
        let body = self.body.strip_suffix(went_on);
        let body = body.map_or(self.body.as_str(), str::trim_end);
        let replies: Vec<_> = self
            .replies
            .iter()
            .map(|reply| {
                json!([
                    reply.id,
                    reply.label,
                    format!("{:?}", reply.act),
                    format!("{:?}", reply.passkey),
                    reply.binding,
                ])
            })
            .collect();
        let content = json!([
            self.id,
            self.kind,
            self.title,
            body,
            self.facts,
            self.site,
            self.at,
            self.approved,
            replies,
        ]);
        hex::encode(Sha256::digest(content.to_string().as_bytes()))
    }

    pub(super) fn reply(&self, id: &str) -> Option<&Reply> {
        self.replies.iter().find(|reply| reply.id == id)
    }

    /// The no that `refuse` gives when it is not told which one.
    pub(super) fn no(&self) -> Option<&Reply> {
        self.replies.iter().find(|reply| reply.says == Says::No)
    }

    /// What an app gets of it.
    pub(super) fn shown(&self) -> Value {
        let answers: Vec<_> = self
            .replies
            .iter()
            .map(|reply| {
                json!({
                    "id": reply.id,
                    "label": reply.label,
                    "says": if reply.says == Says::Yes { "yes" } else { "no" },
                    "asks": reply.asks(),
                    "look": reply.look.name(),
                })
            })
            .collect();
        let mut shown = json!({
            "id": self.id,
            "app": self.app,
            "kind": self.kind,
            "title": self.title,
            "body": self.body,
            "severity": self.severity,
            "read": self.read,
            "at": self.at.saturating_mul(1000),
            "answers": answers,
            "can_refuse": self.no().is_some_and(|reply| !reply.asks()),
            "mark": self.mark,
            "waits": self.waits(),
        });
        let mut also = |name: &str, value: Value| shown[name] = value;
        if self.elsewhere {
            also("elsewhere", true.into());
        }
        if !self.outside.is_empty() {
            also("outside", json!(self.outside));
        }
        if !self.facts.is_empty() {
            also("facts", json!(self.facts));
        }
        if let Some(on) = self.on {
            also("on", on.into());
        }
        if let Some(site) = &self.site {
            also("site", json!(site));
        }
        if !self.opens.is_empty() {
            also("opens", json!(self.opens));
        }
        if self.dismiss {
            also("dismiss", true.into());
        }
        if self.settled() {
            also("settled", true.into());
        }
        if self.reads && !self.read {
            also("reads", true.into());
        }
        shown
    }

    /// The same in at most so many bytes, so that one very long request never
    /// keeps an app from the others. Home's question has all of it.
    pub(super) fn shown_within(&self, most: usize) -> Value {
        let mut shown = self.shown();
        if shown.to_string().len() <= most {
            return shown;
        }
        shown["cut"] = true.into();
        shown["title"] = start_of(&self.title, most / 8).into();
        shown["body"] = start_of(&self.body, most / 4).into();
        for name in ["outside", "facts"] {
            let Some(Value::Array(parts)) = shown.get_mut(name) else {
                continue;
            };
            let mut room = most / 4;
            parts.retain(|part| {
                room = room.saturating_sub(part.to_string().len() + 1);
                room > 0
            });
        }
        shown
    }

    /// The person has decided it already, and it stays for them to look at.
    fn settled(&self) -> bool {
        const KINDS: [&str; 4] = [
            "browser_internet_decision",
            "walletconnect_internet_decision",
            "service_access_grant",
            "hosted_route_history",
        ];
        !self.waits() && KINDS.contains(&self.kind.as_str())
    }

    /// Somebody still has to say yes or no.
    fn waits(&self) -> bool {
        self.severity == "attention"
    }
}

/// As much of a text as takes so many bytes in JSON.
pub(super) fn start_of(text: &str, most: usize) -> &str {
    let mut taken = 0;
    let end = text.char_indices().find(|(_, ch)| {
        taken += match ch {
            '"' | '\\' => 2,
            ch if ch.is_control() => 6,
            ch => ch.len_utf8(),
        };
        taken > most
    });
    end.map_or(text, |(end, _)| &text[..end])
}

/// A point in time for the page. Home gives 0 where it does not know one.
fn time(seconds: u64) -> Option<u64> {
    (seconds > 0).then(|| seconds.saturating_mul(1000))
}

fn some_words(text: &str, otherwise: &str) -> String {
    match text.trim() {
        "" => otherwise.into(),
        text => text.into(),
    }
}

fn declines_only(kind: &str) -> bool {
    use crate::custody_surface as custody;
    kind == custody::INBOX_KIND_NODE_INCOMPLETE || kind == custody::INBOX_KIND_NODE_TAKEN
}

/// The custody request of this card, when its action names the same one.
fn custody_request(entry: &HomeNotificationEntrySummary) -> Option<&Value> {
    let request = entry.step_up_request.as_ref()?;
    let id = request["request_id"].as_str()?;
    let verb = if declines_only(&entry.kind) {
        crate::custody_surface::INBOX_ACTION_DECLINE_REQUEST
    } else {
        crate::custody_surface::INBOX_ACTION_APPROVE_REQUEST
    };
    let action = &entry.action_ref.as_ref()?.action_id;
    (*action == format!("{verb}:{id}")).then_some(request)
}

/// The site that asks for a wallet, when it is one plain address.
fn site(entry: &HomeNotificationEntrySummary) -> Option<String> {
    let origin = entry.requesting_origin.as_deref()?;
    let of_browser = entry.kind == "wallet_approval_request" && entry.source_app == "browser";
    let host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))?;
    let plain = !host.is_empty()
        && origin.len() <= 512
        && host
            .chars()
            .all(|ch| ch.is_ascii_graphic() && !"/?#@\\".contains(ch));
    (of_browser && plain).then(|| origin.to_string())
}

/// "Label: value" lines are facts, and every other line is a sentence.
fn facts_of(body: &str) -> Vec<Fact> {
    body.lines()
        .map(|line| {
            let fact = line.split_once(": ").filter(|(label, _)| {
                label.len() <= 33
                    && label.starts_with(|ch: char| ch.is_ascii_uppercase())
                    && label
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == ' ' || ch == '-')
            });
            match fact {
                Some((label, value)) => Fact::new(label, value),
                None => Fact::new("", line),
            }
        })
        .collect()
}

/// An agent's plan in plain words, and under "Details" the exact steps that a
/// yes allows. Without plain words the exact steps are all there is.
fn facts_of_a_plan(body: &str) -> Vec<Fact> {
    let exact = |fact: &Fact| {
        let step = fact.label.strip_prefix("Step ");
        step.is_some_and(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
            || ["Gate preview", "Binding sha256"].contains(&fact.label.as_str())
    };
    let mut facts = facts_of(body);
    if !facts.iter().all(exact) {
        for fact in &mut facts {
            fact.more = exact(fact);
        }
    }
    facts
}

/// Under which name everybody in Community would see this person.
fn facts_of_community(entry: &HomeNotificationEntrySummary, body: &str) -> Vec<Fact> {
    let name = entry.request_binding.as_ref();
    let name = name.and_then(|shown| shown["name"].as_str());
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => vec![
            Fact::new("", body),
            Fact::new(say!("server.your_name"), name),
        ],
        None => Vec::new(),
    }
}

/// The names and places in a title or a body that another person, app or site
/// chose. Home's own words come after the name, so the last match ends it: a
/// name that holds the same words must not end it early.
fn outside_words(entry: &HomeNotificationEntrySummary) -> Vec<String> {
    let before = |text: &str, words: &str| {
        text.rfind(words)
            .filter(|cut| *cut > 0)
            .map(|cut| text[..cut].to_string())
    };
    let (title, body) = (entry.title.trim(), entry.body.trim());
    let mut found: Vec<String> = Vec::new();
    match entry.kind.as_str() {
        kind if CUSTODY.contains(&kind) => {
            let owner = entry.step_up_request.as_ref();
            found.extend(owner.and_then(|request| request["owner_name"].as_str().map(Into::into)));
        }
        "agent_plan" => found.extend(
            before(title, " asks to write a file")
                .or_else(|| before(title, " asks you to approve ")),
        ),
        "contact_request" => found.extend(before(title, " wants to add you")),
        "room_access_request" => found.extend(before(title, " wants to join Chat")),
        "provider_install_request" => match service_named(title) {
            Some(name) => found.push(name.into()),
            None => found.extend(
                ["Install ", "Update "]
                    .iter()
                    .find_map(|word| title.strip_prefix(word))
                    .map(Into::into),
            ),
        },
        "app_update_request" => found.extend(
            before(title, " to ")
                .and_then(|name| name.strip_prefix("Update ").map(str::to_string))
                .filter(|name| !name.is_empty()),
        ),
        // The version stands between the name and Home's words, and has no space.
        "app_update_available" => {
            found.extend(before(title, " is available").and_then(|name| before(&name, " ")))
        }
        "service_access_request" | "service_access_grant" => {
            found.extend(
                before(title, " requests your ").or_else(|| before(title, " may use your ")),
            );
            let service = [" wants to use ", " may use "]
                .iter()
                .find_map(|words| body.split_once(words))
                .and_then(|(_, rest)| rest.split_once(". "));
            found.extend(service.map(|(name, _)| name.to_string()));
        }
        "wallet_approval_request" => found.extend(before(body, " requests wallet approval")),
        "hosted_route_decision" => found.extend(
            title
                .strip_suffix(" access request")
                .filter(|name| !name.is_empty())
                .map(Into::into),
        ),
        "capability_request" => {
            let who = [" asks to ", " wants to ", " requests "]
                .iter()
                .find_map(|words| before(body, words));
            found.extend(who.map(asker));
            // Home's own sentences stand behind the one that names the place.
            let mut asked = body;
            for homes in super::super::gateway_inbox::HOMES_LAST_WORDS {
                asked = asked.strip_suffix(homes).map_or(asked, str::trim_end);
            }
            let asked = asked.strip_suffix('.').and_then(place_asked_for);
            found.extend(asked.into_iter().flat_map(place_names));
        }
        _ => {}
    }
    // Home's own words for somebody without a name are no names.
    let homes = [
        say!("server.a_capsule"),
        say!("server.an_app"),
        say!("server.hosted_model"),
    ];
    found.retain(|words| !words.trim().is_empty() && !homes.contains(&words.as_str()));
    found.dedup();
    found
}

/// The name of a service in `"Use the service \"weather\" 1.2"`.
fn service_named(title: &str) -> Option<&str> {
    let rest = ["Use the service ", "Update the service "]
        .iter()
        .find_map(|words| title.strip_prefix(words))?;
    let end = rest.rfind('"')?;
    rest.starts_with('"').then(|| &rest[..=end])
}

/// Who asks, without the words of Home around the key of its publisher.
fn asker(who: String) -> String {
    match who.rfind(" (publisher key ") {
        Some(cut) if cut > 0 && who.ends_with(')') => who[..cut].into(),
        _ => who,
    }
}

/// The names in a place that is asked for. Home's own words around them stay
/// Home's, so a page can say them in another language.
fn place_names(place: &str) -> Vec<String> {
    if place == "its own folder" || place == crate::old_app_files::PLACE {
        return Vec::new();
    }
    if let Some(rest) = place.strip_prefix("something in ") {
        return place_names(rest);
    }
    for around in [" in its own folder", " in your Library"] {
        if let Some(name) = place.strip_suffix(around) {
            return vec![name.into()];
        }
    }
    if let Some((what, rest)) = place.split_once(" with the service ") {
        if let Some((service, _)) = rest.rsplit_once(" of the publisher with the key ") {
            let what = (what != "everything").then(|| what.to_string());
            return what.into_iter().chain([service.into()]).collect();
        }
    }
    vec![place.into()]
}

/// The place that an app asks for, behind Home's word for what it would do
/// there (`capability_summary::action_word`).
fn place_asked_for(sentence: &str) -> Option<&str> {
    let words = [
        "read",
        "write",
        "delete",
        "message",
        "run",
        "administer",
        "buy through",
        "use",
    ];
    let asks = sentence.match_indices(" asks to ").find_map(|(at, asks)| {
        let rest = &sentence[at + asks.len()..];
        words.iter().find_map(|word| {
            let rest = rest.strip_prefix(word)?;
            // "use (something this Home has no word for)"
            let rest = match rest.strip_prefix(" (").filter(|_| *word == "use") {
                Some(rest) => rest.split_once(')')?.1,
                None => rest,
            };
            rest.strip_prefix(' ')
        })
    });
    asks.or_else(|| {
        let (_, rest) = sentence.split_once(" requests ")?;
        rest.split_once(" access to ").map(|(_, place)| place)
    })
}

/// "Add Nora". A name that is long or empty stays out of the button.
fn add_label(title: &str) -> Cow<'static, str> {
    let name = title
        .rfind(" wants to add you")
        .map_or("", |end| &title[..end]);
    // Signs that turn round what stands beside them have no place in a button.
    let turns = |ch: &char| matches!(ch, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let name: String = name.chars().filter(|ch| !turns(ch)).collect();
    match name.split_whitespace().next() {
        Some(first) if first.chars().count() <= 20 => {
            format!(say!("server.add_first"), first = first).into()
        }
        _ => say!("server.add").into(),
    }
}

/// The answers that Home offers for one folder or file of the person, when the
/// owner chose that answers to apps last, and the contacts to choose from. All
/// that are a yes weigh the same.
fn more_answers(entry: &HomeNotificationEntrySummary) -> Option<Vec<Reply>> {
    let answers = entry.answers.iter().enumerate().map(|(at, answer)| {
        let action = answer.action_id.as_str();
        let label = answer.label.clone();
        let named = |prefix: &str| action.strip_prefix(prefix).is_some_and(|id| !id.is_empty());
        if named("capability-always-request:") {
            Some(Reply::yes("always", label, action).look(Look::Plain))
        } else if named("capability-once-request:") {
            Some(Reply::yes("once", label, action).look(Look::Plain))
        } else if named(gateway_inbox::app_question::CHOOSE_ACTION) {
            Some(Reply::yes(format!("person-{at}"), label, action).look(Look::Plain))
        } else if named("capability-deny-request:") {
            Some(Reply::no("deny", label, action))
        } else {
            None
        }
    });
    // An answer that this Home does not know leaves the card its two buttons.
    answers
        .collect::<Option<Vec<_>>>()
        .filter(|answers| !answers.is_empty())
}

fn opens(entry: &HomeNotificationEntrySummary, action: &str) -> Vec<Opens> {
    let open = |app: &str, start: Value| Opens {
        label: format!(say!("server.open_app"), app = app_name(app)),
        app: app.into(),
        start,
    };
    let wallet = |request: &str| Opens {
        label: say!("server.review_in_wallet").into(),
        ..open(WALLET_CAPSULE_ID, json!({ "wallet_request": request }))
    };
    match entry.kind.as_str() {
        "carrier_www_refusal" => {
            return vec![open(
                SYSTEM_CAPSULE_ID,
                json!({ "settings": "models", "focus": "www" }),
            )]
        }
        "web_access_notice" => {
            return vec![
                open(WALLET_CAPSULE_ID, json!({})),
                open(MARKETPLACE_CAPSULE_ID, json!({})),
            ]
        }
        "home_storage_low" => return vec![open(SYSTEM_CAPSULE_ID, json!({"settings":"storage"}))],
        "home_update_available" => {
            return vec![Opens {
                label: say!("server.open_this_home").into(),
                app: SYSTEM_CAPSULE_ID.into(),
                start: json!({ "settings": "about", "focus": "update" }),
            }]
        }
        // Inbox decides these itself.
        "app_update_request"
        | "contact_request"
        | "walletconnect_internet_request"
        | "walletconnect_internet_decision"
        | "browser_internet_request"
        | "browser_internet_decision"
        | "public_metadata_consent"
        | "public_metadata_sharing"
        | "public_metadata_paused"
        | "public_metadata_stopping"
        | "public_metadata_unreadable" => return Vec::new(),
        // It waits for the owner of this Home or for another person.
        "capability_request" if action.is_empty() => return Vec::new(),
        _ => {}
    }
    let source = entry.source_app.trim();
    let mut found = Vec::new();
    if let Some(request) = action.strip_prefix("wallet-review-request:") {
        found.push(wallet(request));
        return found;
    }
    if !source.is_empty() && source != INBOX_CAPSULE_ID && source != HOME_CAPSULE_ID {
        // A message notice opens its own conversation.
        let start = match action.strip_prefix("chat-open-direct:") {
            Some(conversation) => json!({ "conversation_id": conversation }),
            None if action == "chat-open-community" => json!({ "conversation_id": "community" }),
            None => json!({}),
        };
        found.push(open(source, start));
    }
    if let Some(request) = action.strip_prefix("wallet-approve-request:") {
        found.push(wallet(request));
    }
    found
}

/// The app's name as Home's desk shows it.
fn app_name(id: &str) -> String {
    match id {
        CHAT_ROOM_CAPSULE_ID => return "Chat".into(),
        WALLET_WALLETCONNECT_CAPSULE_ID => return "WalletConnect".into(),
        _ => {}
    }
    let mut words = id.split('-').map(|word| {
        let mut letters = word.chars();
        letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect::<String>())
            .unwrap_or_default()
    });
    let first = words.next().unwrap_or_default();
    words.fold(first, |name, word| format!("{name} {word}"))
}

fn replies(entry: &HomeNotificationEntrySummary, action: &str, standing: Standing) -> Vec<Reply> {
    use super::super::gateway_browser_internet as browser;
    use super::super::gateway_walletconnect as walletconnect;
    let id_after = |prefix: &str| action.strip_prefix(prefix);
    let pair =
        |yes: (&'static str, &'static str), no: (&'static str, &'static str), deny: String| {
            vec![
                Reply::yes(yes.0, yes.1, action),
                Reply::no(no.0, no.1, deny),
            ]
        };
    const APPROVE: (&str, &str) = ("approve", say!("server.approve"));
    const DENY: (&str, &str) = ("deny", say!("server.deny"));
    match entry.kind.as_str() {
        "app_update_request" => {
            let cid = entry.request_binding.as_ref();
            let cid = cid.and_then(|update| update["cid"].as_str());
            return match (cid, id_after("app-update-approve:")) {
                (Some(cid), Some(asked)) if !cid.is_empty() && cid == asked => {
                    pair(APPROVE, DENY, format!("app-update-deny:{cid}"))
                }
                _ => Vec::new(),
            };
        }
        "app_update_available" => {
            return match id_after("app-update-load:") {
                Some(_) => vec![Reply::yes("update", "Update", action)],
                None => Vec::new(),
            };
        }
        "public_metadata_consent" => {
            let request = entry.step_up_request.as_ref();
            return request
                .filter(|_| entry.passkey_approval && action == "public-metadata-enable")
                .map(|request| {
                    let over = Passkey::Over("creator.public_ipfs.enable", request.clone());
                    Reply::yes("agree", say!("server.agree"), action).passkey(over)
                })
                .into_iter()
                .collect();
        }
        "public_metadata_stopping" if action == "public-metadata-stop" => {
            return vec![Reply::no("stop", say!("server.try_again"), action).look(Look::Primary)];
        }
        "public_metadata_sharing" | "public_metadata_paused" | "public_metadata_unreadable"
            if action == "public-metadata-stop" =>
        {
            return vec![Reply::no("stop", say!("server.stop_sharing"), action).sure(STOP_SHARING)];
        }
        "walletconnect_internet_request" | "walletconnect_internet_decision" => {
            let grant = Passkey::WalletConnect(walletconnect::GRANT);
            let then = Opens {
                label: say!("server.open_walletconnect").into(),
                app: WALLET_WALLETCONNECT_CAPSULE_ID.into(),
                start: json!({}),
            };
            let allow = |act: Act| Reply {
                act,
                then: Some(then.clone()),
                ..Reply::yes("allow", say!("server.allow"), action).passkey(grant.clone())
            };
            if entry.kind == "walletconnect_internet_request" {
                if let Some(id) = id_after("walletconnect-internet-allow:") {
                    let deny = format!("walletconnect-internet-deny:{id}");
                    return vec![
                        Reply::no("deny", say!("server.dont_allow"), deny).look(Look::Plain),
                        allow(Act::Send(action.into())),
                    ];
                }
            }
            if id_after("walletconnect-internet-turn-off:").is_some() {
                return vec![if standing.walletconnect_is_stopping {
                    Reply::no("off", say!("server.finish_disconnecting"), action)
                        .sure(STOP_WALLETCONNECT)
                } else {
                    Reply::no("off", say!("server.turn_off_web_access"), action)
                        .sure(STOP_WALLETCONNECT)
                        .passkey(Passkey::WalletConnect(walletconnect::REVOKE))
                }];
            }
            return match entry.kind.as_str() {
                "walletconnect_internet_decision" => vec![allow(Act::AskWalletConnectAgain)],
                _ => Vec::new(),
            };
        }
        "browser_internet_request" | "browser_internet_decision" => {
            let exit_off = || {
                Reply::no(
                    "exit-off",
                    say!("server.turn_off_browser_exit"),
                    browser::SHARED_OFF,
                )
                .sure(STOP_EXIT)
            };
            let allow = |label: &'static str, act: Act| Reply {
                act,
                then: Some(Opens {
                    label: say!("server.open_browser").into(),
                    app: BROWSER_CAPSULE_ID.into(),
                    start: json!({}),
                }),
                ..Reply::yes("allow", label, action)
                    .passkey(Passkey::Browser(browser::GRANT_OPERATION))
            };
            if action == browser::SHARED_OFF_RETRY {
                return vec![
                    Reply::no("exit-off", say!("server.retry"), action).look(Look::Primary)
                ];
            }
            if action == browser::SHARED_OFF {
                return vec![
                    exit_off(),
                    allow(say!("server.allow_local_browsing"), Act::AskBrowserAgain),
                ];
            }
            if let Some(id) = id_after("browser-internet-allow:") {
                let deny = format!("browser-internet-deny:{id}");
                let mut found = vec![
                    Reply::no("deny", say!("server.dont_allow"), deny).look(Look::Plain),
                    allow(say!("server.allow"), Act::Send(action.into())),
                ];
                let second = entry.secondary_action_ref.as_ref();
                if second.is_some_and(|second| second.action_id == browser::SHARED_OFF) {
                    found.push(exit_off());
                }
                return found;
            }
            if id_after("browser-internet-turn-off:").is_some() {
                let off =
                    Reply::no("off", say!("server.turn_off_web_access"), action).sure(STOP_BROWSER);
                return vec![if standing.browser_is_stopping {
                    off
                } else {
                    off.passkey(Passkey::Browser(browser::REVOKE_OPERATION))
                }];
            }
            return match action {
                "browser-internet-request" => {
                    vec![allow(say!("server.allow"), Act::AskBrowserAgain)]
                }
                _ => Vec::new(),
            };
        }
        "provider_install_request" => {
            let Some((cid, request)) =
                id_after("provider-install-approve:").zip(entry.request_binding.as_ref())
            else {
                return Vec::new();
            };
            let over = Passkey::Over(crate::provider_install::APPROVE, request.clone());
            return vec![
                Reply::yes("approve", say!("server.approve"), action).passkey(over),
                Reply::no(
                    "deny",
                    say!("server.deny"),
                    format!("provider-install-deny:{cid}"),
                ),
            ];
        }
        "inspect_action_request" => {
            let Some(id) = id_after("inspect-approve-request:") else {
                return Vec::new();
            };
            let over = Passkey::Over("inspect.approve", json!({ "request_id": id }));
            return vec![
                Reply::yes("approve", say!("server.approve"), action).passkey(over),
                Reply::no(
                    "deny",
                    say!("server.deny"),
                    format!("inspect-deny-request:{id}"),
                ),
            ];
        }
        "agent_plan" => {
            // The answer sends back the exact binding that the card shows.
            let Some((id, binding)) =
                id_after("agent-plan-approve-request:").zip(entry.request_binding.as_ref())
            else {
                return Vec::new();
            };
            let deny = Reply::no(
                "deny",
                say!("server.deny"),
                format!("agent-plan-deny-request:{id}"),
            );
            if binding["request_id"].as_str() != Some(id) {
                return vec![deny];
            }
            let over = Passkey::Over("agent_plan.approve", json!({ "request_id": id }));
            let one = Reply::yes("approve", say!("server.approve"), action)
                .passkey(over)
                .binding(binding.clone());
            return match whole_plan(id, &entry.step_bindings) {
                Some(all) => {
                    let label = say!("server.approve_only_the_next_step").into();
                    let one = Reply { label, ..one };
                    vec![all, one.look(Look::Plain), deny]
                }
                None => vec![one, deny],
            };
        }
        kind if CUSTODY.contains(&kind) => return custody_replies(entry, action),
        _ => {}
    }
    if let Some(id) = id_after("room-approve-request:") {
        return pair(APPROVE, DENY, format!("room-deny-request:{id}"));
    }
    if let Some(id) = id_after("contact-accept-request:") {
        let decline = format!("contact-decline-request:{id}");
        return vec![
            Reply::no("decline", say!("server.decline"), decline).look(Look::Plain),
            Reply::yes("accept", add_label(entry.title.trim()), action),
        ];
    }
    if let Some(id) = id_after("service-approve-request:") {
        return pair(APPROVE, DENY, format!("service-deny-request:{id}"));
    }
    if id_after("service-deny-request:").is_some() {
        return vec![Reply::no("revoke", say!("server.revoke_access"), action).sure(REVOKE_SERVICE)];
    }
    if let Some(id) = id_after("wallet-approve-request:") {
        // Only Wallet shows what a request signs, so only Wallet approves it.
        let reject = format!("wallet-reject-request:{id}");
        return vec![Reply::no("reject", say!("server.reject"), reject)];
    }
    if let Some(id) = id_after("capability-approve-request:") {
        let deny = format!("capability-deny-request:{id}");
        return more_answers(entry).unwrap_or_else(|| {
            vec![
                Reply::no("deny", say!("server.dont_allow"), deny).look(Look::Plain),
                Reply::yes("allow", say!("server.allow"), action),
            ]
        });
    }
    if let Some(id) = id_after("model-egress-approve:") {
        let mut found = pair(APPROVE, DENY, format!("model-egress-deny:{id}"));
        let end = format!("model-egress-end:{id}");
        found.push(Reply::no("end", say!("server.end"), end).sure(END_HOSTED));
        return found;
    }
    if id_after("model-egress-end:").is_some() {
        return vec![Reply::no("end", say!("server.end"), action).sure(END_HOSTED)];
    }
    if let Some(id) = id_after("community-presence-always:") {
        let act = |word: &str| format!("community-presence-{word}:{id}");
        return vec![
            Reply::yes("always", say!("server.always_while_home_is_online"), action),
            Reply::yes(
                "open",
                say!("server.only_while_community_is_open"),
                act("open"),
            )
            .look(Look::Plain),
            Reply::no("later", say!("server.later"), act("later")).look(Look::Plain),
            Reply::no("never", say!("server.never"), act("never")),
        ];
    }
    // Every request to use one outside service is the same decision:
    // "<what>-http-approve:<source>" pairs with "<what>-http-deny:<source>".
    if action.contains("-http-approve:") {
        let deny = action.replacen("-http-approve:", "-http-deny:", 1);
        return pair(APPROVE, ("deny", say!("server.reject")), deny);
    }
    Vec::new()
}

/// One passkey for every step that this card shows, and for no other.
fn whole_plan(id: &str, steps: &[Value]) -> Option<Reply> {
    let names: Option<Vec<_>> = steps
        .iter()
        .map(|step| step["request_id"].as_str().filter(|name| !name.is_empty()))
        .collect();
    let names = names.filter(|names| names.len() > 1 && names[0] == id)?;
    let over = json!({ "request_id": id, "steps": names });
    let label = format!(say!("server.approve_all_count_steps"), count = steps.len());
    let all = Reply::yes("approve-all", label, format!("agent-plan-approve-all:{id}"));
    let all = all.passkey(Passkey::Over("agent_plan.approve", over));
    Some(all.binding(steps.to_vec().into()))
}

fn custody_replies(entry: &HomeNotificationEntrySummary, action: &str) -> Vec<Reply> {
    use crate::custody_surface as custody;
    let decline = custody::INBOX_ACTION_DECLINE_REQUEST;
    if declines_only(&entry.kind) {
        // Approving can no longer finish: only declining settles it.
        let named = action.starts_with(&format!("{decline}:"));
        let reply = named.then(|| Reply::no("decline", say!("server.decline"), action));
        return reply.into_iter().collect();
    }
    let approve = custody::INBOX_ACTION_APPROVE_REQUEST;
    let id = action
        .strip_prefix(approve)
        .and_then(|rest| rest.strip_prefix(':'));
    let Some(id) = id else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(request) = custody_request(entry).filter(|_| entry.passkey_approval) {
        let over = Passkey::Over("custody.node_request.approve", request.clone());
        found.push(Reply::yes("approve", say!("server.approve"), action).passkey(over));
    }
    // Approving may already have set this Home up; then it can only be finished.
    if entry.kind != custody::INBOX_KIND_NODE_APPROVING {
        found.push(Reply::no(
            "decline",
            say!("server.decline"),
            format!("{decline}:{id}"),
        ));
    }
    found
}
