//! Bob's Home stops and starts again between the moment it tells Alice's Home
//! that a message is delivered and the moment Bob's app is finished with it.

use super::*;
use futures_util::FutureExt;

/// Bob's Home ends, and a new one starts on the same folder. Alice's goes on.
async fn again<'a>(alice: &Running<'_>, bob: Running<'a>) -> Running<'a> {
    let home = bob.home;
    *alice.out.to.lock().unwrap() = None;
    *bob.out.to.lock().unwrap() = None;
    let before = Arc::downgrade(&bob.direct.inner);
    drop(bob);
    let bob = started(home).await;
    assert!(!std::ptr::eq(
        before.as_ptr(),
        Arc::as_ptr(&bob.direct.inner)
    ));
    *alice.out.to.lock().unwrap() = Some(bob.direct.clone());
    *bob.out.to.lock().unwrap() = Some(alice.direct.clone());
    bob
}

async fn twice<'a>(alice: &Running<'_>, bob: Running<'a>) -> Running<'a> {
    let bob = again(alice, bob).await;
    again(alice, bob).await
}

fn delivered() -> Value {
    json!({"state": "delivered"})
}

fn ids(events: &[Value]) -> Vec<String> {
    let id = |event: &Value| event["message_id"].as_str().unwrap().to_string();
    events.iter().map(id).collect()
}

async fn sends_all(alice: &Running<'_>, to: &Value, all: &[&str]) {
    for id in all {
        assert_eq!(alice.sends("chat", to, id).await["status"], "ok");
    }
    alice.rests().await;
}

async fn all_delivered(alice: &Running<'_>, all: &[&str]) {
    alice.tries_again().await;
    for id in all {
        assert_eq!(alice.became("chat", id).await, delivered(), "{id}");
    }
}

/// How far Bob's app came before his Home stopped.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Came {
    /// Nobody opened the app.
    Closed,
    /// The app is open and may read, and has not asked yet.
    Open,
    /// The app holds the first message.
    Holds,
    /// The app is finished with the first message and holds the next one.
    Finished,
}

/// Alice's app goes on hearing "delivered", and Bob's app gets each message
/// once, at whichever step between the delivery and the end of its collection
/// his Home stops, also twice.
#[tokio::test]
async fn a_delivered_message_comes_once_after_a_start_at_each_step_of_its_collection() {
    for came in [Came::Closed, Came::Open, Came::Holds, Came::Finished] {
        for all in [&["m-1"][..], &["m-1", "m-2", "m-3"][..]] {
            let (_root, a, b) = friends().await;
            let (alice, mut bob) = both(&a, &b).await;
            let to_bob = alice.knows("chat", &b).await;
            sends_all(&alice, &to_bob, all).await;
            all_delivered(&alice, all).await;
            let launch = format!("restart-{came:?}-{}", all.len());
            let mut left = all;
            match came {
                Came::Closed => {}
                Came::Open => may_read(&launch),
                Came::Holds | Came::Finished => {
                    let first = bob.next("reader", &launch, None).await;
                    assert_eq!(first["data"]["message_id"], "m-1");
                    if came == Came::Finished {
                        let loan = first["data"]["loan"].as_u64();
                        bob.next("reader", &launch, loan).await;
                        left = &all[1..];
                    }
                }
            }
            closes(&launch);
            for start in 1..=2 {
                bob = again(&alice, bob).await;
                all_delivered(&alice, all).await;
                let said = alice.out.said.lock().unwrap().len();
                assert_eq!(said, all.len(), "{came:?}, start {start}");
            }
            let got = bob.empties("reader", &format!("{launch}-after")).await;
            assert_eq!(ids(&got), left, "{came:?}");
            for event in &got {
                let id = event["message_id"].as_str().unwrap();
                assert_eq!(event["body"], format!("words of {id}"));
                assert_eq!(event["name"], "Alice");
            }
            let bob = twice(&alice, bob).await;
            let more = bob.empties("reader", &format!("{launch}-later")).await;
            assert!(more.is_empty(), "{came:?}: {more:?}");
            all_delivered(&alice, all).await;
        }
    }
}

