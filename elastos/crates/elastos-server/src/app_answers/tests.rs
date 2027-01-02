use std::sync::Arc;

use serde_json::{json, Value};

use elastos_runtime::capability::{Action, CapabilityToken, ResourceId, TokenConstraints};

use super::*;
use crate::app_install::{list_app_for_test, InstalledAppRecord};
use crate::resource_bridge::{
    handle_component_resource_request, tests::plan_wait_bridge_for_test, ActivationStopFlag,
    BridgeContext,
};

const NOW: u64 = 1_800_000_000;
const RUN: &str = "run-1";

/// A Home with one person and one installed app, whose answers last.
struct Fixture {
    root: tempfile::TempDir,
    person: String,
    folder: String,
    publisher: String,
}

fn asks(list: &[(&str, &[&str])]) -> Vec<ManifestAsk> {
    let asks = list
        .iter()
        .map(|(resource, actions)| json!({"resource": resource, "actions": actions}));
    serde_json::from_value(Value::Array(asks.collect())).unwrap()
}

impl Fixture {
    fn new(lasts: Lasts) -> Self {
        let root = tempfile::tempdir().unwrap();
        let person = "person:local:owner".to_owned();
        crate::auth::store_test_human_principal(root.path(), &person);
        let folder = crate::principal_did::folder_of(Some(root.path()), &person).unwrap();
        let key = crate::bundle_admission::tests::key(139);
        let home = Self {
            root,
            person,
            folder,
            publisher: crate::crypto::encode_signing_key_did(&key),
        };
        home.install(
            "recipes",
            asks(&[("localhost://Users/self/*", &["read", "write"])]),
        );
        set_lasts(home.dir(), lasts, NOW).unwrap();
        home
    }

    fn dir(&self) -> &Path {
        self.root.path()
    }

    fn install(&self, name: &str, approved_asks: Vec<ManifestAsk>) {
        let app = InstalledAppRecord {
            publisher_did: self.publisher.clone(),
            app_name: name.into(),
            active_cid: "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q".into(),
            active_version: "0.1.0".into(),
            wit_interfaces: None,
            access: None,
            approved_asks,
            previous_cid: None,
            pending_update: None,
            declined_cid: None,
            publisher_ticket: None,
            install_number: 0,
            updated_at: 1,
        };
        list_app_for_test(self.dir(), app).unwrap();
    }

    fn place(&self, rest: &str) -> String {
        format!("localhost://Users/{}/{rest}", self.folder)
    }

    fn ask<'a>(&'a self, resource: &'a str, action: &'a str) -> Ask<'a> {
        Ask {
            dir: self.dir(),
            person: &self.person,
            publisher_did: &self.publisher,
            app_name: "recipes",
            resource,
            action,
        }
    }

    fn said(&self, rest: &str, action: &str, now: u64) -> &'static str {
        match said(&self.ask(&self.place(rest), action), now) {
            Said::ItsOwn => "its own",
            Said::Yes(_) => "yes",
            Said::No => "no",
            Said::Nothing => "ask",
        }
    }

    fn keep(&self, rest: &str, action: &str, allowed: bool) {
        keep(&self.ask(&self.place(rest), action), allowed, NOW).unwrap();
    }

    fn only(&self) -> Kept {
        let mut kept = kept(self.dir(), &self.person, NOW).unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        kept.remove(0)
    }

    fn running(&self) -> BridgeContext {
        self.running_as(RUN)
    }

    fn running_as(&self, run: &str) -> BridgeContext {
        let mut ctx = plan_wait_bridge_for_test(self.dir(), &self.person, run, run);
        ctx.manifest_capabilities = vec![elastos_common::AuthorityBound {
            resource: "localhost://Users/self/*".into(),
            actions: None,
        }];
        ctx.stop = Some(Arc::new(ActivationStopFlag {
            bundle_app: Some(AppData::new(&self.publisher, "recipes")),
            ..Default::default()
        }));
        ctx
    }
}

