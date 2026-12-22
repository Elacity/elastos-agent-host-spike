#![cfg(all(feature = "prototype-agents", target_os = "macos"))]
//! The hosted rows reach the egress broker through the production model spawn.
//! `spawn_confined_model` starts the existing hosted-effect probe as a real
//! child and stores that child's pid and birth. `from_io` is not used here,
//! and this file does not name the test process.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::test_support::HeavyTestPermit;
use elastos_runtime::provider::bridge::{
    BridgeError, ProviderConfig, ProviderRequest, ProviderResponse,
};
use elastos_runtime::provider::{CheckedExecutable, ProviderBridge, ProviderError};

use super::{create_grant_after_decision, egress_scope, resolve_effect, EffectRequest};

fn hosted_text_effect(
    data_dir: &Path,
    offer_id: &str,
    run_id: &str,
    request_id: &str,
) -> anyhow::Result<EffectRequest> {
    let offers = super::load_model_provider_operator_offers(data_dir)?;
    let offer = offers
        .iter()
        .find(|offer| offer["id"] == offer_id)
        .ok_or_else(|| anyhow::anyhow!("hosted offer unavailable"))?;
    let model = offer["adapter"]["model"].as_str().unwrap_or_default();
    let limit = offer["policy"]["inline_output_bytes_limit"]
        .as_u64()
        .unwrap_or(0);
    let body = serde_json::json!({
        "model": model,
        "max_tokens": (limit / 4).max(1),
        "messages": [{"role": "user", "content": "hi"}],
    });
    Ok(EffectRequest {
        offer_id: offer_id.to_string(),
        effect: "text".to_string(),
        run_id: run_id.to_string(),
        request_id: request_id.to_string(),
        job_id: None,
        method: reqwest::Method::POST,
        body: serde_json::to_vec(&body)?,
    })
}

pub(crate) fn approve_hosted_text_for_test(
    data_dir: &Path,
    offer_id: &str,
    run_id: &str,
    request_id: &str,
    owner_proof: &str,
) -> anyhow::Result<String> {
    crate::carrier_www::set_policy(data_dir, true, Some(vec!["127.0.0.1".into()]))?;
    let request = hosted_text_effect(data_dir, offer_id, run_id, request_id)?;
    let destination = resolve_effect(data_dir, &request)?;
    let scope = egress_scope(offer_id, "text", "POST", &destination)?;
    let id = super::model_provider_egress_decision::request(data_dir, &scope, None)?;
    super::model_provider_egress_decision::approve(data_dir, &id, owner_proof)?;
    create_grant_after_decision(
        data_dir,
        offer_id,
        "text",
        "POST",
        &destination,
        None,
        Some((run_id, request_id)),
    )?;
    Ok(id)
}

pub(crate) fn end_hosted_decision_for_test(
    data_dir: &Path,
    id: &str,
    owner_proof: &str,
) -> anyhow::Result<()> {
    super::model_provider_egress_decision::end_decision(data_dir, id, owner_proof)
}

fn compile_hosted_probe(base: &Path) -> anyhow::Result<std::path::PathBuf> {
    let source = base.join("hosted-effect-probe.c");
    std::fs::write(
        &source,
        include_str!("../../../tests/fixtures/hosted_effect_probe.c"),
    )?;
    let binary = base.join("hosted-effect-probe");
    let status = std::process::Command::new("/usr/bin/clang")
        .args(["-O2", "-Wall", "-Wextra", "-o"])
        .arg(&binary)
        .arg(&source)
        .status()?;
    if !status.success() {
        anyhow::bail!("hosted-effect probe did not compile");
    }
    Ok(binary)
}

// The 120 s row deadline covers launch and forwarding under load. The bridge
// keeps its own 10 s init and 30 s request deadlines. Cleanup runs afterwards.
pub(crate) const HOSTED_ROW_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) struct HostedBroker {
    operation: &'static str,
    bridge: Option<Arc<ProviderBridge>>,
    spawn_slot: Option<tokio::sync::MutexGuard<'static, ()>>,
}

impl HostedBroker {
    fn finish_spawn(&mut self) {
        drop(self.spawn_slot.take());
    }
}

