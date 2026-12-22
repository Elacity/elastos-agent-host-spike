//! Home's side of the pipe, against a worker that reads too little.
use super::*;
use elastos_common::worker_load::app::{pack, Ask, FromWorker};
use elastos_common::worker_load::read_frame;
use elastos_compute::providers::bus2_ui::Block;
use elastos_compute::providers::{ComponentProvider, WorkerStart};
use elastos_compute::{CapsuleHandle, ComputeProvider};
use std::sync::{Arc, Mutex};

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
    let button = |action: &str| Block::Button {
        action: action.into(),
        spans: vec![],
        grant: None,
        disabled: false,
    };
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

    let mut inbox = Assembly::default();
    let messages: Vec<_> = bodies(&pump.close())
        .iter()
        .filter_map(|body| inbox.push(body).unwrap())
        .map(|message| String::from_utf8_lossy(&message).into_owned())
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("first"), "{messages:?}");
    assert!(messages[1].contains("second"), "{messages:?}");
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
