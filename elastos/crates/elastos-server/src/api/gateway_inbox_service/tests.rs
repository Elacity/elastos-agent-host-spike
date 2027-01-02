//! Every kind of request, the answers there are to it, and what an app gets.
//! `gateway_tests/inbox_service.rs` tests the operations on a whole Home.

use super::cards::{Card, Standing};
use super::*;

fn entry(kind: &str, action: &str) -> HomeNotificationEntrySummary {
    HomeNotificationEntrySummary {
        id: format!("id:{kind}"),
        source_app: "chat-room".into(),
        kind: kind.into(),
        title: "A title".into(),
        body: "A body.".into(),
        action_ref: (!action.is_empty()).then(|| HomeNotificationActionSummary {
            app: INBOX_CAPSULE_ID.into(),
            action_id: action.into(),
        }),
        severity: "attention".into(),
        created_at: 1_700_000_000,
        ..Default::default()
    }
}

fn read(entry: HomeNotificationEntrySummary) -> Card {
    Card::read(entry, Standing::default())
}

/// `id label` of each answer, with `?` where Home asks and `+` for a yes.
fn answers(card: &Card) -> Vec<String> {
    card.replies
        .iter()
        .map(|reply| {
            let yes = if reply.says == Says::Yes { "+" } else { "-" };
            let asks = if reply.asks() { "?" } else { "" };
            format!("{yes}{} {}{asks}", reply.id, reply.label)
        })
        .collect()
}

fn sent(card: &Card, answer: &str) -> String {
    match &card.reply(answer).unwrap().act {
        Act::Send(action) => action.clone(),
        other => format!("{other:?}"),
    }
}

#[test]
fn inbox_knows_which_questions_already_have_a_place() {
    let make = || entry("browser_internet_request", "browser-internet-allow:one");
    assert!(read(make()).shown()["elsewhere"].is_null());
    let mut request = make();
    request.asked_in = Some("browser");
    assert_eq!(read(request).shown()["elsewhere"], true);
}