pub(crate) async fn with_hosted_broker_timeout<T>(
    budget: Duration,
    prepare: impl FnOnce() -> anyhow::Result<T>,
    forward: impl AsyncFnOnce(&HeavyTestPermit, T, &mut HostedBroker) -> anyhow::Result<String>,
) -> Result<String, ProviderError> {
    static SPAWN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    with_spawn_slot(&SPAWN, budget, prepare, forward).await
}

async fn with_spawn_slot<T>(
    slot: &'static tokio::sync::Mutex<()>,
    budget: Duration,
    prepare: impl FnOnce() -> anyhow::Result<T>,
    forward: impl AsyncFnOnce(&HeavyTestPermit, T, &mut HostedBroker) -> anyhow::Result<String>,
) -> Result<String, ProviderError> {
    let thread = std::thread::current();
    let row = thread.name().unwrap_or("hosted agent");
    // Only log fixed operation names. Provider errors can include request data.
    let failed = |operation: &str| {
        eprintln!("{row}: {operation} failed");
        ProviderError::Provider(format!("hosted {operation} failed"))
    };
    let waiting = std::time::Instant::now();
    let heavy = crate::test_support::enter_heavy_test().await;
    eprintln!("{row}: acquired heavy permit after {:?}", waiting.elapsed());
    let probe = prepare().map_err(|_| failed("probe compilation"))?;
    // Take the heavy permit first, then the hosted spawn slot. Neither wait
    // spends the row budget. Only launches compete for this slot.
    let mut broker = HostedBroker {
        operation: "confined model spawn",
        bridge: None,
        spawn_slot: Some(slot.lock().await),
    };
    let result = tokio::time::timeout(budget, forward(&heavy, probe, &mut broker)).await;
    // Drop the spawn slot before cleanup. A fixture that already released it
    // is a no-op. Inner deadlines stay 10 s init and 30 s request. The outer
    // row budget is 120 s. Lock order is the heavy permit, then the spawn slot.
    broker.finish_spawn();
    if let Some(bridge) = broker.bridge {
        if bridge.shutdown().await.is_err() {
            eprintln!("{row}: provider cleanup failed");
        }
    }
    result
        .map_err(|_| {
            eprintln!("{row}: timed out during {}", broker.operation);
            ProviderError::Provider("hosted broker timed out".to_string())
        })?
        .map_err(|_| failed(broker.operation))
}

#[tokio::test(start_paused = true)]
async fn hosted_row_allows_a_slow_spawn_but_bounds_a_stall() {
    let reply = with_hosted_broker_timeout(
        HOSTED_ROW_TIMEOUT,
        || Ok(()),
        async |_, (), _| {
            tokio::time::sleep(Duration::from_secs(21)).await;
            Ok("ready".to_owned())
        },
    )
    .await;
    assert!(matches!(&reply, Ok(value) if value == "ready"), "{reply:?}");

    let stalled = with_hosted_broker_timeout(
        HOSTED_ROW_TIMEOUT,
        || Ok(()),
        async |_, (), _| {
            tokio::time::sleep(Duration::from_secs(121)).await;
            Ok("late".to_owned())
        },
    )
    .await;
    assert!(matches!(
        stalled,
        Err(ProviderError::Provider(message)) if message == "hosted broker timed out"
    ));
}

#[tokio::test(start_paused = true)]
async fn hosted_row_spawns_do_not_overlap() {
    // Both calls reuse this thread's permit, even if other rows fill the gate.
    let _permit = crate::test_support::enter_heavy_test().await;
    let spawning = std::sync::atomic::AtomicBool::new(false);
    let run = || {
        with_hosted_broker_timeout(
            HOSTED_ROW_TIMEOUT,
            || Ok(()),
            async |_, (), _| {
                use std::sync::atomic::Ordering;
                assert!(!spawning.swap(true, Ordering::SeqCst), "overlapping spawns");
                tokio::time::sleep(Duration::from_secs(1)).await;
                spawning.store(false, Ordering::SeqCst);
                Ok("ready".to_owned())
            },
        )
    };
    let (first, second) = tokio::join!(run(), run());
    assert_eq!(first.unwrap(), "ready");
    assert_eq!(second.unwrap(), "ready");
}