#[test]
fn todays_form_keeps_no_answer() {
    let home = Fixture::new(Lasts::AppRun);
    let cooking = home.place("Cooking/*");
    let ask = home.ask(&cooking, "write");
    assert!(!can_keep(&ask));
    let refused = keep(&ask, true, NOW).unwrap_err().to_string();
    assert_eq!(refused, CANNOT_KEEP);
    assert_eq!(home.said("Cooking/*", "write", NOW), "ask");
    let own = AppData::new(&home.publisher, "recipes")
        .own_address(&home.place(".AppData/recipes/list.json"))
        .unwrap();
    assert_eq!(said(&home.ask(&own, "write"), NOW), Said::Nothing);
    // A Home that never chose has today's form.
    let new = tempfile::tempdir().unwrap();
    assert_eq!(lasts(new.path()), Lasts::AppRun);
}

#[test]
fn a_yes_is_as_small_as_it_was_asked() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    home.keep("Cooking/*", "write", true);
    for (place, action, answer) in [
        ("Cooking/*", "write", "yes"),
        ("Cooking/Cakes/lemon.md", "write", "yes"),
        ("Cooking/*", "read", "ask"),
        ("Cooking/*", "delete", "ask"),
        ("Cooking", "write", "ask"),
        ("Cooking2/*", "write", "ask"),
        ("Documents/*", "write", "ask"),
        ("*", "write", "ask"),
        ("Cooking/../Documents/a", "write", "ask"),
        ("Cooking/.hidden/a", "write", "ask"),
    ] {
        assert_eq!(home.said(place, action, NOW), answer, "{place} {action}");
    }
    let cooking = home.place("Cooking/*");
    let mut other = home.ask(&cooking, "write");
    other.app_name = "notes";
    assert_eq!(said(&other, NOW), Said::Nothing, "another app");
    let mut other = home.ask(&cooking, "write");
    other.publisher_did = "did:key:z6MkOther";
    assert_eq!(said(&other, NOW), Said::Nothing, "another maker");
    let mut other = home.ask(&cooking, "write");
    other.person = "person:local:somebody";
    assert_eq!(said(&other, NOW), Said::Nothing, "another person");
    // Their folder has another name, so the address alone tells them apart.
    // The answer names its person all the same.
    assert!(home.ask(&cooking, "write").is_about(&home.only()));
    assert!(!other.is_about(&home.only()));
    assert!(kept(home.dir(), "person:local:somebody", NOW)
        .unwrap()
        .is_empty());
}

/// All files, hidden folders, other rights and other people's folders are
/// answered for one run only.
#[test]
fn only_one_place_of_the_person_can_be_kept() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    for resource in [
        home.place("*"),
        home.place(".Trash/*"),
        home.place("Cooking/.x/*"),
        home.place("Cooking*"),
        "localhost://object/*".into(),
        "localhost://Users/fedcba9876543210/Cooking/*".into(),
        crate::principal_did::MESSAGING_SEND.into(),
    ] {
        let ask = home.ask(&resource, "read");
        assert!(!can_keep(&ask), "{resource}");
        assert!(keep(&ask, true, NOW).is_err(), "{resource}");
    }
    let cooking = home.place("Cooking/*");
    assert!(!can_keep(&home.ask(&cooking, "delete")));
    let mut stranger = home.ask(&cooking, "read");
    stranger.app_name = "not-installed";
    assert!(!can_keep(&stranger));
}

