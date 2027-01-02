//! The choice between two connections, with connections that do what a test says.
use super::*;
use elastos_runtime::provider::{ProviderInvocationTransport, ProviderTransfer};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

const ALICE: &str = "did:key:alice";
const BOB: &str = "did:key:bob";
/// The other connection is the built-in one, which needs no approval.
const ONE: &str = "module-one";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Arrives,
    /// No route: nothing is sent.
    NoRoute,
    /// It breaks off after the message was sent.
    BreaksOff,
    Silent,
    /// The other Home says no.
    SaysNo,
    /// It arrives when the test says so.
    Waits,
}

struct Wire {
    way: Mutex<Way>,
    calls: AtomicUsize,
    go: Notify,
    ended: AtomicUsize,
}

impl Wire {
    fn new(way: Way) -> Arc<Self> {
        Arc::new(Self {
            way: Mutex::new(way),
            calls: AtomicUsize::new(0),
            go: Notify::new(),
            ended: AtomicUsize::new(0),
        })
    }
    fn set(&self, way: Way) {
        *self.way.lock().unwrap() = way;
    }
    /// How many calls it had since the last look.
    fn took(&self) -> usize {
        self.calls.swap(0, Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl ProviderCarrierInvoker for Wire {
    async fn invoke_carrier_provider(
        &self,
        _: &ProviderCarrierRoute,
        _: &ProviderInvocation,
        _: Value,
    ) -> Outcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let way = *self.way.lock().unwrap();
        let failed = |why: &str| {
            Err(ProviderError::Provider(format!(
                say!("server.carrier_provider_invocation_failed_errors"),
                errors = why
            )))
        };
        match way {
            Way::Arrives => Ok(json!({"status": "ok"})),
            Way::NoRoute => Err(ProviderError::Unavailable("no route".into())),
            Way::BreaksOff => failed("ticket[0] in_transit"),
            Way::SaysNo => failed("ticket[0] provider_error"),
            Way::Silent => std::future::pending().await,
            Way::Waits => {
                self.go.notified().await;
                Ok(json!({"status": "ok"}))
            }
        }
    }
}

struct Opens(Arc<Wire>, AtomicUsize);

#[async_trait::async_trait]
impl Opener for Arc<Opens> {
    async fn open(&self, _: &str) -> anyhow::Result<Opened> {
        self.1.fetch_add(1, Ordering::SeqCst);
        ensure!(*self.0.way.lock().unwrap() != Way::NoRoute, "It broke.");
        let wire = self.0.clone();
        let end: End = Box::new(move || {
            Box::pin(async move {
                wire.ended.fetch_add(1, Ordering::SeqCst);
            })
        });
        let calls = self.0.clone();
        Ok(Opened { calls, end })
    }
}

struct Phone {
    _dir: tempfile::TempDir,
    data: PathBuf,
    lines: Arc<Lines>,
    one: Arc<Wire>,
    other: Arc<Wire>,
    opens: Arc<Opens>,
}

fn phone_at(dir: tempfile::TempDir, first: &str) -> Phone {
    let data = dir.path().to_path_buf();
    let (one, other) = (Wire::new(Way::Arrives), Wire::new(Way::Arrives));
    let opens = Arc::new(Opens(other.clone(), AtomicUsize::new(0)));
    let lines = Lines::new(&data, (first.into(), one.clone()), Box::new(opens.clone()));
    Phone {
        _dir: dir,
        data,
        lines,
        one,
        other,
        opens,
    }
}

/// Two open connections and no rule.
async fn phone() -> Phone {
    let phone = phone_at(tempfile::tempdir().unwrap(), ONE);
    let second = phone.lines.choose_second(Some(BUILT_IN), || true).await;
    second.unwrap();
    phone
}

fn call(target: &str, op: &str) -> ProviderInvocation {
    ProviderInvocation {
        source: "test".into(),
        target: target.into(),
        op: op.into(),
        request: json!({}),
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Local,
    }
}

fn rule(connection: &str, only: bool) -> Option<Rule> {
    let connection = connection.into();
    Some(Rule { connection, only })
}

impl Phone {
    async fn invoke(&self, call: ProviderInvocation) -> Outcome {
        let route = ProviderCarrierRoute::PeerDid {
            peer_did: "did:key:bobs-home".into(),
            timeout_ms: None,
            reply_wait_ms: None,
        };
        let lines = &self.lines;
        lines
            .invoke_carrier_provider(&route, &call, json!({}))
            .await
    }

    /// `app` sends Bob a message.
    async fn send(&self, app: &str, id: &str) -> Outcome {
        let deliver = call("collaboration-direct", "app_deliver");
        self.send_by(app, id, deliver).await
    }

    async fn send_by(&self, app: &str, id: &str, call: ProviderInvocation) -> Outcome {
        let about = Sending {
            app: app.into(),
            from: ALICE.into(),
            to: BOB.into(),
            message_id: id.into(),
        };
        sending(about, self.invoke(call)).await
    }

    fn last(&self) -> (Option<String>, Option<String>, Became) {
        let used = self.lines.used_by(ALICE).remove(0);
        (used.connection, used.instead_of, used.became)
    }

    fn took(&self) -> (usize, usize) {
        (self.one.took(), self.other.took())
    }
}

/// Falsifier: ask the rule for an app before the one for a person.
#[tokio::test]
async fn a_message_takes_the_connection_its_owner_chose() {
    let phone = phone().await;
    phone.send("mail", "1").await.unwrap();
    assert_eq!(phone.took(), (1, 0), "without a rule the first one carries");
    let everything = |r| phone.lines.choose_rule(Place::Everything, r).unwrap();
    everything(rule(BUILT_IN, false));
    phone.send("mail", "2").await.unwrap();
    phone.send("other", "2b").await.unwrap();
    assert_eq!(phone.took(), (0, 2));
    let mail = Place::App("mail".into());
    phone.lines.choose_rule(mail, rule(ONE, false)).unwrap();
    phone.send("mail", "3").await.unwrap();
    assert_eq!(phone.took(), (1, 0));
    phone.send("other", "4").await.unwrap();
    assert_eq!(phone.took(), (0, 1));
    let bob = || Place::Person(person_key(ALICE, BOB));
    let lines = &phone.lines;
    lines.choose_rule(bob(), rule(BUILT_IN, false)).unwrap();
    phone.send("mail", "5").await.unwrap();
    assert_eq!(phone.took(), (0, 1));
    // The same choice counts after a restart, and the file names nobody.
    let file = std::fs::read_to_string(settings_path(&phone.data)).unwrap();
    assert!(!file.contains(BOB) && !file.contains(ALICE), "{file}");
    assert_eq!(read_settings(&phone.data).unwrap(), lines.now().settings);
    lines.choose_rule(bob(), None).unwrap();
    phone.send("mail", "6").await.unwrap();
    assert_eq!(phone.took(), (1, 0));
    let nowhere = lines.choose_rule(Place::Everything, rule("gone", true));
    assert_eq!(
        nowhere.unwrap_err().to_string(),
        "This connection is not in use on this Home."
    );
}

/// A shared file is no message. Falsifier: let a call that names nobody follow
/// the choice for everything.
#[tokio::test]
async fn a_shared_file_takes_the_first_connection_whatever_messages_do() {
    let phone = phone().await;
    let everything = |r| phone.lines.choose_rule(Place::Everything, r).unwrap();
    let file = || phone.invoke(call("content", "fetch"));
    for only in [false, true] {
        everything(rule(BUILT_IN, only));
        phone.other.set(Way::NoRoute);
        file().await.unwrap();
        assert_eq!(phone.took(), (1, 0), "only: {only}");
        phone.other.set(Way::Arrives);
        phone.one.set(Way::NoRoute);
        let fetched = file().await;
        assert!(matches!(fetched, Err(ProviderError::Unavailable(_))));
        assert_eq!(phone.took(), (1, 0), "only: {only}");
        phone.one.set(Way::Arrives);
    }
}

/// Falsifier: let `way` name the other connection also for `only`.
#[tokio::test]
async fn only_this_one_means_only_this_one() {
    let phone = phone().await;
    let bob = Place::Person(person_key(ALICE, BOB));
    phone.lines.choose_rule(bob, rule(BUILT_IN, true)).unwrap();
    phone.other.set(Way::NoRoute);
    let sent = phone.send("mail", "1").await;
    assert!(matches!(sent, Err(ProviderError::Unavailable(_))));
    assert_eq!(phone.took(), (0, 1));
    assert_eq!(phone.last(), (None, None, Became::NotSent));
    // It is closed, not only out of reach. The message still waits for it.
    phone.lines.stop(|id| id == BUILT_IN).await;
    let sent = phone.send("mail", "2").await;
    assert!(matches!(sent, Err(ProviderError::Unavailable(_))));
    assert_eq!(phone.took(), (0, 0));
    // Everybody else is still reached.
    let about = Sending {
        app: "mail".into(),
        from: ALICE.into(),
        to: "did:key:carol".into(),
        message_id: "3".into(),
    };
    let deliver = phone.invoke(call("collaboration-direct", "app_deliver"));
    sending(about, deliver).await.unwrap();
    assert_eq!(phone.took(), (1, 0));
}

/// Falsifiers: do not remember what was blocked, and each message waits again;
/// remember it for ever, and the first one is never tried again.
#[tokio::test(start_paused = true)]
async fn a_message_that_does_not_get_out_takes_the_other_connection() {
    let phone = phone().await;
    phone.one.set(Way::NoRoute);
    phone.send("mail", "1").await.unwrap();
    assert_eq!(phone.took(), (1, 1));
    let helped = (Some(BUILT_IN.into()), Some(ONE.into()), Became::Arrived);
    assert_eq!(phone.last(), helped);
    phone.send("mail", "2").await.unwrap();
    assert_eq!(phone.took(), (0, 1), "the blocked one is asked first again");
    phone.one.set(Way::Arrives);
    tokio::time::sleep(SECOND_FOR + Duration::from_secs(1)).await;
    phone.send("mail", "3").await.unwrap();
    assert_eq!(phone.took(), (1, 0));
    assert_eq!(phone.last(), (Some(ONE.into()), None, Became::Arrived));
    // Both out of reach: the message was not sent, and that is what is said.
    phone.one.set(Way::NoRoute);
    phone.other.set(Way::NoRoute);
    let sent = phone.send("mail", "4").await;
    assert!(matches!(sent, Err(ProviderError::Unavailable(_))));
    assert_eq!(phone.last().2, Became::NotSent);
}

/// Falsifier: let `may_come_twice` say yes to everything, and a call that has
/// an effect is made twice.
#[tokio::test(start_paused = true)]
async fn only_a_call_that_counts_once_is_made_twice() {
    let phone = phone().await;
    for way in [Way::Silent, Way::BreaksOff] {
        phone.one.set(way);
        phone.lines.state().blocked.clear();
        phone.send("mail", "1").await.unwrap();
        assert_eq!(phone.took(), (1, 1), "{way:?}");
    }
    phone.lines.state().blocked.clear();
    let begin = || phone.send_by("mail", "run", call("model", "runs_create"));
    let sent = begin().await;
    assert_eq!(came(&sent), Came::Unknown);
    assert_eq!(phone.took(), (1, 0), "work was perhaps begun twice");
    phone.one.set(Way::NoRoute);
    begin().await.unwrap();
    assert_eq!(phone.took(), (1, 1), "nothing was sent, so the other may");
    // The other Home answered. Its no is not asked for a second time.
    phone.one.set(Way::SaysNo);
    phone.lines.state().blocked.clear();
    assert_eq!(came(&phone.send("mail", "2").await), Came::Answered);
    assert_eq!(phone.took(), (1, 0));
    assert_eq!(phone.last().2, Became::Refused);
}

/// Falsifier: return the last result of the two.
#[tokio::test(start_paused = true)]
async fn nobody_hides_that_a_message_may_have_arrived() {
    let phone = phone().await;
    for (one, other, by, ends) in [
        (Way::BreaksOff, Way::NoRoute, ONE, Became::Unknown),
        (Way::NoRoute, Way::BreaksOff, BUILT_IN, Became::Unknown),
        (Way::BreaksOff, Way::BreaksOff, ONE, Became::Unknown),
        (Way::Silent, Way::Arrives, BUILT_IN, Became::Arrived),
    ] {
        phone.one.set(one);
        phone.other.set(other);
        phone.lines.state().blocked.clear();
        let _ = phone.send("mail", "same").await;
        let (connection, _, became) = phone.last();
        assert_eq!((connection.as_deref(), became), (Some(by), ends));
        assert_eq!(phone.lines.used_by(ALICE).len(), 1, "one message, one line");
    }
    assert!(phone.lines.used_by(BOB).is_empty());
}

/// Falsifiers: close the old connection without waiting for its calls; wait for
/// a call that never ends.
#[tokio::test(start_paused = true)]
async fn a_message_on_its_way_ends_before_its_connection_closes() {
    let phone = Arc::new(phone().await);
    let first = rule(BUILT_IN, true);
    phone.lines.choose_rule(Place::Everything, first).unwrap();
    phone.other.set(Way::Waits);
    let sender = phone.clone();
    let on_its_way = tokio::spawn(async move { sender.send("mail", "1").await });
    while phone.other.calls.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    phone.lines.choose_second(None, || false).await.unwrap();
    let now = phone.lines.now();
    assert_eq!((now.second_in_use, now.settings.everything), (None, None));
    phone.send("mail", "2").await.unwrap();
    assert_eq!(
        phone.one.took(),
        1,
        "new messages take the one that is left"
    );
    let closed = || phone.other.ended.load(Ordering::SeqCst);
    tokio::time::sleep(LAST_CALLS - Duration::from_secs(1)).await;
    assert_eq!(closed(), 0, "it closed under a message");
    phone.other.go.notify_one();
    on_its_way.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(closed(), 1, "it stays open after its last message");

    // A message that gets no answer does not hold it for ever.
    let again = phone.lines.choose_second(Some(BUILT_IN), || true);
    again.await.unwrap();
    let first = rule(BUILT_IN, true);
    phone.lines.choose_rule(Place::Everything, first).unwrap();
    phone.other.set(Way::Silent);
    let sender = phone.clone();
    let silent = tokio::spawn(async move { sender.send("mail", "3").await });
    while phone.other.calls.load(Ordering::SeqCst) == 1 {
        tokio::task::yield_now().await;
    }
    phone.lines.choose_second(None, || false).await.unwrap();
    tokio::time::sleep(LAST_CALLS + Duration::from_secs(1)).await;
    assert_eq!(closed(), 2);
    silent.abort();
}

/// Falsifiers: save the choice before the connection is open; open it without
/// a confirmation.
#[tokio::test]
async fn a_second_connection_that_does_not_open_changes_nothing() {
    let phone = phone_at(tempfile::tempdir().unwrap(), ONE);
    let choose = async |id: Option<&str>, yes: bool| {
        let chosen = phone.lines.choose_second(id, || yes).await;
        chosen.map_err(|error| error.to_string())
    };
    let not_confirmed = "Confirm the second connection with your passkey.";
    assert_eq!(
        choose(Some(BUILT_IN), false).await.unwrap_err(),
        not_confirmed
    );
    assert_eq!(phone.opens.1.load(Ordering::SeqCst), 0);
    let same = choose(Some(ONE), true).await.unwrap_err();
    assert_eq!(same, "Home already uses this connection.");
    let unknown = choose(Some("no-such-module"), true).await.unwrap_err();
    assert_eq!(unknown, "Approve this module in Inbox first.");
    phone.other.set(Way::NoRoute);
    let broken = choose(Some(BUILT_IN), true).await.unwrap_err();
    assert_eq!(broken, "It broke. Nothing was changed.");
    assert_eq!(read_settings(&phone.data).unwrap().second, None);
    phone.send("mail", "1").await.unwrap();
    assert_eq!(phone.one.took(), 1);
    // The way back needs no confirmation.
    phone.other.set(Way::Arrives);
    choose(Some(BUILT_IN), true).await.unwrap();
    choose(None, false).await.unwrap();
    assert_eq!(read_settings(&phone.data).unwrap().second, None);
}

/// Falsifier: count to two also beside a module, and Home loses its first
/// connection together with the second.
#[tokio::test]
async fn a_start_leaves_out_the_second_connection_that_ended_home() {
    for (first, ended, opens) in [(BUILT_IN, 1, 1), (BUILT_IN, 2, 0), (ONE, 1, 0)] {
        let dir = tempfile::tempdir().unwrap();
        let saved = Settings {
            second: Some("module-two".into()),
            unfinished_starts: ended,
            ..Settings::default()
        };
        write_settings(dir.path(), &saved).unwrap();
        let phone = phone_at(dir, first);
        phone.lines.open_chosen().await;
        assert_eq!(
            phone.opens.1.load(Ordering::SeqCst),
            opens,
            "{first} {ended}"
        );
        let now = phone.lines.now();
        assert_eq!(now.second_in_use, None);
        // The one that was opened is no approved module of this Home.
        let why = ["ended unexpectedly", "was withdrawn"][opens];
        assert!(now.problem.unwrap().contains(why));
        assert_eq!(now.settings.second.as_deref(), Some("module-two"));
        phone.send("mail", "1").await.unwrap();
        assert_eq!(phone.took(), (1, 0));
    }
}

/// Falsifier: use no rules when the file cannot be read.
#[tokio::test]
async fn messages_wait_while_the_choice_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    write_settings(dir.path(), &Settings::default()).unwrap();
    std::fs::write(settings_path(dir.path()), "{").unwrap();
    let phone = phone_at(dir, ONE);
    phone.lines.open_chosen().await;
    // The page offers the way back by the problem: no second one is known.
    let now = phone.lines.now();
    assert!(now.problem.is_some() && now.settings.second.is_none());
    let sent = phone.send("mail", "1").await;
    assert!(matches!(sent, Err(ProviderError::Unavailable(_))));
    assert_eq!(phone.took(), (0, 0));
    phone.lines.choose_second(None, || false).await.unwrap();
    assert!(phone.lines.now().problem.is_none());
    phone.send("mail", "1").await.unwrap();
    assert_eq!(phone.took(), (1, 0));
}

/// Falsifier: drop the call in `connection_module::withdraw`.
#[tokio::test]
async fn a_connection_that_is_taken_away_takes_its_choices_with_it() {
    let phone = phone().await;
    let mail = Place::App("mail".into());
    phone.lines.choose_rule(mail, rule(BUILT_IN, true)).unwrap();
    phone.lines.run();
    module::withdraw(&phone.data, &[BUILT_IN.to_string()]).await;
    let now = phone.lines.now();
    assert_eq!((now.second_in_use, now.settings.second), (None, None));
    assert!(now.settings.apps.is_empty());
    assert_eq!(phone.other.ended.load(Ordering::SeqCst), 1);
    phone.send("mail", "1").await.unwrap();
    assert_eq!(phone.took(), (1, 0));
    phone.lines.finish().await;
    assert!(running(&phone.data).is_none());
    // Also while the switch is off, so that it does not come back with it.
    let saved = Settings {
        second: Some("gone".into()),
        ..Settings::default()
    };
    write_settings(&phone.data, &saved).unwrap();
    module::withdraw(&phone.data, &["gone".to_string()]).await;
    assert_eq!(read_settings(&phone.data).unwrap().second, None);
}

/// The owner went back to the built-in connection as the first one. Falsifier:
/// drop `keep_what_is_there`, and Bob's messages wait for a connection that
/// nobody can see any more.
#[tokio::test]
async fn a_start_forgets_choices_of_a_connection_that_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let mut saved = Settings {
        second: Some(ONE.into()),
        everything: rule("module-of-last-time", true),
        ..Settings::default()
    };
    saved.apps.insert("mail".into(), rule(ONE, true).unwrap());
    write_settings(dir.path(), &saved).unwrap();
    let phone = phone_at(dir, ONE);
    phone.lines.open_chosen().await;
    let now = phone.lines.now();
    assert_eq!((now.settings.second, now.settings.everything), (None, None));
    assert_eq!(now.settings.apps.len(), 1, "this one is still there");
    assert_eq!(phone.opens.1.load(Ordering::SeqCst), 0);
    phone.send("other", "1").await.unwrap();
    assert_eq!(phone.took(), (1, 0));
}

#[test]
fn the_switch_is_off_until_the_owner_sets_it() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!is_on(dir.path()));
    for (text, on) in [
        ("several_connections = false\n", false),
        ("several_connections = \"true\"\n", false),
        ("several_connections = true\n", true),
        ("several_connections = \n", false),
    ] {
        std::fs::write(dir.path().join("config.toml"), text).unwrap();
        assert_eq!(is_on(dir.path()), on, "{text}");
    }
}