#[tokio::test(start_paused = true)]
async fn hosted_row_wait_excludes_spawn_queue_and_forwarding_can_overlap() {
    // An unrelated executor could hold the shared slot while this paused
    // clock jumps to the first call's deadline. Keep both waiters local.
    static SLOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _permit = crate::test_support::enter_heavy_test().await;
    let forwarding = tokio::sync::Barrier::new(2);
    let first = with_spawn_slot(
        &SLOT,
        HOSTED_ROW_TIMEOUT,
        || Ok(()),
        async |_, (), broker| {
            tokio::time::sleep(Duration::from_secs(2)).await;
            broker.finish_spawn();
            forwarding.wait().await;
            Ok("first".to_owned())
        },
    );
    let second = with_spawn_slot(
        &SLOT,
        Duration::from_secs(1),
        || Ok(()),
        async |_, (), broker| {
            broker.finish_spawn();
            forwarding.wait().await;
            Ok("second".to_owned())
        },
    );
    let (first, second) = tokio::join!(biased; first, second);
    assert_eq!(first.unwrap(), "first");
    assert_eq!(second.unwrap(), "second");
}

#[tokio::test(start_paused = true)]
async fn hosted_broker_timeout_starts_after_the_heavy_permit() {
    // Each thread gets its own slot. A second entry on one thread reuses it.
    fn hold_permit() -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (ready, acquired) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _permit = crate::test_support::enter_heavy_test_blocking();
            ready.send(()).unwrap();
            let _ = held.recv();
        });
        acquired.recv().unwrap();
        (release, holder)
    }

    let (first, first_thread) = hold_permit();
    let (second, second_thread) = hold_permit();
    let budget = Duration::from_millis(250);
    let started = tokio::time::Instant::now();
    let broker = with_hosted_broker_timeout(
        budget,
        || Ok(()),
        async |_, (), _| {
            assert!(
                started.elapsed() > budget,
                "broker ran before a permit was released"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
            Ok("HTTP/1.1 200 OK".to_owned())
        },
    );
    let (reply, ()) = tokio::join!(biased; broker, async move {
        tokio::time::sleep(budget * 2).await;
        drop(first);
    });
    drop(second);
    first_thread.join().unwrap();
    second_thread.join().unwrap();
    assert_eq!(reply.unwrap(), "HTTP/1.1 200 OK");
}

pub(crate) fn prepare_hosted_probe(
    dir: &Path,
) -> anyhow::Result<(CheckedExecutable, ProviderConfig)> {
    let base = dir.canonicalize()?;
    let binary = compile_hosted_probe(&base)?;
    let journal = base.join("providers/model-provider/journal");
    let config = ProviderConfig {
        base_path: base.to_string_lossy().into_owned(),
        extra: serde_json::json!({
            "offers": [],
            "journal_dir": journal,
            "runtime_provider_authority": super::probe_authority(),
        }),
        ..Default::default()
    };
    let checked = crate::test_support::fixture_executable(&binary);
    Ok((checked, config))
}