#[test]
fn each_end_of_a_yes_ends_it() {
    let ended = |name: &str, end: &dyn Fn(&Fixture)| {
        let home = Fixture::new(Lasts::UntilTakenBack);
        home.keep("Cooking/*", "write", true);
        assert_eq!(home.said("Cooking/*", "write", NOW), "yes");
        end(&home);
        assert_eq!(home.said("Cooking/*", "write", NOW), "ask", "{name}");
        assert!(
            kept(home.dir(), &home.person, NOW).unwrap().is_empty(),
            "{name}"
        );
    };
    let remove = |home: &Fixture| {
        let app = crate::app_install::list_installed_apps(home.dir())
            .unwrap()
            .remove(0);
        let removal = crate::app_install::Removal {
            publisher_did: app.publisher_did,
            app_name: app.app_name,
            install_number: app.install_number,
        };
        crate::app_install::begin_removal(home.dir(), &removal).unwrap();
        crate::app_install::end_removal(home.dir(), &removal).unwrap();
    };
    ended("taken back", &|home| {
        let id = home.only().id;
        assert!(take_back(home.dir(), "person:local:other", &id, NOW)
            .unwrap()
            .is_none());
        assert_eq!(home.said("Cooking/*", "write", NOW), "yes", "not theirs");
        assert!(take_back(home.dir(), &home.person, &id, NOW)
            .unwrap()
            .is_some());
    });
    ended("removed", &remove);
    ended("installed again", &|home| {
        remove(home);
        home.install(
            "recipes",
            asks(&[("localhost://Users/self/*", &["read", "write"])]),
        );
    });
    ended("every permission ended", &|home| {
        forget_all(home.dir()).unwrap()
    });
    ended("the other form", &|home| {
        set_lasts(home.dir(), Lasts::AppRun, NOW).unwrap();
        set_lasts(home.dir(), Lasts::UntilTakenBack, NOW).unwrap();
    });
}

/// Undoing an answer brings back what it replaced, and nothing when it ended
/// meanwhile: what the person took back stays taken back.
#[test]
fn an_undone_answer_brings_back_only_what_it_replaced() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    let cooking = home.place("Cooking/*");
    let always = || {
        home.keep("Cooking/Cakes/*", "write", true);
        keep(&home.ask(&cooking, "write"), true, NOW).unwrap()
    };
    put_back(home.dir(), always(), NOW).unwrap();
    assert_eq!(home.only().resource, home.place("Cooking/Cakes/*"));
    let replaced = always();
    take_back(home.dir(), &home.person, &home.only().id, NOW).unwrap();
    put_back(home.dir(), replaced, NOW).unwrap();
    assert!(kept(home.dir(), &home.person, NOW).unwrap().is_empty());
}

/// An update that asks for nothing new keeps the answers. One that asks for
/// more ends them, also for what they were about.
#[test]
fn new_wishes_end_what_was_answered_before() {
    let before = asks(&[("localhost://Users/self/*", &["read"])]);
    let same = before.clone();
    let fewer = Vec::new();
    let more = asks(&[("localhost://Users/self/*", &["read", "write"])]);
    let other = asks(&[
        ("localhost://Users/self/*", &["read"]),
        ("elastos://acme/*", &["read"]),
    ]);
    let home = Fixture::new(Lasts::UntilTakenBack);
    home.keep("Cooking/*", "write", true);
    let mut answer = home.only();
    answer.asks = before;
    let app = crate::app_install::list_installed_apps(home.dir())
        .unwrap()
        .remove(0);
    for (now_asks, stands) in [(same, true), (fewer, true), (more, false), (other, false)] {
        let mut app = app.clone();
        app.approved_asks = now_asks;
        assert_eq!(answer.stands(&[app], NOW), stands);
    }
}