/// What today's page offers for each kind of request, in one table: the kind,
/// its action, the answers, what an app can open, and "Dismiss".
#[test]
fn every_kind_of_request_has_its_answers() {
    let custody = "0123456789abcdef0123456789abcdef";
    let approve_custody = format!("custody-approve-request:{custody}");
    let decline_custody = format!("custody-decline-request:{custody}");
    type Row<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a str], bool);
    let rows: &[Row] = &[
        (
            "room_access_request",
            "room-approve-request:r1",
            &["+approve Approve?", "-deny Deny"],
            &["Open Chat"],
            true,
        ),
        (
            "contact_request",
            "contact-accept-request:h1",
            &["-decline Decline", "+accept Add?"],
            &[],
            false,
        ),
        (
            "service_access_request",
            "service-approve-request:s1",
            &["+approve Approve?", "-deny Deny"],
            &["Open Chat"],
            false,
        ),
        (
            "service_access_grant",
            "service-deny-request:s1",
            &["-revoke Revoke access?"],
            &["Open Chat"],
            false,
        ),
        (
            "wallet_approval_request",
            "wallet-approve-request:w1",
            &["-reject Reject"],
            &["Open Chat", "Review in Wallet"],
            false,
        ),
        (
            "wallet_approval_request",
            "wallet-review-request:w1",
            &[],
            &["Review in Wallet"],
            false,
        ),
        (
            "capability_request",
            "capability-approve-request:c1",
            &["-deny Don't allow", "+allow Allow?"],
            &["Open Chat"],
            false,
        ),
        ("capability_request", "", &[], &[], false),
        (
            "external_http_request",
            "wallet-price-http-approve:coingecko",
            &["+approve Approve?", "-deny Reject"],
            &["Open Chat"],
            false,
        ),
        (
            "external_http_request",
            "creator-channels-http-approve:onchain-graphql",
            &["+approve Approve?", "-deny Reject"],
            &["Open Chat"],
            false,
        ),
        (
            "external_http_request",
            "hosted-http-approve:h1",
            &["+approve Approve?", "-deny Reject"],
            &["Open Chat"],
            false,
        ),
        (
            "community_presence_request",
            "community-presence-always:17",
            &[
                "+always Always while Home is online?",
                "+open Only while Community is open?",
                "-later Later",
                "-never Never",
            ],
            &["Open Chat"],
            false,
        ),
        (
            "direct_message",
            "chat-open-direct:conversation-1",
            &[],
            &["Open Chat"],
            true,
        ),
        ("community_message", "", &[], &["Open Chat"], true),
        ("custody_pool_active", "", &[], &["Open Chat"], true),
        ("home_keys", "", &[], &["Open Chat"], true),
        (
            "web_access_notice",
            "",
            &[],
            &["Open Wallet", "Open Marketplace"],
            true,
        ),
        ("carrier_www_refusal", "", &[], &["Open System"], false),
        ("home_update_available", "", &[], &["Open This Home"], true),
        (
            "app_update_available",
            "app-update-load:n1",
            &["+update Update?"],
            &["Open Chat"],
            true,
        ),
        // Home loads it, so there is nothing to press.
        ("app_update_available", "", &[], &["Open Chat"], false),
        ("installed_apps_unreadable", "", &[], &["Open Chat"], false),
        ("agents_unreadable", "", &[], &["Open Chat"], false),
        ("app_messages_unreadable", "", &[], &["Open Chat"], false),
        ("home_config_unreadable", "", &[], &["Open Chat"], false),
        (
            "browser_internet_request",
            "browser-internet-allow:b1",
            &["-deny Don't allow", "+allow Allow?"],
            &[],
            false,
        ),
        (
            "browser_internet_decision",
            "browser-internet-turn-off:t1",
            &["-off Turn off web access?"],
            &[],
            false,
        ),
        (
            "browser_internet_decision",
            "browser-internet-turn-off:shared",
            &[
                "-exit-off Turn off Browser Exit?",
                "+allow Allow local browsing?",
            ],
            &[],
            false,
        ),
        (
            "browser_internet_decision",
            "browser-internet-turn-off:shared-retry",
            &["-exit-off Retry"],
            &[],
            false,
        ),
        (
            "browser_internet_decision",
            "browser-internet-request",
            &["+allow Allow?"],
            &[],
            false,
        ),
        (
            "walletconnect_internet_request",
            "walletconnect-internet-allow:c1",
            &["-deny Don't allow", "+allow Allow?"],
            &[],
            false,
        ),
        (
            "walletconnect_internet_decision",
            "walletconnect-internet-turn-off:c1",
            &["-off Turn off web access?"],
            &[],
            false,
        ),
        (
            "walletconnect_internet_decision",
            "",
            &["+allow Allow?"],
            &[],
            false,
        ),
        (
            "public_metadata_sharing",
            "public-metadata-stop",
            &["-stop Stop sharing?"],
            &[],
            false,
        ),
        (
            "public_metadata_paused",
            "public-metadata-stop",
            &["-stop Stop sharing?"],
            &[],
            false,
        ),
        (
            "public_metadata_unreadable",
            "public-metadata-stop",
            &["-stop Stop sharing?"],
            &[],
            false,
        ),
        (
            "public_metadata_stopping",
            "public-metadata-stop",
            &["-stop Try again"],
            &[],
            false,
        ),
        // Without what the passkey approves there is no yes.
        (
            "public_metadata_consent",
            "public-metadata-enable",
            &[],
            &[],
            false,
        ),
        (
            "custody_node_request",
            &approve_custody,
            &["-decline Decline"],
            &["Open Chat"],
            false,
        ),
        (
            "custody_node_approving",
            &approve_custody,
            &[],
            &["Open Chat"],
            false,
        ),
        (
            "custody_node_incomplete",
            &decline_custody,
            &["-decline Decline"],
            &["Open Chat"],
            false,
        ),
        (
            "custody_node_taken",
            &decline_custody,
            &["-decline Decline"],
            &["Open Chat"],
            false,
        ),
        (
            "app_update_request",
            "app-update-approve:cid",
            &[],
            &[],
            false,
        ),
        (
            "provider_install_request",
            "provider-install-approve:cid",
            &[],
            &["Open Chat"],
            false,
        ),
        (
            "agent_plan",
            "agent-plan-approve-request:p1",
            &[],
            &["Open Chat"],
            false,
        ),
        (
            "inspect_action_request",
            "inspect-approve-request:i1",
            &["+approve Approve?", "-deny Deny"],
            &["Open Chat"],
            false,
        ),
        // A kind that this Home does not know has news to read and to put away.
        (
            "something_new",
            "something-new:1",
            &[],
            &["Open Chat"],
            true,
        ),
    ];
    for (kind, action, expected, opens, dismiss) in rows {
        let card = read(entry(kind, action));
        assert_eq!(answers(&card), *expected, "{kind} {action}");
        let labels: Vec<_> = card.opens.iter().map(|open| open.label.as_str()).collect();
        assert_eq!(labels, *opens, "{kind} {action}");
        assert_eq!(card.dismiss, *dismiss, "{kind} {action}");
        // The first no is what `refuse` gives, when Home does not ask first.
        let no = expected.iter().find(|answer| answer.starts_with('-'));
        let can_refuse = no.is_some_and(|answer| !answer.ends_with('?'));
        assert_eq!(card.shown()["can_refuse"], can_refuse, "{kind} {action}");
    }
}

