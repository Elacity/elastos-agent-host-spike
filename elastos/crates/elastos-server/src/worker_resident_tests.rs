//! Home's side of the pipe, against a worker that reads too little.
use super::*;
use elastos_common::worker_load::app::{pack, Ask, FromWorker};
use elastos_common::worker_load::read_frame;
use elastos_compute::providers::bus2_ui::Block;
use elastos_compute::providers::{ComponentProvider, WorkerStart};
use elastos_compute::{CapsuleHandle, ComputeProvider};
use std::sync::{Arc, Mutex};

/// An answer of many frames.
const LARGE: usize = 1 << 20;

/// A running app whose worker is this test: it holds Home's end of the bus.
async fn app() -> (ComponentProvider, CapsuleHandle, Pump) {
    let slot = Arc::new(Mutex::new(None));
    let taken = slot.clone();
    let provider = ComponentProvider::in_workers(Arc::new(move |_| {
        let taken = taken.clone();
        Box::pin(async move {
            let start: WorkerStart = Box::new(move |job| {
                Box::pin(async move {
                    let _ = job.ready.send(());
                    *taken.lock().unwrap() = Some(job.bus);
                    std::future::pending().await
                })
            });
            Ok(start)
        })
    }));
    provider.set_bus_hostcall_async(Arc::new(|_, _, _| {
        use base64::Engine;
        let large = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; LARGE]);
        let answer = serde_json::json!({"id": 1, "response": {"type": "resource_result",
            "audit": "read", "result": {"status": "ok", "data": {"content": {"b64": large}}}}});
        Box::pin(async move { Ok(answer.to_string()) })
    }));
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("pressed")).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let app = provider
        .load_admitted(b"app".to_vec(), manifest)
        .await
        .unwrap();
    provider
        .set_bridge_principal(&app.id, Some("person".into()))
        .await;
    provider.start(&app).await.unwrap();
    let bus = slot.lock().unwrap().take().unwrap();
    (provider, app, Pump::new(bus))
}

fn button(action: &str) -> Block {
    Block::Button {
        action: action.into(),
        spans: vec![],
        grant: None,
        disabled: false,
    }
}

/// The whole messages in what the worker was sent. None is cut off.
fn messages(frames: &[u8]) -> Vec<String> {
    let mut inbox = Assembly::default();
    let messages = bodies(frames)
        .iter()
        .filter_map(|body| inbox.push(body).unwrap())
        .map(|message| String::from_utf8_lossy(&message).into_owned())
        .collect();
    assert!(!inbox.is_partial());
    messages
}

fn bodies(mut frames: &[u8]) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| read_frame(&mut frames).unwrap()).collect()
}

/// The worker reads everything that waits for it.
fn read_all(pump: &mut Pump) {
    while let Some(len) = pump.writing().map(<[u8]>::len) {
        pump.written += len;
        pump.flushed();
    }
}

/// Home accepted both presses. Stop finds the first one half way to the pipe,
/// and the worker still gets both, in order.
#[tokio::test]
async fn a_press_that_waits_for_the_pipe_is_not_lost_to_stop() {
    let (provider, app, mut pump) = app().await;
    provider.testing_store_v2_frame(
        &app.id.0,
        Some("person"),
        vec![button("first"), button("second")],
    );
    let press =
        |action: &'static str| provider.press_v2_frame(Some("person"), &app.id.0, 1, action);
    press("first").await.unwrap();
    pump.next().await.unwrap();
    assert!(pump.writing().is_some_and(|frame| !frame.is_empty()));
    press("second").await.unwrap();

    let messages = messages(&pump.close());
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("first"), "{messages:?}");
    assert!(messages[1].contains("second"), "{messages:?}");
}

/// Stop finds a large answer in the middle, with a press behind it. The answer
/// is finished, so the press has its place. An answer not begun is dropped.
#[tokio::test]
async fn a_press_behind_a_half_sent_answer_is_not_lost_to_stop() {
    for frames_sent in [0, 1, 3] {
        for (cut, half) in [("before", 0), ("within", 10)] {
            let (provider, app, mut pump) = app().await;
            let provider = &provider;
            provider.testing_store_v2_frame(&app.id.0, Some("person"), vec![button("late")]);
            let message = pack(
                &FromWorker::<Block>::Ask {
                    id: 1,
                    ask: Ask::Invoke {
                        resource: "localhost://Users/self/large.bin".into(),
                        operation: "read".into(),
                        grant: Some("g".into()),
                        streamed: false,
                    },
                },
                format!(r#"{{"max_bytes":{LARGE}}}"#).as_bytes(),
            )
            .unwrap();
            let large = "localhost://Users/self/large.bin";
            provider
                .testing_hold_grant(&app.id, "g", large, "read")
                .await;
            let mut asked = vec![];
            append_frames(&mut asked, &message);
            for body in bodies(&asked) {
                pump.receive(&body, false).unwrap();
            }
            pump.next().await.unwrap();
            let mut sent = vec![];
            for _ in 0..frames_sent {
                sent.extend_from_slice(pump.writing().unwrap());
                pump.written = pump.frame.len();
                pump.flushed();
            }
            sent.extend_from_slice(&pump.writing().unwrap()[..half]);
            pump.written = half;
            let press = provider.press_v2_frame(Some("person"), &app.id.0, 1, "late");
            press.await.unwrap();

            sent.extend(pump.close());
            let got = messages(&sent);
            let answered = usize::from(frames_sent > 0 || half > 0);
            assert_eq!(got.len(), answered + 1, "{frames_sent} {cut}");
            assert!(got[answered].contains("late"), "{frames_sent} {cut}");
            assert!(answered == 0 || got[0].ends_with(&"x".repeat(LARGE)));
        }
    }
}

/// A worker that takes one frame now and then cannot hold a message for ever.
#[tokio::test]
async fn a_message_must_be_read_by_its_time() {
    let (provider, app, mut pump) = app().await;
    provider.testing_store_v2_frame(&app.id.0, Some("person"), vec![button("only")]);
    let press = provider.press_v2_frame(Some("person"), &app.id.0, 1, "only");
    press.await.unwrap();
    pump.next().await.unwrap();
    tokio::time::pause();
    tokio::time::advance(UNREAD - SECOND).await;
    assert!(pump.writing().is_some());
    let left = pump.until.unwrap() - Instant::now();
    assert!(left <= SECOND, "{left:?}");
}

/// Each refused call is answered at once. A worker that asks and does not read
/// is ended; one that reads can ask for as long as it runs.
#[tokio::test]
async fn unread_answers_count_as_open_calls() {
    let (_provider, _app, mut pump) = app().await;
    let mut id = 0;
    let mut ask = |pump: &mut Pump| {
        id += 1;
        let ask = Ask::<Block>::Request {
            resource: String::new(),
            actions: vec![],
            reason: String::new(),
        };
        let message = pack(&FromWorker::Ask { id, ask }, &[]).unwrap();
        let mut frames = vec![];
        append_frames(&mut frames, &message);
        bodies(&frames)
            .iter()
            .try_for_each(|body| pump.receive(body, false))
    };
    for _ in 0..4 * MAX_CALLS {
        ask(&mut pump).unwrap();
        pump.next().await.unwrap();
        read_all(&mut pump);
    }
    let mut accepted = 0;
    while ask(&mut pump).is_ok() {
        accepted += 1;
        assert!(accepted <= MAX_CALLS + 2, "answers pile up in Home");
        pump.next().await.unwrap();
    }
    assert!(accepted >= MAX_CALLS, "{accepted}");
}