/// The card of such an update names only what is new.
#[test]
fn an_update_says_only_what_it_asks_for_in_addition() {
    use crate::app_install::new_asks;
    let before = asks(&[("a", &["read"]), ("b", &["read", "write"])]);
    let now = asks(&[
        ("a", &["read", "write"]),
        ("b", &["write"]),
        ("c", &["read"]),
    ]);
    assert_eq!(
        new_asks(&before, &now),
        asks(&[("a", &["write"]), ("c", &["read"])])
    );
    let home = Fixture::new(Lasts::AppRun);
    let mut app = crate::app_install::list_installed_apps(home.dir())
        .unwrap()
        .remove(0);
    app.approved_asks = asks(&[("localhost://Users/self/Cooking/*", &["read"])]);
    let update = crate::app_install::PendingAppUpdate {
        cid: "bafynext".into(),
        version: "0.2.0".into(),
        asks: asks(&[("localhost://Users/self/Cooking/*", &["read", "write"])]),
    };
    assert_eq!(
        app.words_of_update(&update),
        format!(
            "This version asks for something new\nWrite personal files in self's Cooking folder and below.\n\
             You allowed it before\nRead personal files in self's Cooking folder and below.\n\
             Publisher: {}\nBundle: bafynext",
            home.publisher
        )
    );
    // One line now covers what two lines covered: the owner reads it whole.
    let split = asks(&[("a", &["read"]), ("a", &["write"])]);
    let joined = asks(&[("a", &["read", "write"])]);
    assert_eq!(new_asks(&split, &joined), joined);
    assert!(new_asks(&now, &now).is_empty());
}

#[test]
fn a_yes_that_nobody_used_for_three_months_ends_and_a_no_stays() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    home.keep("Cooking/*", "write", true);
    home.keep("Letters/*", "read", false);
    let last_day = NOW + UNUSED_DAYS * DAY;
    assert_eq!(home.said("Cooking/*", "write", last_day), "yes");
    assert_eq!(home.said("Cooking/*", "write", last_day + 1), "ask");
    assert_eq!(home.said("Letters/*", "read", last_day + 1), "no");
    // A use starts the three months again.
    let kept_now = kept(home.dir(), &home.person, NOW).unwrap();
    let yes = kept_now.iter().find(|kept| kept.allowed).unwrap();
    note_use(home.dir(), &yes.id, last_day).unwrap();
    assert_eq!(home.said("Cooking/*", "write", last_day + 1), "yes");
    // The clock was put back: the day of the last use is not in the future.
    note_use(home.dir(), &yes.id, NOW).unwrap();
    assert_eq!(home.said("Cooking/*", "write", last_day + 1), "ask");
}

#[test]
fn a_no_counts_until_the_person_allows_it_after_all() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    home.keep("Cooking/*", "write", false);
    assert_eq!(home.said("Cooking/Cakes/*", "write", NOW), "no");
    assert_eq!(home.said("Cooking/*", "read", NOW), "ask");
    let id = home.only().id;
    assert!(!allow_after_all(home.dir(), "person:local:other", &id, NOW).unwrap());
    assert_eq!(home.said("Cooking/*", "write", NOW), "no");
    assert!(allow_after_all(home.dir(), &home.person, &id, NOW).unwrap());
    assert_eq!(home.said("Cooking/*", "write", NOW), "yes");
    // The newest answer about a place takes the place of the smaller ones.
    home.keep("Cooking/Cakes/*", "write", false);
    assert_eq!(home.said("Cooking/Cakes/a", "write", NOW), "no");
    assert_eq!(home.said("Cooking/Soups/a", "write", NOW), "yes");
    home.keep("Cooking/*", "write", true);
    assert_eq!(home.said("Cooking/Cakes/a", "write", NOW), "yes");
    home.only();
}

#[test]
fn one_app_gets_a_bounded_number_of_answers() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    for index in 0..MAX_FOR_ONE_APP {
        home.keep(&format!("Folder {index}/*"), "read", true);
    }
    let one_more = home.place("One more/*");
    let refused = keep(&home.ask(&one_more, "read"), true, NOW).unwrap_err();
    assert_eq!(refused.to_string(), TOO_MANY);
    // The same place again is no new answer.
    home.keep("Folder 0/*", "read", false);
}