/// Sends one hosted effect through the production confined model spawn.
/// The returned text is the broker reply the child read.
pub(crate) async fn forward_hosted_text_for_test(
    heavy: &HeavyTestPermit,
    (checked, config): (CheckedExecutable, ProviderConfig),
    broker: &mut HostedBroker,
    dir: &Arc<tempfile::TempDir>,
    runs_create: &serde_json::Value,
    run_id: &str,
    request_id: &str,
) -> anyhow::Result<String> {
    let data_dir = dir.path();
    let mut attempts = 0u32;
    let spawned = loop {
        match crate::test_support::on_provider_runtime(ProviderBridge::spawn_confined_model(
            &checked,
            config.clone(),
        ))
        .await
        {
            Err(BridgeError::Spawn(error))
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 40 =>
            {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            other => break other,
        }
    };
    broker.finish_spawn();
    let (bridge, _, _, confined_config, listener) =
        spawned.map_err(|err| anyhow::anyhow!("confined model spawn failed: {err}"))?;
    let bridge = Arc::new(bridge);
    broker.bridge = Some(bridge.clone());
    let settling = bridge.clone();
    // Admission covers cleanup even when the timed future is cancelled.
    heavy.keep_until_released(dir.clone());
    let cleanup_row = std::thread::current()
        .name()
        .unwrap_or("hosted agent")
        .to_owned();
    heavy.on_release(async move {
        assert!(
            settling.shutdown().await.is_ok(),
            "{cleanup_row}: provider cleanup failed"
        );
    });
    broker.operation = "broker start";
    super::start(listener, bridge.clone(), data_dir.to_path_buf())?;
    broker.operation = "probe runs_create";
    bridge.send_raw(runs_create).await?;
    broker.operation = "effect preparation";
    let offer_id = runs_create["offer_id"].as_str().unwrap_or("");
    let effect = hosted_text_effect(data_dir, offer_id, run_id, request_id)?;
    let mut body: serde_json::Value = serde_json::from_slice(&effect.body)?;
    body["stream"] = serde_json::json!(true);
    broker.operation = "hosted socket lookup";
    let hosted_socket = confined_config.extra["runtime_hosted_socket"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("hosted socket was not recorded"))?;
    let path = format!(
        "{hosted_socket}|{offer_id}|{run_id}|{request_id}|{}",
        hex::encode(serde_json::to_vec(&body)?)
    );
    broker.operation = "probe request";
    let response = bridge
        .request(ProviderRequest::Exists {
            path,
            token: String::new(),
        })
        .await?;
    broker.operation = "probe reply decoding";
    let ProviderResponse::Ok { data: Some(data) } = response else {
        anyhow::bail!("hosted probe returned no reply");
    };
    let reply_hex = data["http_reply"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("hosted probe reply missing"))?;
    let bytes = hex::decode(reply_hex).map_err(|err| anyhow::anyhow!("{err}"))?;
    let reply = String::from_utf8_lossy(&bytes).into_owned();
    if !reply.starts_with(
        data["http_status"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("hosted probe status missing"))?,
    ) {
        anyhow::bail!("hosted probe status does not match the broker reply");
    }
    Ok(reply)
}

#[tokio::test]
async fn s3_h_hosted_literal_listener_registry_and_refresh_forward() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = tempfile::tempdir_in("/private/tmp").unwrap();
    let base = root.path().canonicalize().unwrap();
    let binary = compile_hosted_probe(&base).unwrap();
    let checked = crate::test_support::fixture_executable(&binary);
    let config = ProviderConfig {
        base_path: base.to_string_lossy().into_owned(),
        extra: serde_json::json!({"offers": [], "journal_dir": base.join("providers/model-provider/journal"), "runtime_provider_authority": super::probe_authority()}),
        ..Default::default()
    };
    let (bridge, sockets, vacant, mut config, listener) =
        ProviderBridge::spawn_confined_model(&checked, config)
            .await
            .unwrap();
    let literal = config.extra["runtime_hosted_socket"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        listener.local_addr().unwrap().as_pathname(),
        Some(Path::new(&literal))
    );
    let registry = elastos_runtime::provider::ProviderRegistry::new();
    registry.set_local_model_sockets(sockets, vacant).await;
    registry.set_hosted_model_socket(literal.clone()).await;
    bridge.register_local_model_ownership(&registry).await;
    let responder = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let mut body = [0; 2];
            stream.read_exact(&mut body).await.unwrap();
            assert_eq!(&body, b"{}");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nanswer")
                .await
                .unwrap();
        }
    });
    for refresh in [false, true] {
        if refresh {
            config.extra["runtime_hosted_socket"] = serde_json::Value::Null;
            registry
                .apply_local_model_sockets(&mut config)
                .await
                .unwrap();
            assert_eq!(config.extra["runtime_hosted_socket"], literal);
            assert!(matches!(
                bridge
                    .request(ProviderRequest::Init {
                        config: config.clone()
                    })
                    .await
                    .unwrap(),
                ProviderResponse::Ok { .. }
            ));
        }
        let response = bridge
            .request(ProviderRequest::Exists {
                path: format!("{literal}|offer|run|request|7b7d"),
                token: String::new(),
            })
            .await
            .unwrap();
        let ProviderResponse::Ok { data: Some(data) } = response else {
            panic!("hosted answer missing");
        };
        assert_eq!(
            hex::decode(data["http_reply"].as_str().unwrap()).unwrap(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nanswer"
        );
    }
    bridge.shutdown().await.unwrap();
    responder.await.unwrap();
}