/// Each answer does what the page's button of the same name does, for the same
/// request and for no other.
#[test]
fn every_answer_goes_to_the_request_that_is_shown() {
    let custody = "0123456789abcdef0123456789abcdef";
    let rows = [
        (
            "room_access_request",
            "room-approve-request:r1",
            "deny",
            "room-deny-request:r1",
        ),
        (
            "contact_request",
            "contact-accept-request:h1",
            "decline",
            "contact-decline-request:h1",
        ),
        (
            "service_access_request",
            "service-approve-request:s1",
            "deny",
            "service-deny-request:s1",
        ),
        (
            "service_access_grant",
            "service-deny-request:s1",
            "revoke",
            "service-deny-request:s1",
        ),
        (
            "wallet_approval_request",
            "wallet-approve-request:w1",
            "reject",
            "wallet-reject-request:w1",
        ),
        (
            "capability_request",
            "capability-approve-request:c1",
            "deny",
            "capability-deny-request:c1",
        ),
        (
            "capability_request",
            "capability-approve-request:agent:c1",
            "deny",
            "capability-deny-request:agent:c1",
        ),
        (
            "external_http_request",
            "marketplace-directory-http-approve:onchain-graphql",
            "deny",
            "marketplace-directory-http-deny:onchain-graphql",
        ),
        (
            "external_http_request",
            "hosted-http-approve:h1",
            "deny",
            "hosted-http-deny:h1",
        ),
        (
            "community_presence_request",
            "community-presence-always:17",
            "open",
            "community-presence-open:17",
        ),
        (
            "community_presence_request",
            "community-presence-always:17",
            "later",
            "community-presence-later:17",
        ),
        (
            "community_presence_request",
            "community-presence-always:17",
            "never",
            "community-presence-never:17",
        ),
        (
            "hosted_route_decision",
            "model-egress-approve:m1",
            "deny",
            "model-egress-deny:m1",
        ),
        (
            "hosted_route_decision",
            "model-egress-approve:m1",
            "end",
            "model-egress-end:m1",
        ),
        (
            "browser_internet_request",
            "browser-internet-allow:b1",
            "deny",
            "browser-internet-deny:b1",
        ),
        (
            "walletconnect_internet_request",
            "walletconnect-internet-allow:c1",
            "deny",
            "walletconnect-internet-deny:c1",
        ),
        (
            "inspect_action_request",
            "inspect-approve-request:i1",
            "deny",
            "inspect-deny-request:i1",
        ),
        (
            "agent_plan",
            "agent-plan-approve-request:p1",
            "deny",
            "agent-plan-deny-request:p1",
        ),
        (
            "provider_install_request",
            "provider-install-approve:cid",
            "deny",
            "provider-install-deny:cid",
        ),
    ];
    for (kind, action, answer, expected) in rows {
        let mut entry = entry(kind, action);
        entry.request_binding = Some(json!({ "request_id": "p1", "cid": "cid" }));
        let card = read(entry);
        assert_eq!(sent(&card, answer), expected, "{kind} {answer}");
        // A yes is the action that the request itself names.
        for reply in card.replies.iter().filter(|reply| reply.says == Says::Yes) {
            if reply.id != "open" {
                assert_eq!(reply.act, Act::Send(action.into()), "{kind} {}", reply.id);
            }
        }
    }
    let decline = read(entry(
        "custody_node_request",
        &format!("custody-approve-request:{custody}"),
    ));
    assert_eq!(
        sent(&decline, "decline"),
        format!("custody-decline-request:{custody}")
    );
    // What ended is asked for again, and the answer goes to the new request.
    let again = read(entry(
        "browser_internet_decision",
        "browser-internet-request",
    ));
    assert_eq!(again.reply("allow").unwrap().act, Act::AskBrowserAgain);
    let again = read(entry("walletconnect_internet_decision", ""));
    assert_eq!(
        again.reply("allow").unwrap().act,
        Act::AskWalletConnectAgain
    );
}

/// An app can say no to a request. What the person allowed before stays until
/// they take it back in Home's own question.
#[test]
fn what_stands_already_ends_only_after_homes_question() {
    for (kind, action, answer) in [
        ("service_access_grant", "service-deny-request:s1", "revoke"),
        ("hosted_route_history", "model-egress-end:m1", "end"),
        ("hosted_route_decision", "model-egress-approve:m1", "end"),
        ("public_metadata_sharing", "public-metadata-stop", "stop"),
        (
            "browser_internet_decision",
            "browser-internet-turn-off:shared",
            "exit-off",
        ),
    ] {
        let card = read(entry(kind, action));
        let reply = card.reply(answer).unwrap();
        assert!(reply.asks() && reply.sure.is_some(), "{kind} {answer}");
        let waits = kind == "hosted_route_decision";
        assert_eq!(card.shown()["can_refuse"], waits, "{kind}");
    }
}

/// Home does not always know when something was decided. The page takes a time
/// only when there is one.
#[test]
fn a_time_that_home_does_not_know_is_left_out() {
    let decided = |at: u64| {
        let action = "browser-internet-turn-off:shared";
        let mut exit = entry("browser_internet_decision", action);
        exit.created_at = at;
        read(exit).shown()
    };
    assert_eq!(decided(1_700_000_000)["on"], 1_700_000_000_000u64);
    assert_eq!(decided(0).get("on"), None);
    let id = "0123456789abcdef0123456789abcdef";
    let mut custody = entry(
        "custody_node_request",
        &format!("custody-approve-request:{id}"),
    );
    custody.step_up_request = Some(json!({ "request_id": id, "expires_at": 0 }));
    let facts = read(custody).shown()["facts"].take();
    let expires = json!({ "label": "Expires", "value": "Unavailable" });
    assert!(facts.as_array().unwrap().contains(&expires), "{facts}");
}

#[test]
fn the_operations_are_those_of_the_contract() {
    use elastos_compute::providers::screen::words::{operations, Kind as Contract, Service};
    let contract = operations(Service::Inbox).iter().map(|(name, kind)| {
        let kind = match kind {
            Contract::Read => Kind::Read,
            Contract::Change => Kind::Change,
            Contract::HomeAsks => Kind::Asks,
        };
        (*name, kind)
    });
    assert_eq!(KINDS, contract.collect::<Vec<_>>());
}