#[test]
fn a_list_that_cannot_be_read_answers_nothing_and_is_not_written_over() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    home.keep("Cooking/*", "write", true);
    let file = home.dir().join(FILE);
    std::fs::write(&file, b"{").unwrap();
    assert_eq!(home.said("Cooking/*", "write", NOW), "ask");
    let cooking = home.place("Cooking/*");
    for changed in [
        keep(&home.ask(&cooking, "write"), true, NOW).map(drop),
        set_lasts(home.dir(), Lasts::UntilTakenBack, NOW),
    ] {
        assert_eq!(changed.unwrap_err().to_string(), UNREADABLE);
        assert_eq!(std::fs::read(&file).unwrap(), b"{");
    }
    assert_eq!(lasts(home.dir()), Lasts::AppRun, "the shorter form");
    // Only the end of every permission starts the list anew.
    forget_all(home.dir()).unwrap();
    assert!(kept(home.dir(), &home.person, NOW).unwrap().is_empty());
    let elsewhere = home.dir().join("elsewhere.json");
    std::fs::rename(&file, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert!(read(home.dir()).is_err(), "a link is no list");
}

async fn bridge(ctx: &BridgeContext, request: Value) -> Value {
    let line = json!({"id": 1, "request": request}).to_string();
    let reply = handle_component_resource_request(&line, ctx.clone()).await;
    reply.unwrap()["response"].take()
}

async fn asks_the_bridge(ctx: &BridgeContext, resource: &str, action: &str) -> Option<Value> {
    let request =
        json!({"type": "request_capability", "resource": resource, "action": action, "reason": ""});
    let store = ctx.pending_store.clone();
    let asked = async {
        while store.list_pending().await.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        reply = bridge(ctx, request) => Some(reply),
        () = asked => None,
    }
}

/// Ends the questions of an app that no longer waits. The app's own leaving can
/// be quicker, and then there is nothing left to end.
async fn nobody_waits(ctx: &BridgeContext) {
    let store = &ctx.pending_store;
    for open in store.list_pending().await {
        let settler = elastos_runtime::capability::Settler::Runtime;
        let _ = store
            .deny_request_by(open.id.as_str(), "over", settler)
            .await;
    }
    assert!(store.list_pending().await.is_empty());
}

/// What the person answered before is what the app hears, without a question.
/// The right stands in the list of rights as any other, and a revoke ends it.
#[tokio::test]
async fn the_runtime_gives_a_kept_yes_for_the_run_and_every_use_is_checked() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    let ctx = home.running();
    let cooking = home.place("Cooking/*");
    assert!(
        asks_the_bridge(&ctx, &cooking, "write").await.is_none(),
        "the person is asked"
    );
    nobody_waits(&ctx).await;
    keep(&home.ask(&cooking, "write"), true, crate::auth::now_ts()).unwrap();
    let given = asks_the_bridge(&ctx, &cooking, "write").await.unwrap();
    assert_eq!(given["type"], "capability_token", "{given}");
    let rows = ctx.pending_store.list_requests().await;
    let row = rows.iter().find(|row| row.is_granted()).unwrap();
    let token = row.granted_token().unwrap().clone();
    let uses = async || {
        let spent =
            crate::resource_bridge::spend_plan_grant_for_test(&ctx.capability_manager, &token);
        spent.await.is_ok()
    };
    assert!(uses().await);
    // Nobody used it for three months, though the app still runs.
    {
        let mut rights = in_use();
        let of_run = rights.get_mut(RUN).unwrap();
        of_run[0].used_at = crate::auth::now_ts() - (UNUSED_DAYS + 1) * DAY;
    }
    assert!(!uses().await, "the yes ended by itself");
    in_use().get_mut(RUN).unwrap()[0].used_at = crate::auth::now_ts();
    assert!(uses().await);
    ctx.capability_manager
        .revoke(*token.id(), "taken back")
        .await
        .unwrap();
    assert!(!uses().await, "taken back at once");
    run_ended(RUN);
    assert!(in_use().get(RUN).is_none());
}