/// The answer to a delivery is lost. Bob's Home starts again, and Alice's sends
/// the message again. Bob's app gets it once, also when it was finished with it
/// before the message came again.
#[tokio::test]
async fn a_lost_answer_and_a_new_start_bring_no_second_message() {
    for came in [Came::Closed, Came::Holds, Came::Finished] {
        let (_root, a, b) = friends().await;
        let (alice, bob) = both(&a, &b).await;
        let to_bob = alice.knows("chat", &b).await;
        alice.is(Way::AnswerIsLost);
        let all = ["m-1", "m-2"];
        sends_all(&alice, &to_bob, &all).await;
        assert_eq!(alice.became("chat", "m-1").await, waiting());
        let launch = format!("lost-{came:?}");
        let mut left = &all[..];
        if came != Came::Closed {
            let first = bob.next("reader", &launch, None).await;
            assert_eq!(first["data"]["message_id"], "m-1");
            if came == Came::Finished {
                let loan = first["data"]["loan"].as_u64();
                let next = bob.next("reader", &launch, loan).await;
                assert_eq!(next["status"], "empty");
                left = &all[1..];
            }
            closes(&launch);
        }
        let bob = twice(&alice, bob).await;
        alice.tries_again().await;
        assert_eq!(alice.became("chat", "m-1").await, waiting());
        let bob = twice(&alice, bob).await;
        alice.out.said.lock().unwrap().clear();
        alice.is(Way::Open);
        all_delivered(&alice, &all).await;
        let said = alice.out.said.lock().unwrap().clone();
        assert_eq!(said, ["app_deliver m-1", "app_deliver m-2"]);
        let bob = twice(&alice, bob).await;
        let got = bob.empties("reader", &format!("{launch}-after")).await;
        assert_eq!(ids(&got), left, "{came:?}");
        all_delivered(&alice, &all).await;
    }
}

/// Bob's Home stops at each step on its disk while his app asks for a message
/// for the first time after a start, and while it is finished with one. What
/// the app was not finished with comes once afterwards.
#[tokio::test]
async fn a_stop_at_each_step_of_asking_for_a_message_brings_it_once() {
    let (_root, a, b) = friends().await;
    let (alice, mut bob) = both(&a, &b).await;
    let to_bob = alice.knows("chat", &b).await;
    for finishing in [false, true] {
        for steps in 0.. {
            assert!(steps < 40, "asking for a message never ends");
            let [first, second] =
                ["first", "second"].map(|what| format!("{what}-{steps}-{finishing}"));
            let all = [first.as_str(), second.as_str()];
            sends_all(&alice, &to_bob, &all).await;
            all_delivered(&alice, &all).await;
            let launch = format!("asking-{steps}-{finishing}");
            let mut had = None;
            if finishing {
                had = bob.next("reader", &launch, None).await["data"]["loan"].as_u64();
            } else {
                bob = again(&alice, bob).await;
            }
            let mut answer = Value::Null;
            let whole = stop_after(steps, || {
                answer = bob.next("reader", &launch, had).now_or_never().unwrap();
            })
            .is_some();
            closes(&launch);
            bob = twice(&alice, bob).await;
            let got = ids(&bob.empties("reader", &format!("{launch}-after")).await);
            let (both, rest) = (vec![first.clone(), second.clone()], vec![second.clone()]);
            match (finishing, answer["status"] == "ok") {
                (false, _) => assert_eq!(got, both, "step {steps}"),
                (true, true) => {
                    assert_eq!(answer["data"]["message_id"], second);
                    assert_eq!(got, rest, "step {steps}");
                }
                (true, false) => assert!(got == both || got == rest, "step {steps}: {got:?}"),
            }
            all_delivered(&alice, &all).await;
            if whole {
                assert_eq!(answer["status"], "ok");
                assert!(steps >= 1, "asked after {steps} steps on the disk");
                break;
            }
        }
    }
}

/// The first message that an app of Bob's ever asks for makes the names of his
/// conversations. A stop at each step of that keeps the message, once.
#[tokio::test]
async fn a_stop_while_the_first_conversation_is_named_brings_the_message_once() {
    for steps in 0.. {
        assert!(steps < 40, "naming a conversation never ends");
        let (_root, a, b) = friends().await;
        let (alice, bob) = both(&a, &b).await;
        let to_bob = alice.knows("chat", &b).await;
        sends_all(&alice, &to_bob, &["m-1", "m-2"]).await;
        let launch = format!("naming-{steps}");
        let mut answer = Value::Null;
        let whole = stop_after(steps, || {
            answer = bob.next("reader", &launch, None).now_or_never().unwrap();
        })
        .is_some();
        closes(&launch);
        let bob = twice(&alice, bob).await;
        let got = bob.empties("reader", &format!("{launch}-after")).await;
        assert_eq!(ids(&got), ["m-1", "m-2"], "step {steps}");
        assert_eq!(got[0]["from"], got[1]["from"]);
        if answer["status"] == "ok" {
            assert_eq!(got[0]["from"], answer["data"]["from"]);
        }
        all_delivered(&alice, &["m-1", "m-2"]).await;
        if whole {
            assert_eq!(answer["status"], "ok");
            assert!(steps >= 4, "named after {steps} steps on the disk");
            break;
        }
    }
}