/// The answers to requests that carry what the passkey approves.
#[test]
fn a_yes_has_the_passkey_step_over_the_request_of_home() {
    let id = "0123456789abcdef0123456789abcdef";
    let custody = json!({
        "request_id": id, "request_sha256": "aa", "owner_name": "Mona", "owner_home": "did:key:z6Mk",
        "term_days": 90, "run_by": "Mona Ltd", "location": "Bangkok", "expires_at": 1_800_000_000u64,
    });
    let install = json!({ "bundle_cid": "cid", "scheme": "photos" });
    let plan =
        json!({ "schema": "elastos.esp.request-binding/v1", "request_id": "p1", "sha256": "bb" });
    let mut requests = Vec::new();
    for kind in [
        "custody_node_request",
        "custody_node_resumable",
        "custody_node_approving",
    ] {
        let mut entry = entry(kind, &format!("custody-approve-request:{id}"));
        entry.passkey_approval = true;
        entry.step_up_request = Some(custody.clone());
        requests.push((entry, "custody.node_request.approve", custody.clone()));
    }
    let mut metadata = entry("public_metadata_consent", "public-metadata-enable");
    metadata.passkey_approval = true;
    metadata.step_up_request = Some(json!({ "wording_version": 1 }));
    requests.push((
        metadata,
        "creator.public_ipfs.enable",
        json!({ "wording_version": 1 }),
    ));
    let mut provider = entry("provider_install_request", "provider-install-approve:cid");
    provider.request_binding = Some(install.clone());
    requests.push((provider, "provider.install.approve", install));
    let mut agent = entry("agent_plan", "agent-plan-approve-request:p1");
    agent.request_binding = Some(plan);
    requests.push((agent, "agent_plan.approve", json!({ "request_id": "p1" })));
    let inspect = entry("inspect_action_request", "inspect-approve-request:i1");
    requests.push((inspect, "inspect.approve", json!({ "request_id": "i1" })));
    for (entry, operation, request) in requests {
        let card = read(entry);
        let yes: Vec<_> = card
            .replies
            .iter()
            .filter(|reply| reply.says == Says::Yes)
            .collect();
        assert_eq!(yes.len(), 1, "{}", card.kind);
        assert_eq!(
            yes[0].passkey,
            Some(Passkey::Over(operation, request)),
            "{}",
            card.kind
        );
    }
}

/// An approval that began can only be finished, and one that cannot finish can
/// only be declined.
#[test]
fn a_custody_request_shows_its_fields_and_what_can_still_be_done() {
    let id = "0123456789abcdef0123456789abcdef";
    let request = json!({
        "request_id": id, "owner_name": "Mona", "owner_home": "home-of-mona", "term_days": 90,
        "run_by": "Mona Ltd", "location": "Bangkok", "expires_at": 1_800_000_000u64,
    });
    let of = |kind: &str, verb: &str| {
        let mut entry = entry(kind, &format!("custody-{verb}-request:{id}"));
        entry.title = "Mona asks this Home to hold custody".into();
        entry.passkey_approval = verb == "approve";
        entry.step_up_request = Some(request.clone());
        read(entry)
    };
    let waiting = of("custody_node_request", "approve");
    assert_eq!(answers(&waiting), ["+approve Approve?", "-decline Decline"]);
    assert_eq!(waiting.body, "90 days, run by Mona Ltd in Bangkok");
    assert_eq!(waiting.outside, ["Mona", "Mona Ltd", "Bangkok"]);
    let labels: Vec<_> = waiting
        .facts
        .iter()
        .map(|fact| fact.label.as_str())
        .collect();
    let all = [
        "",
        "Owner",
        "Term",
        "Run by",
        "Location",
        "Expires",
        "Owner's Home",
    ];
    assert_eq!(labels, all);
    let duties = crate::custody_surface::NODE_REQUEST_DUTIES;
    assert_eq!(waiting.facts[0].value, duties);
    assert_eq!(waiting.facts[5].at, Some(1_800_000_000_000));
    assert!(waiting.facts[6].more);

    let resumable = of("custody_node_resumable", "approve");
    assert_eq!(
        answers(&resumable),
        ["+approve Approve?", "-decline Decline"]
    );
    let finishing = of("custody_node_approving", "approve");
    assert_eq!(answers(&finishing), ["+approve Approve?"]);
    for card in [&resumable, &finishing] {
        assert_eq!(card.facts[0].value, duties, "{}", card.kind);
        assert!(
            card.facts.iter().all(|fact| fact.at.is_none()),
            "{}",
            card.kind
        );
    }
    for (kind, reason) in [
        (
            "custody_node_incomplete",
            "This Home's custody setup did not finish and needs repair. Decline this request.",
        ),
        (
            "custody_node_taken",
            "This Home already serves another owner. Decline this request.",
        ),
    ] {
        let ended = of(kind, "decline");
        assert_eq!(answers(&ended), ["-decline Decline"], "{kind}");
        assert_eq!(ended.facts[0].value, reason, "{kind}");
        assert!(ended.facts[0].label.is_empty() && !ended.facts[0].more);
        assert_eq!(ended.facts[1].label, "Owner", "{kind}");
        for fact in &ended.facts {
            assert!(fact.at.is_none(), "{kind}");
            assert!(!fact.value.contains(duties), "{kind}");
        }
    }

    // The action names another request than the one that is shown.
    let mut other = entry("custody_node_request", "custody-approve-request:ffff");
    other.passkey_approval = true;
    other.step_up_request = Some(request.clone());
    let other = read(other);
    assert_eq!(other.title, "Custody request");
    assert_eq!(answers(&other), ["-decline Decline"]);
}