#[tokio::test]
async fn a_kept_no_and_an_own_folder_need_no_question() {
    let home = Fixture::new(Lasts::UntilTakenBack);
    let ctx = home.running();
    let letters = home.place("Letters/*");
    keep(&home.ask(&letters, "read"), false, crate::auth::now_ts()).unwrap();
    let refused = asks_the_bridge(&ctx, &letters, "read").await.unwrap();
    assert_eq!(refused["code"], "denied", "{refused}");
    assert_eq!(refused["message"], SAID_NO);
    let app = AppData::new(&home.publisher, "recipes");
    let own = app
        .own_address(&home.place(".AppData/recipes/list.json"))
        .unwrap();
    for action in ["read", "write"] {
        let given = asks_the_bridge(&ctx, &own, action).await.unwrap();
        assert_eq!(given["type"], "capability_token", "{action} {given}");
    }
    // The same folder in somebody else's files, another app's folder, and the
    // whole of `.AppData` are not its own.
    let others = AppData::new(&home.publisher, "notes");
    for not_its_own in [
        app.own_address("localhost://Users/fedcba9876543210/.AppData/recipes/a")
            .unwrap(),
        others.own_address(&home.place(".AppData/notes/a")).unwrap(),
        home.place(".AppData/*"),
    ] {
        assert_eq!(
            said(&home.ask(&not_its_own, "read"), NOW),
            Said::Nothing,
            "{not_its_own}"
        );
    }
    // An app that is no signed bundle has no answers of its own.
    let mut unsigned = home.running();
    unsigned.stop = Some(Arc::default());
    assert!(asks_the_bridge(&unsigned, &letters, "read").await.is_none());
    run_ended(RUN);
}

/// The rights that the end of this run has to end.
async fn held(ctx: &BridgeContext) -> Vec<CapabilityToken> {
    let rows = ctx.pending_store.list_requests().await;
    rows.iter()
        .filter_map(|row| row.granted_token().cloned())
        .collect()
}

async fn spends(ctx: &BridgeContext, token: &CapabilityToken) -> bool {
    let spent = crate::resource_bridge::spend_plan_grant_for_test(&ctx.capability_manager, token);
    spent.await.is_ok()
}

/// An app may ask before every use. It gets the right that it has, as long as
/// that one is good, and by the same name.
#[tokio::test]
async fn an_app_that_asks_again_gets_the_right_that_it_has() {
    const RUN: &str = "asks-again";
    let home = Fixture::new(Lasts::UntilTakenBack);
    let ctx = home.running_as(RUN);
    let cooking = home.place("Cooking/*");
    keep(&home.ask(&cooking, "write"), true, crate::auth::now_ts()).unwrap();
    let own = AppData::new(&home.publisher, "recipes")
        .own_address(&home.place(".AppData/recipes/list.json"))
        .unwrap();
    for (place, action) in [(&cooking, "write"), (&own, "write"), (&own, "read")] {
        let first = asks_the_bridge(&ctx, place, action).await.unwrap();
        assert_eq!(first["type"], "capability_token", "{first}");
        for _ in 0..3 {
            let again = asks_the_bridge(&ctx, place, action).await.unwrap();
            assert_eq!(again, first, "{action} {place}");
        }
    }
    assert_eq!(held(&ctx).await.len(), 3, "one for each place and action");

    // An app finds a right by the name it asked for, so a smaller place is one
    // of its own.
    let cake = home.place("Cooking/Cakes/a");
    let smaller = asks_the_bridge(&ctx, &cake, "write").await.unwrap();
    assert_eq!(smaller["type"], "capability_token", "{smaller}");
    let rights = held(&ctx).await;
    let named = |place: &str| -> Vec<CapabilityToken> {
        let rights = rights.iter();
        let named = rights.filter(|token| token.resource().as_str() == place);
        named.cloned().collect()
    };
    assert_eq!(named(&cake).len(), 1);

    // A right for one use is used up by it, so it does not answer for more.
    let once = own.replace("list.json", "once.json");
    let issue = || {
        Ok(ctx.capability_manager.grant_for_principal_did(
            RUN,
            ctx.principal_did.clone(),
            ResourceId::new(once.as_str()),
            Action::Read,
            TokenConstraints::new(0, false, None, Some(1)),
            None,
        ))
    };
    ctx.pending_store
        .record_approved_session_grant(
            elastos_runtime::session::SessionId(RUN.into()),
            ResourceId::new(once.as_str()),
            Action::Read,
            String::new(),
            issue,
        )
        .unwrap();
    let lasting = asks_the_bridge(&ctx, &once, "read").await.unwrap();
    assert_eq!(lasting["type"], "capability_token", "{lasting}");
    assert!(lasting.get("max_uses").is_none(), "{lasting}");

    // One that was ended is not given again, nor one that ended unused.
    let first = named(&cooking).remove(0);
    let ended = ctx.capability_manager.revoke(*first.id(), "ended").await;
    ended.unwrap();
    assert!(!spends(&ctx, &first).await);
    let newest = async |old: &[CapabilityToken]| {
        let given = asks_the_bridge(&ctx, &cooking, "write").await.unwrap();
        assert_eq!(given["type"], "capability_token", "{given}");
        let mut rights = held(&ctx).await;
        rights.retain(|token| token.resource().as_str() == cooking);
        rights.retain(|token| old.iter().all(|old| old.id() != token.id()));
        assert_eq!(rights.len(), 1, "a new right");
        rights.remove(0)
    };
    let second = newest(std::slice::from_ref(&first)).await;
    assert!(spends(&ctx, &second).await);
    for right in in_use().get_mut(RUN).unwrap() {
        right.used_at = crate::auth::now_ts() - (UNUSED_DAYS + 1) * DAY;
    }
    assert!(!spends(&ctx, &second).await);
    let third = newest(&[first, second]).await;
    assert!(spends(&ctx, &third).await);
    run_ended(RUN);
}

/// An app can ask whether a right is still good before it uses it. The answer is
/// the one that the use would get.
#[tokio::test]
async fn a_right_that_ended_unused_is_not_good_before_its_use_either() {
    const RUN: &str = "looks-first";
    let home = Fixture::new(Lasts::UntilTakenBack);
    let ctx = home.running_as(RUN);
    let cooking = home.place("Cooking/*");
    keep(&home.ask(&cooking, "read"), true, crate::auth::now_ts()).unwrap();
    let given = asks_the_bridge(&ctx, &cooking, "read").await.unwrap();
    let file = home.place("Cooking/a.md");
    let looks = || {
        let request = json!({
            "type": "resource_invoke", "uri": file, "operation": "read",
            "token": given["token"], "body": {"path": file, "count_use": false},
        });
        bridge(&ctx, request)
    };
    let good = looks().await;
    assert_eq!(good["result"]["status"], "ok", "{good}");
    for right in in_use().get_mut(RUN).unwrap() {
        right.used_at = crate::auth::now_ts() - (UNUSED_DAYS + 1) * DAY;
    }
    let over = looks().await;
    assert_eq!(over["code"], "capability_denied", "{over}");
    run_ended(RUN);
}

/// An app that asks for one file after the other takes no more rights than its
/// end can write down, and leaves room for the questions of the other apps.
#[tokio::test]
async fn the_answers_give_one_run_no_more_rights_than_its_end_can_settle() {
    const RUN: &str = "asks-for-each-file";
    let home = Fixture::new(Lasts::UntilTakenBack);
    let ctx = home.running_as(RUN);
    let app = AppData::new(&home.publisher, "recipes");
    let file = |n: usize| {
        let place = home.place(&format!(".AppData/recipes/{n}.json"));
        app.own_address(&place).unwrap()
    };
    let first = asks_the_bridge(&ctx, &file(0), "write").await.unwrap();
    let mut asked = false;
    for n in 1..300 {
        match asks_the_bridge(&ctx, &file(n), "write").await {
            Some(given) => assert_eq!(given["type"], "capability_token", "{given}"),
            None => {
                asked = true;
                break;
            }
        }
    }
    assert!(asked, "from here on the person is asked");
    nobody_waits(&ctx).await;
    let again = asks_the_bridge(&ctx, &file(0), "write").await;
    assert_eq!(again, Some(first), "it keeps what it has");
    let rights = held(&ctx).await;
    assert!(rights.len() > 200, "{}", rights.len());
    std::fs::create_dir_all(crate::api::handlers::settle::capability_store_dir(
        home.dir(),
    ))
    .unwrap();
    let ended = crate::api::handlers::settle::settle_and_revoke(
        &ctx.pending_store,
        &ctx.capability_manager,
        Some(home.dir()),
        RUN,
        "stopped",
    );
    assert_eq!(ended.await, Ok(()), "{} rights", rights.len());
    assert!(!spends(&ctx, &rights[0]).await);
    run_ended(RUN);
}