#[test]
fn an_update_is_answered_only_for_the_version_that_is_shown() {
    let of = |cid: &str| {
        let mut entry = entry("app_update_request", "app-update-approve:cid-2");
        entry.title = "Update Photos to Go to 2.0".into();
        entry.body =
            "Publisher: did:key:z6Mk\nBundle: cid-2\nRequested permissions\nNo new ones".into();
        entry.request_binding = Some(json!({ "cid": cid, "version": "2.0" }));
        read(entry)
    };
    let update = of("cid-2");
    assert_eq!(answers(&update), ["+approve Approve?", "-deny Deny"]);
    assert_eq!(sent(&update, "deny"), "app-update-deny:cid-2");
    assert_eq!(
        update.outside,
        ["Photos to Go"],
        "Home's own words come last"
    );
    let facts: Vec<_> = update
        .facts
        .iter()
        .map(|fact| fact.label.as_str())
        .collect();
    assert_eq!(facts, ["Publisher", "Bundle", "", ""]);
    let other = of("cid-3");
    assert!(other.replies.is_empty());
    assert_eq!(
        other.facts.last().unwrap().value,
        "The update details do not match the request. Refresh Inbox."
    );
}

/// A person who signed in with a wallet gives a yes with the account's
/// passkey, and the no to an app's update as well.
#[test]
fn a_wallet_sign_in_adds_the_accounts_passkey_to_every_yes() {
    let wallet = Standing {
        wallet_session: true,
        ..Standing::default()
    };
    let over = |action: &str| {
        Some(Passkey::Over(
            "inbox.approve",
            json!({ "action_id": action }),
        ))
    };
    for (kind, action) in [
        ("contact_request", "contact-accept-request:h1"),
        ("room_access_request", "room-approve-request:r1"),
        ("capability_request", "capability-approve-request:c1"),
        ("service_access_request", "service-approve-request:s1"),
        (
            "external_http_request",
            "wallet-price-http-approve:coingecko",
        ),
        (
            "external_http_request",
            "creator-channels-http-approve:onchain-graphql",
        ),
        (
            "external_http_request",
            "marketplace-directory-http-approve:onchain-graphql",
        ),
        ("external_http_request", "hosted-http-approve:h1"),
        ("hosted_route_decision", "model-egress-approve:m1"),
    ] {
        let card = Card::read(entry(kind, action), wallet);
        for reply in &card.replies {
            let expected = if reply.says == Says::Yes {
                over(action)
            } else {
                None
            };
            assert_eq!(reply.passkey, expected, "{action} {}", reply.id);
        }
        let card = Card::read(entry(kind, action), Standing::default());
        assert!(
            card.replies.iter().all(|reply| reply.passkey.is_none()),
            "{action}"
        );
    }
    let mut update = entry("app_update_request", "app-update-approve:cid");
    update.request_binding = Some(json!({ "cid": "cid" }));
    let update = Card::read(update, wallet);
    assert_eq!(
        update.reply("deny").unwrap().passkey,
        over("app-update-deny:cid")
    );
    assert!(update.reply("deny").unwrap().asks());
    let community = entry("community_presence_request", "community-presence-always:9");
    let community = Card::read(community, wallet);
    assert_eq!(
        community.reply("open").unwrap().passkey,
        over("community-presence-open:9")
    );
    assert_eq!(community.reply("never").unwrap().passkey, None);
}

#[test]
fn finishing_a_stop_needs_no_second_passkey() {
    let stopping = Standing {
        browser_is_stopping: true,
        walletconnect_is_stopping: true,
        ..Standing::default()
    };
    let rows = [
        (
            "browser_internet_decision",
            "browser-internet-turn-off:t1",
            "Turn off web access",
        ),
        (
            "walletconnect_internet_decision",
            "walletconnect-internet-turn-off:c1",
            "Finish disconnecting",
        ),
    ];
    for (kind, action, label) in rows {
        let first = read(entry(kind, action));
        assert!(first.reply("off").unwrap().passkey.is_some(), "{kind}");
        let again = Card::read(entry(kind, action), stopping);
        let off = again.reply("off").unwrap();
        assert_eq!((off.passkey.clone(), &*off.label), (None, label));
        assert!(off.sure.is_some() && off.asks());
    }
}

/// A browser request beside an exit that contacts use has three answers.
#[test]
fn a_shared_exit_can_be_turned_off_beside_a_request() {
    let mut both = entry("browser_internet_request", "browser-internet-allow:b1");
    both.secondary_action_ref = Some(HomeNotificationActionSummary {
        app: INBOX_CAPSULE_ID.into(),
        action_id: "browser-internet-turn-off:shared".into(),
    });
    let both = read(both);
    let all = [
        "-deny Don't allow",
        "+allow Allow?",
        "-exit-off Turn off Browser Exit?",
    ];
    assert_eq!(answers(&both), all);
    assert_eq!(sent(&both, "deny"), "browser-internet-deny:b1");
}