/// The first "Always" counts from the press on: Home knows the answer behind
/// the right that this run waits for, writes its uses down, and ends it when
/// nobody used it.
#[tokio::test]
async fn an_always_given_to_a_waiting_app_ends_as_every_kept_yes() {
    const RUN: &str = "waits-for-always";
    let home = Fixture::new(Lasts::UntilTakenBack);
    let ctx = home.running_as(RUN);
    let answered = async |rest: &str, always: bool, uses: Option<u32>| {
        let place = home.place(rest);
        let request = json!({
            "type": "request_capability", "resource": place, "action": "write", "reason": ""
        });
        let told = std::cell::OnceCell::new();
        let app = async { told.set(bridge(&ctx, request).await).unwrap() };
        let press = async {
            let open = loop {
                if let Some(open) = ctx.pending_store.list_pending().await.pop() {
                    break open;
                }
                assert!(told.get().is_none(), "nobody was asked: {told:?}");
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            };
            // As the press in Inbox does it: kept first, then given.
            if always {
                keep(&home.ask(&place, "write"), true, crate::auth::now_ts()).unwrap();
            }
            let token = ctx.capability_manager.grant_for_principal_did(
                RUN,
                open.principal_did.clone(),
                open.resource.clone(),
                open.action,
                TokenConstraints::new(0, false, None, uses),
                None,
            );
            use elastos_runtime::capability::GrantDuration::{Once, Session};
            let lasts = uses.map_or(Session, |_| Once);
            let given = ctx
                .pending_store
                .grant_request(open.id.as_str(), token.clone(), lasts);
            given.await.unwrap();
            token
        };
        let ((), token) = tokio::join!(app, press);
        let reply = told.into_inner().unwrap();
        assert_eq!(reply["type"], "capability_token", "{reply}");
        token
    };
    let for_the_run = answered("Letters/*", false, None).await;
    assert!(in_use().get(RUN).is_none(), "nothing is kept of this one");
    assert!(spends(&ctx, &for_the_run).await);

    let token = answered("Cooking/*", true, None).await;
    let answer = home.only().id;
    let last_use = |used_at: Option<u64>| {
        let mut rights = in_use();
        let mut of_run = rights.get_mut(RUN).into_iter().flatten();
        let right = of_run.find(|right| right.token == *token.id());
        let right = right.expect("the answer behind the right is known");
        assert_eq!(right.id, answer);
        right.used_at = used_at.unwrap_or(right.used_at);
        right.used_at
    };
    let now = crate::auth::now_ts();
    last_use(Some(now - 2 * DAY));
    assert!(spends(&ctx, &token).await);
    assert!(last_use(None) >= now, "a use counts");
    last_use(Some(now - (UNUSED_DAYS + 1) * DAY));
    assert!(!spends(&ctx, &token).await, "the yes ended by itself");
    assert!(spends(&ctx, &for_the_run).await, "the other one stays");

    // "Only this time" stands on itself, also when a yes is kept for the place.
    let once = answered("Cakes/*", true, Some(1)).await;
    let known = |token: &CapabilityToken| {
        let rights = in_use();
        rights[RUN].iter().any(|right| right.token == *token.id())
    };
    assert!(known(&token) && !known(&once), "it is no use of the yes");
    assert!(spends(&ctx, &once).await);
    assert!(!spends(&ctx, &once).await, "one use");
    run_ended(RUN);
}