/// Names from outside are marked as such, whatever they hold.
#[test]
fn a_name_that_holds_homes_words_does_not_end_early() {
    let of = |kind: &str, title: &str, body: &str| {
        let mut entry = entry(kind, "");
        (entry.title, entry.body) = (title.into(), body.into());
        read(entry).outside
    };
    let tricky = "Eve wants to add you wants to add you";
    assert_eq!(of("contact_request", tricky, "x"), ["Eve wants to add you"]);
    let room = "Bob wants to join Chat";
    assert_eq!(
        of(
            "room_access_request",
            room,
            "Bob on Phone wants to join Room."
        ),
        ["Bob"]
    );
    let engine = "Ann requests your Browser Engine";
    assert_eq!(of("service_access_request", engine, "x"), ["Ann"]);
    assert_eq!(
        of("service_access_grant", "Ann may use your model", "x"),
        ["Ann"]
    );
    assert_eq!(
        of("provider_install_request", "Install photos", "x"),
        ["photos"]
    );
    let wallet = "Shop requests wallet approval for a purchase.";
    assert_eq!(
        of("wallet_approval_request", "Send transaction", wallet),
        ["Shop"]
    );
    let file = "\"Notes\" asks to read \"localhost://Users/a/b\".";
    let both = ["\"Notes\"", "\"localhost://Users/a/b\""];
    assert_eq!(of("capability_request", "Read access request", file), both);
    // Home's own sentences behind it are not from the app.
    let lasts = "This lasts until you take it back in System under Security, the app ends, Home locks or you sign out everywhere. Closing its window does not end it.";
    let taken = "This right was taken back, so the app cannot do this now.";
    let went_on = "The app did not wait. It gets your answer when it asks again.";
    for more in [
        format!("{file} {lasts}"),
        format!("{file} {taken}"),
        format!("{file} {taken} {lasts}"),
        format!("{file} {taken} {lasts} {went_on}"),
    ] {
        assert_eq!(of("capability_request", "Read access request", &more), both);
    }
    for word in [
        "delete",
        "message",
        "run",
        "administer",
        "buy through",
        "use (sing)",
    ] {
        let body = format!("\"Notes\" asks to {word} \"localhost://Users/a/b\".");
        assert_eq!(of("capability_request", "Request", &body), both, "{word}");
    }
    let raw = "A capsule requests read access to localhost://x.";
    assert_eq!(
        of("capability_request", "Read access request", raw),
        ["localhost://x"]
    );
    assert!(of("contact_request", " wants to add you", "x").is_empty());
    // Home's own words around a name stay Home's, so a page can say them again.
    let own = "\"Notes\" (publisher key ab12) asks to read \"a.txt\" in its own folder.";
    assert_eq!(
        of("capability_request", "Request", own),
        ["\"Notes\"", "\"a.txt\""]
    );
    let folder = "\"Notes\" asks to write its own folder.";
    assert_eq!(of("capability_request", "Request", folder), ["\"Notes\""]);
    let service = "Use the service \"weather\" 1.2";
    assert_eq!(
        of("provider_install_request", service, "x"),
        ["\"weather\""]
    );
}

/// The app asks again while the person reads its question, so whether it waits
/// comes and goes. Their yes still counts. What the question asks for does not
/// change like that.
#[test]
fn a_card_stays_the_same_while_its_app_goes_on() {
    let card = |body: &str| {
        let mut entry = entry("capability_request", "capability-approve-request:c1");
        entry.body = body.into();
        read(entry)
    };
    let asks = "\"Notes\" asks to read \"localhost://Users/a/b\".";
    let went_on = "The app did not wait. It gets your answer when it asks again.";
    let later = card(&format!("{asks} {went_on}"));
    assert_eq!(card(asks).mark, later.mark);
    assert_eq!(later.shown()["body"], format!("{asks} {went_on}"));
    let more = asks.replace("a/b", "a/*");
    assert_ne!(card(&more).mark, later.mark);
}

#[test]
fn a_site_is_shown_only_when_it_is_one_plain_address() {
    let of = |origin: &str, app: &str| {
        let mut entry = entry("wallet_approval_request", "wallet-review-request:w1");
        entry.source_app = app.into();
        entry.requesting_origin = Some(origin.into());
        read(entry).site
    };
    assert_eq!(
        of("https://shop.example", "browser").as_deref(),
        Some("https://shop.example")
    );
    for origin in [
        "https://a.example/pay",
        "https://u@a.example",
        "ftp://a.example",
        "https://",
        "https://a b",
    ] {
        assert_eq!(of(origin, "browser"), None, "{origin}");
    }
    assert_eq!(of("https://shop.example", "wallet"), None);
}

#[test]
fn community_notice_opens_the_shared_chat() {
    let card = read(entry("community_message", "chat-open-community"));
    assert_eq!(card.opens.len(), 1);
    assert_eq!(card.opens[0].app, "chat-room");
    assert_eq!(
        card.opens[0].start,
        json!({ "conversation_id": "community" })
    );
}

#[test]
fn a_message_opens_its_own_conversation_and_a_wallet_request_opens_wallet_there() {
    let message = read(entry("direct_message", "chat-open-direct:c-7"));
    assert_eq!(message.opens[0].start, json!({ "conversation_id": "c-7" }));
    let wallet = read(entry(
        "wallet_approval_request",
        "wallet-approve-request:w-7",
    ));
    let review = wallet.opens.last().unwrap();
    assert_eq!(
        (review.app.as_str(), &review.start),
        ("wallet", &json!({ "wallet_request": "w-7" }))
    );
    let low = read(entry("home_storage_low", ""));
    assert_eq!(low.opens[0].start, json!({"settings": "storage"}));
    assert!(!low.dismiss);
    let update = read(entry("home_update_available", ""));
    assert_eq!(
        update.opens[0].start,
        json!({ "settings": "about", "focus": "update" })
    );
    let mut own = entry("something_new", "");
    own.source_app = INBOX_CAPSULE_ID.into();
    assert!(read(own).opens.is_empty(), "Inbox does not open itself");
}

/// An app gets words and names. The actions of Home and what a passkey
/// approves stay in Home.
#[test]
fn an_app_gets_no_action_and_nothing_of_the_passkey() {
    let mut entry = entry("contact_request", "contact-accept-request:secret-hash");
    entry.title = "Ann wants to add you".into();
    entry.step_up_request = Some(json!({ "secret": 1 }));
    entry.request_binding = Some(json!({ "secret": 2 }));
    let shown = read(entry).shown();
    let text = shown.to_string();
    for hidden in ["secret", "contact-accept-request", "passkey"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    assert_eq!(shown["at"], 1_700_000_000_000u64);
    assert_eq!(shown["waits"], true);
    let accept =
        json!({"id": "accept", "label": "Add Ann", "says": "yes", "asks": true, "look": "primary"});
    assert_eq!(shown["answers"][1], accept);
}

/// One very long request takes no more room than an answer of Home has, and an
/// app hears that there is more of it.
#[test]
fn a_very_long_request_is_told_in_part() {
    const MOST: usize = 64 * 1024;
    let mut long = entry("agent_plan", "agent-plan-approve-request:p1");
    long.title = format!("Agent plan for {}", "é".repeat(MOST));
    long.body = (0..20_000)
        .map(|at| format!("Step {at}: \"read\" \u{1}\n"))
        .collect();
    let long = read(long);
    let (whole, part) = (long.shown(), long.shown_within(MOST));
    assert!(part.to_string().len() <= MOST);
    assert_eq!(part["cut"], true);
    for name in ["title", "body"] {
        let start = part[name].as_str().unwrap();
        assert!(start.len() > 1_000 && whole[name].as_str().unwrap().starts_with(start));
    }
    let (all, facts) = (&whole["facts"], part["facts"].as_array().unwrap());
    assert!(facts.len() > 100 && all.as_array().unwrap().starts_with(facts));
    for name in ["id", "answers", "mark", "at", "severity", "outside"] {
        assert_eq!(part.get(name), whole.get(name), "{name}");
    }
    // Any other request is told whole.
    let short = read(entry("agent_plan", "agent-plan-approve-request:p1"));
    assert_eq!(short.shown_within(MOST), short.shown());
    assert_eq!(short.shown().get("cut"), None);
}

/// "Add Nora" and "Decline". A name that is long, or that would
/// turn round the words beside it, stays out of the button.
#[test]
fn a_contact_request_names_the_person_in_its_yes() {
    let of = |title: &str| {
        let mut request = entry("contact_request", "contact-accept-request:h1");
        request.title = title.into();
        let card = read(request);
        assert_eq!(sent(&card, "accept"), "contact-accept-request:h1");
        card.reply("accept").unwrap().label.to_string()
    };
    assert_eq!(of("Nora Lind (@nora) wants to add you"), "Add Nora");
    assert_eq!(of("Eve wants to add you wants to add you"), "Add Eve");
    assert_eq!(of("\u{202E}aroN\u{2066} wants to add you"), "Add aroN");
    let long = "x".repeat(21);
    assert_eq!(of(&format!("{long} wants to add you")), "Add");
    assert_eq!(of("Something else"), "Add");
}

/// Where the owner chose that answers to apps last, the person can say yes for
/// good or for one use, and both weigh the same.
#[test]
fn a_right_to_a_folder_can_be_given_for_good_or_once() {
    let offered = |rows: &[(&str, &str)]| {
        let mut request = entry("capability_request", "capability-approve-request:c1");
        request.answers = rows
            .iter()
            .map(|(action, label)| HomeNotificationAnswerSummary {
                action_id: (*action).into(),
                label: (*label).into(),
            })
            .collect();
        request
    };
    let all = [
        ("capability-always-request:c1", "Always, for this folder"),
        ("capability-once-request:c1", "Only this time"),
        ("capability-deny-request:c1", "No"),
    ];
    let card = read(offered(&all));
    assert_eq!(
        answers(&card),
        [
            "+always Always, for this folder?",
            "+once Only this time?",
            "-deny No"
        ]
    );
    for ((action, _), id) in all.iter().zip(["always", "once", "deny"]) {
        assert_eq!(sent(&card, id), *action);
    }
    let looks: Vec<_> = card.replies.iter().map(|reply| reply.look).collect();
    assert_eq!(looks, [Look::Plain, Look::Plain, Look::Danger]);
    let wallet = Standing {
        wallet_session: true,
        ..Standing::default()
    };
    let wallet = Card::read(offered(&all), wallet);
    for reply in &wallet.replies {
        assert_eq!(reply.passkey.is_some(), reply.says == Says::Yes);
    }
    // An answer that this Home does not know: the card has its two buttons.
    let odd = read(offered(&[
        all[0],
        ("capability-forever-request:c1", "Forever"),
    ]));
    assert_eq!(answers(&odd), ["-deny Don't allow", "+allow Allow?"]);
}

/// One passkey for all steps of an agent's plan, over exactly the steps that
/// the card shows, or for the next one alone.
#[test]
fn a_plan_of_several_steps_is_approved_as_a_whole_or_step_by_step() {
    let step = |id: &str| json!({ "schema": "elastos.esp.request-binding/v1", "request_id": id, "sha256": "bb" });
    let plan = |steps: Vec<Value>| {
        let mut plan = entry("agent_plan", "agent-plan-approve-request:p1");
        plan.body = "Step 1 of 2\nRead the file notes.txt\nStep 1: {\"op\":\"read\"}\nBinding sha256: bb\nStep 2 of 2\nStep 2: {\"op\":\"write\"}".into();
        plan.request_binding = Some(step("p1"));
        plan.step_bindings = steps;
        read(plan)
    };
    let both = plan(vec![step("p1"), step("p2")]);
    assert_eq!(
        answers(&both),
        [
            "+approve-all Approve all 2 steps?",
            "+approve Approve only the next step?",
            "-deny Deny"
        ]
    );
    let all = both.reply("approve-all").unwrap();
    assert_eq!(all.act, Act::Send("agent-plan-approve-all:p1".into()));
    assert_eq!(all.binding, Some(json!([step("p1"), step("p2")])));
    let over = json!({ "request_id": "p1", "steps": ["p1", "p2"] });
    assert_eq!(all.passkey, Some(Passkey::Over("agent_plan.approve", over)));
    let one = both.reply("approve").unwrap();
    assert_eq!(one.binding, Some(step("p1")));
    assert_eq!((all.look, one.look), (Look::Primary, Look::Plain));
    // The plain words stand in front, and the exact steps under "Details".
    let shown: Vec<_> = both
        .facts
        .iter()
        .map(|fact| (fact.label.as_str(), fact.more))
        .collect();
    let expected = [
        ("", false),
        ("", false),
        ("Step 1", true),
        ("Binding sha256", true),
        ("", false),
        ("Step 2", true),
    ];
    assert_eq!(shown, expected);
    // Another second step is another plan, and the first one is of this card.
    assert_ne!(both.mark, plan(vec![step("p1"), step("p3")]).mark);
    for steps in [
        vec![],
        vec![step("p1")],
        vec![step("p2"), step("p1")],
        vec![step("p1"), json!({})],
    ] {
        assert_eq!(answers(&plan(steps)), ["+approve Approve?", "-deny Deny"]);
    }
    // Without plain words the exact steps are all there is, and they are shown.
    let mut bare = entry("agent_plan", "agent-plan-approve-request:p1");
    bare.body = "Step 1: {}\nBinding sha256: bb".into();
    assert!(read(bare).facts.iter().all(|fact| !fact.more));
}

/// The person reads under which name Community would see them.
#[test]
fn a_question_about_community_names_the_name_that_others_see() {
    let mut request = entry("community_presence_request", "community-presence-always:17");
    request.request_binding = Some(json!({ "name": "Nora" }));
    let card = read(request);
    let facts: Vec<_> = card
        .facts
        .iter()
        .map(|fact| (fact.label.as_str(), fact.value.as_str()))
        .collect();
    assert_eq!(facts, [("", "A body."), ("Your name", "Nora")]);
    let nameless = read(entry(
        "community_presence_request",
        "community-presence-always:17",
    ));
    assert!(nameless.facts.is_empty(), "the body stands there then");
}

#[test]
fn what_the_person_decided_already_is_marked_as_settled() {
    let settled = |kind: &str, severity: &str| {
        let mut entry = entry(kind, "");
        entry.severity = severity.into();
        read(entry).shown()["settled"] == true
    };
    for kind in [
        "browser_internet_decision",
        "walletconnect_internet_decision",
        "service_access_grant",
        "hosted_route_history",
    ] {
        assert!(
            settled(kind, "info") && !settled(kind, "attention"),
            "{kind}"
        );
    }
    assert!(!settled("direct_message", "info"));
}

/// The mark names the content and the answers, and not whether it was read.
#[test]
fn a_mark_changes_with_what_is_asked() {
    let base = || entry("contact_request", "contact-accept-request:h1");
    let mark = read(base()).mark;
    assert_eq!(
        read(HomeNotificationEntrySummary {
            read: true,
            ..base()
        })
        .mark,
        mark
    );
    let changed = [
        HomeNotificationEntrySummary {
            title: "Another".into(),
            ..base()
        },
        HomeNotificationEntrySummary {
            body: "Another".into(),
            ..base()
        },
        HomeNotificationEntrySummary {
            created_at: 1,
            ..base()
        },
        entry("contact_request", "contact-accept-request:h2"),
    ];
    for changed in changed {
        assert_ne!(read(changed).mark, mark);
    }
}

/// Home's words to a person do not name its inside. A name from outside may
/// hold any word.
#[test]
fn the_words_of_the_answers_are_plain() {
    for kind in [
        "browser_internet_request",
        "browser_internet_decision",
        "walletconnect_internet_request",
        "walletconnect_internet_decision",
    ] {
        for action in [
            "",
            "browser-internet-allow:1",
            "browser-internet-turn-off:1",
            "browser-internet-turn-off:shared",
            "browser-internet-request",
            "walletconnect-internet-allow:1",
            "walletconnect-internet-turn-off:1",
        ] {
            let mut entry = entry(kind, action);
            entry.title = match kind {
                "browser_internet_decision" => "Browser access".into(),
                _ => "WalletConnect web access".into(),
            };
            entry.body = "WalletConnect can use the web for wallet connections and sign-in.".into();
            let card = read(entry);
            let mut said: Vec<String> = card
                .replies
                .iter()
                .map(|reply| format!("{} {}", reply.label, reply.sure.unwrap_or_default()))
                .collect();
            said.push(card.title.clone());
            if kind == "walletconnect_internet_decision" {
                said.push(card.body.clone());
            }
            for text in said {
                let text = text.to_lowercase();
                assert!(
                    !["internet", "network", "carrier"]
                        .iter()
                        .any(|word| text.contains(word)),
                    "{text}"
                );
            }
        }
    }
}
