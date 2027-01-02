use super::*;
use elastos_common::test_process::TestCommand as _;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
// Seatbelt publishes the checked image at exec, before dyld enters main.
// Parallel macOS launches do not bind inside 1000 ms, and the process is
// still that engine. This budget covers that startup. Linux static exec
// keeps one second. Reap limits stay 50 ms and 5 s.
#[cfg(target_os = "macos")]
const HEALTH_MS: u64 = 30_000;
#[cfg(not(target_os = "macos"))]
const HEALTH_MS: u64 = 1_000;
#[cfg(target_os = "macos")]
const START_WAIT: Duration = Duration::from_secs(60);
#[cfg(not(target_os = "macos"))]
const START_WAIT: Duration = Duration::from_secs(5);
#[cfg(target_os = "macos")]
const FIXTURE_READY: Duration = Duration::from_secs(60);
#[cfg(not(target_os = "macos"))]
const FIXTURE_READY: Duration = Duration::from_secs(30);
fn ample_memory(
) -> Result<elastos_common::local_engine::HostMemory, elastos_common::local_engine::LocalLlamaFault>
{
    Ok(elastos_common::local_engine::HostMemory {
        total: 8 << 30,
        available: 6 << 30,
        pressure: elastos_common::local_engine::MemoryPressure::NotReported,
    })
}

/// A machine that is not a virtual Mac, with this much memory.
fn plain(memory: elastos_common::local_engine::HostMemoryReader) -> EngineHost {
    EngineHost {
        memory,
        virtual_mac: || false,
        graphics: || None,
    }
}

pub(in crate::provider) fn authority() -> ProviderAuthority {
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../capsules/model-provider/capsule.json"
    )))
    .unwrap();
    manifest.authority.unwrap()
}
fn digest(path: &std::path::Path) -> String {
    format!(
        "sha256:{}",
        hex::encode(Sha256::digest(fs::read(path).unwrap()))
    )
}
fn weight() -> Vec<u8> {
    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(7u64.to_le_bytes());
    string(&mut out, "general.architecture");
    out.extend(8u32.to_le_bytes());
    string(&mut out, "llama");
    for (key, value) in [
        ("block_count", 1u32),
        ("embedding_length", 64),
        ("attention.head_count", 1),
        ("attention.head_count_kv", 1),
        ("feed_forward_length", 64),
    ] {
        string(&mut out, &format!("llama.{key}"));
        out.extend(4u32.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    string(&mut out, "tokenizer.ggml.tokens");
    out.extend(9u32.to_le_bytes());
    out.extend(8u32.to_le_bytes());
    out.extend(1u64.to_le_bytes());
    string(&mut out, "t");
    out
}
pub(in crate::provider) struct Fixture {
    _root: tempfile::TempDir,
    pub(in crate::provider) config: ProviderConfig,
}
impl Fixture {
    pub(in crate::provider) fn new() -> Self {
        Self::with_dynamic_libraries(false)
    }
    fn with_dynamic_libraries(dynamic: bool) -> Self {
        Self::with_bundle(dynamic, false)
    }
    fn with_bundle(dynamic: bool, bundled: bool) -> Self {
        Self::build(dynamic, bundled, 0, false, false)
    }
    fn with_cold_delay(ms: u64) -> Self {
        Self::build(false, false, ms, false, false)
    }
    fn with_cold_hold() -> Self {
        Self::build(false, false, 0, true, false)
    }
    #[cfg(target_os = "linux")]
    fn with_startup_witness() -> Self {
        Self::build(false, false, 0, false, true)
    }
    fn build(
        dynamic: bool,
        bundled: bool,
        cold_delay_ms: u64,
        cold_hold: bool,
        start_witness: bool,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let probe = if dynamic {
            include_str!("engine_owner_probe.c")
        } else {
            include_str!("engine_owner_probe_linux.c")
        };
        #[cfg(not(target_os = "linux"))]
        let probe = include_str!("engine_owner_probe.c");
        Self::build_with_probe(
            dynamic,
            bundled,
            cold_delay_ms,
            cold_hold,
            start_witness,
            probe,
        )
    }
    fn build_with_probe(
        dynamic: bool,
        bundled: bool,
        cold_delay_ms: u64,
        cold_hold: bool,
        start_witness: bool,
        probe: &str,
    ) -> Self {
        let root = match std::env::var_os("ELASTOS_S3_OWNER_RECEIPT") {
            Some(receipt) => {
                tempfile::tempdir_in(std::path::Path::new(&receipt).parent().unwrap()).unwrap()
            }
            None => tempfile::tempdir_in("/private/tmp")
                .or_else(|_| tempfile::tempdir_in("/tmp"))
                .unwrap(),
        };
        let base = root
            .path()
            .join("Users/alice/Library/Application Support/elastos");
        fs::create_dir_all(&base).unwrap();
        let base = fs::canonicalize(base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let bundle = base.join("libexec/engine-bundle");
        fs::create_dir_all(&bundle).unwrap();
        let source = bundle.join("engine.c");
        let probe = if bundled {
            probe.replace("int main(int argc, char **argv) {", "extern int probe_value(void);\nint main(int argc, char **argv) { if (probe_value() != 42) return 89;")
        } else {
            probe.to_string()
        };
        fs::write(&source, probe).unwrap();
        for relative in [
            "providers",
            "providers/model-provider",
            "providers/model-provider/journal",
        ] {
            let path = base.join(relative);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(
            base.join("providers/model-provider/journal/canary"),
            b"journal",
        )
        .unwrap();
        fs::write(base.join("b.gguf"), weight()).unwrap();
        fs::set_permissions(base.join("b.gguf"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::create_dir(base.join("bind-b")).unwrap();
        let engine = bundle.join("engine");
        let compiler = || std::process::Command::new("cc");
        #[cfg(target_os = "macos")]
        let (library_name, alias) = ("libprobe.0.1.dylib", "libprobe.0.dylib");
        #[cfg(not(target_os = "macos"))]
        let (library_name, alias) = ("libprobe.so.0.1", "libprobe.so.0");
        if bundled {
            let library_source = bundle.join("probe.c");
            fs::write(&library_source, "int probe_value(void) { return 42; }\n").unwrap();
            let mut build = compiler();
            #[cfg(target_os = "macos")]
            build.args(["-dynamiclib", "-Wl,-install_name,@rpath/libprobe.0.dylib"]);
            #[cfg(not(target_os = "macos"))]
            build.args(["-shared", "-fPIC", "-Wl,-soname,libprobe.so.0"]);
            let output = build
                .arg(&library_source)
                .arg("-o")
                .arg(bundle.join(library_name))
                .test_output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            fs::remove_file(library_source).unwrap();
            std::os::unix::fs::symlink(library_name, bundle.join(alias)).unwrap();
        }
        let mut compiler = compiler();
        #[cfg(target_os = "linux")]
        if start_witness {
            compiler.arg(r#"-DENGINE_START_WITNESS="ENGINE_STARTED\n""#);
        }
        if cold_hold {
            compiler.arg("-DCOLD_HOLD");
        }
        if cold_delay_ms > 0 {
            compiler.arg(format!("-DCOLD_DELAY_MS={cold_delay_ms}"));
        }
        if bundled {
            #[cfg(target_os = "linux")]
            compiler.arg("-Wl,--no-as-needed");
            compiler.arg(bundle.join(alias));
            #[cfg(target_os = "macos")]
            compiler.arg("-Wl,-rpath,@executable_path");
        }
        #[cfg(target_os = "linux")]
        if !dynamic {
            compiler.args([
                "-nostdlib",
                "-static",
                "-no-pie",
                "-ffreestanding",
                "-Wl,-e,_start",
                "-fno-stack-protector",
                "-fno-builtin",
            ]);
        } else {
            compiler.args(["-pthread", "-Wl,--no-as-needed", "-lstdc++"]);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (dynamic, start_witness);
        let output = compiler
            .args(["-D_GNU_SOURCE", "-O2"])
            .arg(format!(
                "-DOTHER_WEIGHT={}",
                serde_json::to_string(base.join("b.gguf").to_str().unwrap()).unwrap()
            ))
            .arg(format!(
                "-DJOURNAL={}",
                serde_json::to_string(
                    base.join("providers/model-provider/journal/canary")
                        .to_str()
                        .unwrap()
                )
                .unwrap()
            ))
            .arg(format!(
                "-DOTHER_BIND={}",
                serde_json::to_string(base.join("bind-b/other.sock").to_str().unwrap()).unwrap()
            ))
            .arg(format!(
                "-DOUTSIDE_CONNECT={}",
                serde_json::to_string(base.join("bind-b/outside.sock").to_str().unwrap()).unwrap()
            ))
            .arg(&source)
            .arg("-o")
            .arg(&engine)
            .test_output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::remove_file(source).unwrap();
        fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(bundle.join("licenses/vendor")).unwrap();
        let license = bundle.join("licenses/vendor/LICENSE");
        fs::write(&license, b"Upstream license text").unwrap();
        fs::set_permissions(&license, fs::Permissions::from_mode(0o600)).unwrap();
        let receipt = bundle.join(".elastos-engine.json");
        let mut library_entries = vec![
            serde_json::json!({"path":"engine","type":"file","sha256":digest(&engine)}),
            serde_json::json!({"path":"licenses/vendor/LICENSE","type":"file","sha256":digest(&license)}),
        ];
        if bundled {
            library_entries.push(serde_json::json!({"path":library_name,"type":"file","sha256":digest(&bundle.join(library_name))}));
            library_entries
                .push(serde_json::json!({"path":alias,"type":"symlink","target":library_name}));
        }
        fs::write(&receipt, serde_json::to_vec(&serde_json::json!({"schema":"elastos.local-model-engine/v2", "entries":library_entries})).unwrap()).unwrap();
        fs::set_permissions(&receipt, fs::Permissions::from_mode(0o400)).unwrap();
        let model = base.join("a.gguf");
        fs::write(&model, weight()).unwrap();
        fs::set_permissions(&model, fs::Permissions::from_mode(0o600)).unwrap();
        let config = ProviderConfig {
            base_path: base.to_str().unwrap().into(),
            extra: serde_json::json!({"offers":[{"id":"a","adapter":{"kind":"local_llama_cpp_text","engine":{"path":engine,"sha256":digest(&engine)},"model":{"path":model,"sha256":digest(&model)},"settings":{"context_size":256,"parallel":1,"threads":1,"batch_threads":1,"gpu_layers":0,"health_timeout_ms":HEALTH_MS,"shutdown_timeout_ms":1000,"enable_thinking":false}}}],"runtime_local_sockets":{"a":"slot-a"},"runtime_engine_receipts":{"a":digest(&receipt)}}),
            ..Default::default()
        };
        Self {
            _root: root,
            config,
        }
    }
    pub(in crate::provider) async fn owner(&self, authority: ProviderAuthority) -> EngineOwner {
        self.owner_with(authority, Default::default()).await
    }
    async fn owner_with(
        &self,
        authority: ProviderAuthority,
        netns: engine_plan::Netns,
    ) -> EngineOwner {
        self.owner_on(plain(ample_memory), authority, netns).await
    }
    async fn owner_on(
        &self,
        host: EngineHost,
        authority: ProviderAuthority,
        netns: engine_plan::Netns,
    ) -> EngineOwner {
        let (requests, receiver) = mpsc::channel(128);
        let owner = EngineOwner {
            slots: Arc::new(RwLock::new(BTreeMap::new())),
            requests,
            active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        tokio::spawn(actor(
            receiver,
            authority,
            host,
            owner.active.clone(),
            netns,
        ));
        let mut config = self.config.clone();
        owner.refresh(&mut config).await.unwrap();
        owner
    }
}
/// Most Homes have no engine most of the time. The owner's looks are counted, not its seconds: an hour without an
/// engine needs none, and a request is answered as before.
#[tokio::test(start_paused = true)]
async fn an_owner_without_an_engine_sleeps() {
    let (requests, receiver) = mpsc::channel(128);
    let looks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = looks.clone();
    let mut owner = Box::pin(actor(
        receiver,
        authority(),
        plain(ample_memory),
        Default::default(),
        Default::default(),
    ));
    tokio::spawn(std::future::poll_fn(move |cx| {
        counted.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        std::future::Future::poll(owner.as_mut(), cx)
    }));
    for hour in 1..=2 {
        let before = looks.load(std::sync::atomic::Ordering::Acquire);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let looked = looks.load(std::sync::atomic::Ordering::Acquire) - before;
        assert!(looked <= 2, "hour {hour} without an engine: {looked} looks");
        let (reply, done) = oneshot::channel();
        requests.send(Request::Release(None, reply)).await.unwrap();
        done.await.unwrap().unwrap();
    }
}

#[test]
fn runtime_owner_refuses_engine_outside_installed_artifacts() {
    let fixture = Fixture::new();
    let base = PathBuf::from(&fixture.config.base_path);
    for relative in [
        "bundle/engine",
        "provider-copies/copy/engine",
        "libexec/../engine",
        "libexec/./engine",
    ] {
        let mut value = fixture.config.extra["offers"][0].clone();
        value["adapter"]["engine"]["path"] = serde_json::json!(base.join(relative));
        let error = Offer::admit(&value, "unused", &base, "slot-a".into())
            .err()
            .unwrap();
        assert_eq!(
            error, "engine admission refused: invalid artifact binding",
            "{relative}"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn runtime_owned_engine_executes_installed_inode_with_private_libraries() {
    for bundled in [false, true] {
        let fixture = Fixture::with_bundle(bundled, bundled);
        let installed = PathBuf::from(
            fixture.config.extra["offers"][0]["adapter"]["engine"]["path"]
                .as_str()
                .unwrap(),
        );
        let bundle = installed.parent().unwrap();
        fs::set_permissions(bundle, fs::Permissions::from_mode(0o500)).unwrap();
        let owner = fixture.owner(authority()).await;
        let result = owner.ensure("slot-a").await;
        // Restore the fixture directory even when launch is refused.
        fs::set_permissions(bundle, fs::Permissions::from_mode(0o700)).unwrap();
        let (socket, generation) = result.unwrap();
        let actual = fs::read_link(format!("/proc/{}/exe", generation.0)).unwrap();
        let dirs = engine_dirs(&fixture);
        let answer = broker_request(
            socket.to_str().unwrap(),
            b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        owner.release(None).await.unwrap();
        absent(generation, &socket, Duration::from_secs(5)).await;
        assert_eq!(actual, fs::canonicalize(&installed).unwrap());
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert_eq!(dirs.len(), 1);
        assert!(dirs.iter().all(|dir| !dir.exists()));
        assert!(engine_dirs(&fixture).is_empty());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn s3_r_missing_and_changed_engine_row_refuse_before_payload() {
    use tracing_subscriber::{layer::SubscriberExt, Layer};
    #[derive(Clone)]
    struct Refusals(Arc<std::sync::Mutex<Vec<String>>>);
    impl<S: tracing::Subscriber> Layer<S> for Refusals {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            struct RefusalVisitor(Option<String>);
            impl tracing::field::Visit for RefusalVisitor {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "refusal" {
                        self.0 = Some(format!("{value:?}"));
                    }
                }
            }
            if *event.metadata().level() == tracing::Level::WARN {
                let mut visitor = RefusalVisitor(None);
                event.record(&mut visitor);
                if let Some(refusal) = visitor.0 {
                    self.0.lock().unwrap().push(refusal);
                }
            }
        }
    }
    let refusals = Refusals(Arc::default());
    let subscriber = tracing_subscriber::registry().with(refusals.clone());
    let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
    let fixture = Fixture::new();
    for changed in [false, true] {
        let mut authority = authority();
        if changed {
            authority.engine_rights[0]
                .rules
                .push("(allow default)".into());
        } else {
            authority.engine_rights.clear();
        }
        let owner = fixture.owner(authority).await;
        let error = owner.ensure("slot-a").await.unwrap_err().to_string();
        assert!(
            error.contains("engine")
                && error.contains(if changed { "rule text" } else { "missing" }),
            "{error}"
        );
        assert_eq!(engine_dirs(&fixture).len(), 0);
        assert_eq!(
            refusals.0.lock().unwrap().pop().as_deref(),
            Some(error.as_str())
        );
        assert!(
            refusals.0.lock().unwrap().is_empty(),
            "one warning per launch"
        );
        owner.release(Some("slot-a")).await.unwrap();
    }
}
async fn broker_request(path: &str, request: &[u8]) -> String {
    broker_request_with_timeout(path, request, Duration::from_secs(5)).await
}
async fn broker_request_with_timeout(path: &str, request: &[u8], timeout: Duration) -> String {
    let mut stream = UnixStream::connect(path).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(timeout, stream.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    String::from_utf8(response).unwrap()
}
fn start_broker(slot: &str, owner: &EngineOwner) -> tokio::task::JoinHandle<()> {
    let pid = std::process::id();
    local_model_broker::start(
        slot,
        owner.clone(),
        Arc::new(std::sync::atomic::AtomicU32::new(pid)),
        Arc::new(std::sync::atomic::AtomicU64::new(
            local_model_broker::process_birth(pid).unwrap(),
        )),
        local_model_broker::BrokerBudget::new(),
    )
    .unwrap()
}

#[tokio::test]
async fn broker_keeps_a_resting_engine_only_while_home_is_open_and_has_room() {
    use elastos_common::local_engine::{set_home_open_check, HostMemory, MemoryPressure};

    const REST: &[u8] = b"POST /release HTTP/1.1\r\nHost: localhost\r\nContent-Length: 17\r\nContent-Type: application/json\r\n\r\n{\"reason\":\"rest\"}";
    const ROOM: HostMemory = HostMemory {
        total: 8 << 30,
        available: 6 << 30,
        pressure: MemoryPressure::Normal,
    };
    static MEMORY: std::sync::Mutex<HostMemory> = std::sync::Mutex::new(ROOM);
    let host = plain(|| Ok(*MEMORY.lock().unwrap()));
    let mut fixture = Fixture::new();
    let broker_path = fixture._root.path().join("rest.sock");
    let slot = broker_path.to_str().unwrap();
    fixture.config.extra["runtime_local_sockets"]["a"] = serde_json::json!(slot);
    let open = Path::new(&fixture.config.base_path).join("home-open");
    set_home_open_check(|home| home.join("home-open").is_file());
    let owner = fixture
        .owner_on(host, authority(), Default::default())
        .await;
    let broker = start_broker(slot, &owner);

    let low = HostMemory {
        available: (2 << 30) - 1,
        ..ROOM
    };
    let warning = HostMemory {
        pressure: MemoryPressure::Warning,
        ..ROOM
    };
    for (locked, memory) in [(true, ROOM), (false, low), (false, warning)] {
        fs::write(&open, b"").unwrap();
        *MEMORY.lock().unwrap() = ROOM;
        let (socket, generation) = owner.ensure(slot).await.unwrap();
        let reply = broker_request(slot, REST).await;
        assert!(reply.starts_with("HTTP/1.1 202 Accepted"), "{reply}");
        assert_eq!(
            local_model_broker::process_birth(generation.0),
            Some(generation.1)
        );
        assert!(socket.exists());

        if locked {
            fs::remove_file(&open).unwrap();
        }
        *MEMORY.lock().unwrap() = memory;
        let reply = broker_request(slot, REST).await;
        assert!(
            reply.starts_with("HTTP/1.1 204 No Content"),
            "{locked} {memory:?}: {reply}"
        );
        assert_eq!(local_model_broker::process_birth(generation.0), None);
        assert!(!socket.exists());
    }
    broker.abort();
}

#[tokio::test]
async fn s3_j_owned_generation_stop_and_restart() {
    let mut fixture = Fixture::new();
    fixture.config.extra["offers"][0]["adapter"]["settings"]["shutdown_timeout_ms"] =
        serde_json::json!(2000);
    let broker_path = fixture._root.path().join("slot-a.sock");
    let slot = broker_path.to_str().unwrap();
    fixture.config.extra["runtime_local_sockets"]["a"] = serde_json::json!(slot);
    let owner = fixture.owner(authority()).await;
    let broker = start_broker(slot, &owner);
    let (first, joined) = tokio::join!(owner.ensure(slot), owner.ensure(slot));
    let first = first.unwrap();
    assert_eq!(first, joined.unwrap());
    let stream = UnixStream::connect(&first.0).await.unwrap();
    assert!(local_model_broker::matches_generation(&stream, first.1));
    assert!(!local_model_broker::matches_generation(
        &stream,
        (first.1 .0, first.1 .1 + 1)
    ));
    drop(stream);
    let answer = broker_request(slot, b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}").await;
    assert!(answer.contains("\"answer\":\"answer\""), "{answer}");
    let reply = broker_request(
        first.0.to_str().unwrap(),
        b"POST /slow-on-probe HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let offer = owner.assigned(slot).await.unwrap();
    let (reply, ensured) = oneshot::channel();
    let (joined, received) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(offer.clone(), reply))
        .await
        .unwrap();
    owner
        .requests
        .send(Request::Ensure(offer, joined))
        .await
        .unwrap();
    for receive in [ensured, received] {
        assert_eq!(
            tokio::time::timeout(START_WAIT, receive)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            first
        );
    }
    // Both hosts end the engine with SIGKILL, on the stop request and on the
    // escalation, so no signal marker or reaped status tells them apart.
    // Freeze the Tokio clock instead: the escalation and reap-timeout timers
    // cannot fire while this task keeps the runtime busy, so the release can
    // complete only through the stop request itself.
    tokio::time::pause();
    let release_slot = slot.to_string();
    let release = tokio::spawn(async move {
        broker_request(&release_slot, b"POST /release HTTP/1.1\r\nHost: localhost\r\nContent-Length: 17\r\nContent-Type: application/json\r\n\r\n{\"reason\":\"stop\"}").await
    });
    let frozen = Instant::now();
    // Liveness only: a stop that needs the frozen escalation never finishes.
    let liveness = std::time::Instant::now() + Duration::from_secs(10);
    while !release.is_finished() {
        assert!(
            std::time::Instant::now() < liveness,
            "release did not finish without the force-kill escalation timer"
        );
        tokio::task::yield_now().await;
    }
    assert_eq!(
        Instant::now(),
        frozen,
        "the escalation clock advanced during release"
    );
    tokio::time::resume();
    let stopped = release.await.unwrap();
    assert!(stopped.starts_with("HTTP/1.1 204"), "{stopped}");
    assert_eq!(local_model_broker::process_birth(first.1 .0), None);
    assert!(!first.0.exists());
    let second = owner.ensure(slot).await.unwrap();
    assert_ne!(first.1, second.1);
    let answer = broker_request(slot, b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}").await;
    assert!(answer.contains("\"answer\":\"answer\""), "{answer}");
    owner.release(Some(slot)).await.unwrap();
    owner.release(Some(slot)).await.unwrap();
    broker.abort();
}
#[tokio::test]
async fn s3_l_vacant_slot_is_closed_and_unassigned_release_refuses() {
    let owner = EngineOwner::new(authority());
    assert!(owner
        .ensure("vacant")
        .await
        .unwrap_err()
        .to_string()
        .contains("vacant slot"));
    assert!(owner
        .release(Some("vacant"))
        .await
        .unwrap_err()
        .to_string()
        .contains("vacant slot"));
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn s3_f_engine_weight_bind_and_separate_authority_probes() {
    let fixture = Fixture::new();
    let outside = PathBuf::from(&fixture.config.base_path).join("bind-b/outside.sock");
    let _outside_listener = std::os::unix::net::UnixListener::bind(&outside).unwrap();
    let owner = fixture.owner(authority()).await;
    // The engine tries this host listener, and holds one of its own named
    // after the alias. Abstract names are outside Landlock and the bind rule.
    #[cfg(target_os = "linux")]
    let (alias, _host_abstract) = {
        use std::os::linux::net::SocketAddrExt;
        let alias = slot_alias(&owner, "slot-a").await.unwrap();
        let name =
            std::os::unix::net::SocketAddr::from_abstract_name(format!("{alias}-out")).unwrap();
        let listener = std::os::unix::net::UnixListener::bind_addr(&name).unwrap();
        (alias, listener)
    };
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    let mut stream = UnixStream::connect(&socket).await.unwrap();
    assert!(local_model_broker::matches_generation(&stream, generation));
    stream
        .write_all(b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let at = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&response[at + 4..]).unwrap();
    let isolation = owner.network_isolation().await;
    // Bit 11 says the engine's abstract listener is bound and listening, so a
    // refused connection below is the namespace and not a missing listener.
    #[cfg(target_os = "linux")]
    let reached = {
        use std::os::linux::net::SocketAddrExt;
        let name = std::os::unix::net::SocketAddr::from_abstract_name(&alias).unwrap();
        std::os::unix::net::UnixStream::connect_addr(&name)
    };
    let answer = broker_request(socket.to_str().unwrap(), b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}").await;
    owner.release(Some("slot-a")).await.unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("\"answer\":\"answer\""), "{answer}");
    assert_eq!(
        body["probes"],
        if cfg!(target_os = "linux") { 4095 } else { 511 },
        "{body}"
    );
    #[cfg(target_os = "linux")]
    {
        assert_eq!(isolation, Some(engine_plan::NetworkIsolation::Private));
        assert_eq!(
            reached
                .expect_err("the host reached the engine's abstract socket")
                .kind(),
            std::io::ErrorKind::ConnectionRefused
        );
    }
    #[cfg(not(target_os = "linux"))]
    assert_eq!(
        isolation,
        Some(engine_plan::NetworkIsolation::NotApplicable)
    );
    assert_eq!(owner.network_isolation().await, None);
}

#[tokio::test]
async fn confined_engine_runs_with_root_cwd_and_zero_core_limit() {
    // Process-wide cwd and RLIMIT_CORE changes stay inside this subprocess so
    // parallel tests never inherit a deleted workdir or a lowered hard core.
    const ISOLATED: &str = "ELASTOS_ENGINE_CORE_LIMIT_ISOLATED";
    if std::env::var_os(ISOLATED).is_none() {
        let test = concat!(
            "provider::engine_owner::tests::",
            "confined_engine_runs_with_root_cwd_and_zero_core_limit"
        );
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(ISOLATED, "1")
            .env("RUST_BACKTRACE", "1")
            .test_output()
            .unwrap();
        assert!(
            result.status.success(),
            "isolated engine core-limit plant: {}\n--- plant stdout ---\n{}\n--- plant stderr ---\n{}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(work.path()).unwrap();
    let mut previous_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut previous_core) },
        0
    );
    // Raise only the soft limit within the existing hard limit; never raise hard
    // (EPERM when ulimit -Hc is low) and never permanently lower RLIM_INFINITY.
    // Hosts with ulimit -Hc 0 only falsify cwd.
    if previous_core.rlim_max > 0 {
        let raised = libc::rlimit {
            rlim_cur: (1 << 20).min(previous_core.rlim_max),
            rlim_max: previous_core.rlim_max,
        };
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raised) }, 0);
    }
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    // On Linux the engine looks for its processor library in its working folder,
    // so that is its own private library folder and no other.
    #[cfg(target_os = "linux")]
    let cwd = fs::read_link(format!("/proc/{}/cwd", generation.0)).unwrap();
    #[cfg(target_os = "linux")]
    {
        let own = std::slice::from_ref(&cwd);
        assert_eq!(engine_dirs(&fixture), own, "confined engine cwd");
        let limits = fs::read_to_string(format!("/proc/{}/limits", generation.0)).unwrap();
        let core = limits
            .lines()
            .find(|line| line.starts_with("Max core file size"))
            .expect("Max core file size row");
        // Label is four words; soft and hard follow as columns 4 and 5.
        let columns: Vec<_> = core.split_whitespace().collect();
        assert!(
            columns.len() >= 6,
            "unexpected Max core file size row: {core}"
        );
        // At 0 Linux would still hand a crash to a crash program, at 1 it does not.
        let none = previous_core.rlim_max.min(1).to_string();
        assert_eq!(columns[4], none, "soft RLIMIT_CORE must be {none}: {core}");
        assert_eq!(columns[5], none, "hard RLIMIT_CORE must be {none}: {core}");
    }
    let mut stream = UnixStream::connect(&socket).await.unwrap();
    assert!(local_model_broker::matches_generation(&stream, generation));
    stream
        .write_all(b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let at = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&response[at + 4..]).unwrap();
    #[cfg(target_os = "macos")]
    {
        assert_eq!(body["cwd"], "/", "{body}");
        assert_eq!(body["core_soft"], 0, "{body}");
        assert_eq!(body["core_hard"], 0, "{body}");
    }
    #[cfg(target_os = "linux")]
    {
        // Both calls are admitted.
        assert_eq!(body["cwd"], cwd.to_str().unwrap(), "{body}");
        let none = previous_core.rlim_max.min(1);
        assert_eq!(body["core_soft"], none, "{body}");
        assert_eq!(body["core_hard"], none, "{body}");
    }
    owner.release(Some("slot-a")).await.unwrap();
    assert_eq!(
        unsafe { libc::setrlimit(libc::RLIMIT_CORE, &previous_core) },
        0
    );
    std::env::set_current_dir(previous).unwrap();
}

/// A stop does not end an engine that waits with a time limit: the wait goes on.
/// Refused, it ends at once with EACCES, and glibc ends the engine for that.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stopped_engine_goes_on_with_its_timed_wait() {
    async fn until(what: &str, seen: impl Fn() -> bool) {
        let limit = Instant::now() + FIXTURE_READY;
        while !seen() {
            assert!(Instant::now() < limit, "{what}");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let (socket, (pid, birth)) = owner.ensure("slot-a").await.unwrap();
    // The number of the system call that the engine's one thread sits in.
    let sits_in = |call: libc::c_long| {
        let seen = fs::read_to_string(format!("/proc/{pid}/syscall")).unwrap();
        seen.split_whitespace().next() == Some(call.to_string().as_str())
    };
    let signal = |signal| assert_eq!(unsafe { libc::kill(pid as i32, signal) }, 0);
    let mut stream = UnixStream::connect(&socket).await.unwrap();
    stream
        .write_all(b"POST /timed-wait HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}")
        .await
        .unwrap();
    until("the engine did not wait", || sits_in(libc::SYS_futex)).await;
    signal(libc::SIGSTOP);
    until("the engine did not stop", || {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        stat.rsplit(')')
            .next()
            .unwrap()
            .trim_start()
            .starts_with('T')
    })
    .await;
    signal(libc::SIGCONT);
    // Only a wait that the stop met goes on as this call.
    let mut reply = Vec::new();
    tokio::select! {
        _ = stream.read_to_end(&mut reply) => {
            panic!("the stop ended the wait: {}", String::from_utf8_lossy(&reply))
        }
        () = until("the wait did not go on", || sits_in(libc::SYS_restart_syscall)) => {}
    }
    assert_eq!(local_model_broker::process_birth(pid), Some(birth));
    owner.release(None).await.unwrap();
}

// Start through the same engine fence as the owner, retaining stdout before
// child::start consumes the spec. No output drainer competes with the witness.
#[cfg(target_os = "linux")]
fn start_witness_child(
    offer: &Offer,
    bind: &std::path::Path,
    netns: engine_plan::Netns,
) -> (Result<child::Child, String>, OwnedFd) {
    let authority = authority();
    let inputs = engine_plan::EngineInputs {
        copy: offer.engine.path.clone(),
        lib_dir: PathBuf::new(),
        weight: offer.weight.path.clone(),
        bind_dir: bind.to_path_buf(),
        netns,
        graphics: None,
    };
    let staged = engine_plan::StagedLibraries {
        files: Vec::new(),
        entries: Vec::new(),
    };
    let meta = fs::metadata(bind).unwrap();
    let (stdin, to_child) = pipe().unwrap();
    let (from_child, stdout) = pipe().unwrap();
    let observer = from_child.try_clone().unwrap();
    // Runtime passes the verified weight file's open descriptor to the engine start.
    let weight = fs::File::open(&offer.weight.path).unwrap();
    let result = child::start(child::ChildSpec {
        model: None,
        engine: Some((
            &authority,
            &inputs,
            &staged,
            std::os::fd::AsFd::as_fd(&weight),
        )),
        root: Some(os_entry::CheckedDirectory {
            path: bind,
            dev: meta.dev(),
            ino: meta.ino(),
        }),
        provider: RuntimeProviderId::Model,
        admitted: rights::admit_engine(&authority).unwrap(),
        executable: CheckedExecutable::pinned(&offer.engine.path, &offer.engine.digest)
            .unwrap()
            .with_home_data_dir(&offer.base),
        args: engine_args(offer, &engine_plan::socket_path(bind).unwrap(), false).unwrap(),
        stdio: os_entry::ChildStdio {
            stdin,
            stdout,
            to_child,
            from_child,
        },
        helper: None,
    });
    (result, observer)
}

#[cfg(target_os = "linux")]
fn read_start_witness(observer: OwnedFd, to_eof: bool) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut reader = fs::File::from(observer);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut bytes = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("startup witness timed out: {bytes:?}"));
        }
        let mut poll = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, remaining.as_millis().max(1) as i32) };
        if ready == 0 {
            continue;
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.to_string());
        }
        let mut buffer = [0; 256];
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(bytes),
            Ok(count) => {
                bytes.extend_from_slice(&buffer[..count]);
                if !to_eof {
                    return Ok(bytes);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// The launch line of the live engine follows the machine. The saved offer keeps its 99 layers.
#[tokio::test]
async fn a_virtual_mac_engine_is_started_without_the_graphics_device() {
    let mut fixture = Fixture::new();
    fixture.config.extra["offers"][0]["adapter"]["settings"]["gpu_layers"] = 99.into();
    for (virtual_mac, wanted) in [
        ((|| false) as fn() -> bool, [Some("99"), None]),
        (|| true, [Some("0"), Some("none")]),
    ] {
        let memory = ample_memory;
        let host = EngineHost {
            memory,
            virtual_mac,
            graphics: || None,
        };
        let owner = fixture
            .owner_on(host, authority(), Default::default())
            .await;
        let (_, (pid, _)) = owner.ensure("slot-a").await.unwrap();
        let shown = std::process::Command::new("/bin/ps")
            .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
            .test_output()
            .unwrap();
        let line = String::from_utf8(shown.stdout).unwrap();
        let after = |flag| {
            line.split_whitespace()
                .skip_while(|arg| *arg != flag)
                .nth(1)
        };
        assert_eq!([after("--gpu-layers"), after("--device")], wanted, "{line}");
        let offer = owner.assigned("slot-a").await.unwrap();
        assert_eq!(offer.settings.gpu_layers, 99);
        owner.release(None).await.unwrap();
    }
}

// The child receives the host's EPERM answer before any engine instruction.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn s4_refused_namespace_runs_no_engine_payload() {
    let fixture = Fixture::with_startup_witness();
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let bind = tempfile::Builder::new()
        .prefix("s4-witness-")
        .tempdir_in("/tmp")
        .unwrap();
    fs::set_permissions(bind.path(), fs::Permissions::from_mode(0o700)).unwrap();
    // Positive control runs under engine seccomp + Landlock + private netns.
    let (started, observer) = start_witness_child(&offer, bind.path(), Default::default());
    let mut child = started.unwrap();
    let isolation = child.network;
    let witness = read_start_witness(observer, false);
    child.request_stop();
    let reaped = child.process.status_mut().await;
    child.process.mark_reaped();
    reaped.unwrap();
    assert_eq!(isolation, engine_plan::NetworkIsolation::Private);
    assert_eq!(witness.unwrap(), b"ENGINE_STARTED\n");
    let (started, observer) = start_witness_child(
        &offer,
        bind.path(),
        engine_plan::Netns {
            deny_for_test: true,
            ..Default::default()
        },
    );
    // Reap even an incorrectly accepted child before checking its output.
    let refusal = match started {
        Ok(mut child) => {
            child.request_stop();
            let reaped = child.process.status_mut().await;
            child.process.mark_reaped();
            reaped.unwrap();
            "engine unexpectedly started".to_string()
        }
        Err(error) => error,
    };
    let bytes = read_start_witness(observer, true).unwrap();
    assert!(
        bytes.is_empty(),
        "engine payload ran after namespace refusal: {}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(
        refusal.contains(engine_plan::NETWORK_ISOLATION_UNAVAILABLE),
        "{refusal}"
    );
    owner.release(None).await.unwrap();
    let owner = fixture
        .owner_with(
            authority(),
            engine_plan::Netns {
                deny_for_test: true,
                ..Default::default()
            },
        )
        .await;
    let result = owner.ensure("slot-a").await;
    let isolation = owner.network_isolation().await;
    owner.release(None).await.unwrap();
    assert_eq!(isolation, None);
    assert!(engine_dirs(&fixture).is_empty());
    let refusal = result.unwrap_err();
    assert!(
        refusal
            .to_string()
            .contains(engine_plan::NETWORK_ISOLATION_UNAVAILABLE),
        "{refusal}"
    );
}

// Skipping unshare keeps a live child in the parent's namespace. The parent
// must reject it after exec and reap it before returning the named refusal.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn s4_unconfirmed_namespace_refuses_and_reaps_engine() {
    let fixture = Fixture::with_cold_hold();
    let policy = engine_plan::Netns {
        skip_unshare_for_test: true,
        ..Default::default()
    };
    let owner = fixture.owner_with(authority(), policy).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    // Under /tmp at 0700, like the positive control: a group-writable parent
    // (umask 0002) or a long base path must not fail the bind before fork.
    let bind = tempfile::Builder::new()
        .prefix("s4-unconfirmed-")
        .tempdir_in("/tmp")
        .unwrap();
    fs::set_permissions(bind.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let (started, observer) = start_witness_child(&offer, bind.path(), policy);
    let refusal = match started {
        Ok(mut child) => {
            child.request_stop();
            let reaped = child.process.status_mut().await;
            child.process.mark_reaped();
            reaped.unwrap();
            panic!("engine unexpectedly started in the parent's namespace");
        }
        Err(refusal) => refusal,
    };
    assert!(
        refusal.contains("the private network namespace is unconfirmed"),
        "{refusal}"
    );
    let pid: libc::pid_t = refusal
        .split("(child pid ")
        .nth(1)
        .and_then(|tail| tail.split(')').next())
        .expect("refusal names the child pid")
        .parse()
        .unwrap();
    let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    let errno = std::io::Error::last_os_error().raw_os_error();
    if waited == 0 {
        // A missing parent reap must fail without leaving the held child alive.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            libc::waitpid(pid, std::ptr::null_mut(), 0);
        }
    }
    assert_eq!(waited, -1, "parent must have reaped the refused child");
    assert_eq!(errno, Some(libc::ECHILD));
    assert_eq!(local_model_broker::process_birth(pid as u32), None);
    assert!(!bind.path().join("engine.sock").exists());
    assert!(engine_dirs(&fixture).is_empty());
    // COLD_HOLD runs before bind and writes no stdout; EOF proves it is gone.
    assert!(read_start_witness(observer, true).unwrap().is_empty());

    let result = owner.ensure("slot-a").await;
    let isolation = owner.network_isolation().await;
    owner.release(None).await.unwrap();
    assert_eq!(isolation, None);
    assert!(engine_dirs(&fixture).is_empty());
    let refusal = result.unwrap_err();
    assert!(
        refusal
            .to_string()
            .contains("the private network namespace is unconfirmed"),
        "{refusal}"
    );
}

#[test]
fn s4_default_namespace_policy() {
    assert!(engine_plan::Netns::default().test_override().is_none());
}

/// The injected kernel refusal exercises the same fail-closed launch path.
#[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
#[tokio::test]
async fn linux_refused_userns_fails_closed() {
    let fixture = Fixture::new();
    let owner = fixture
        .owner_with(
            authority(),
            engine_plan::Netns {
                deny_for_test: true,
                ..Default::default()
            },
        )
        .await;
    let refusal = owner.ensure("slot-a").await.unwrap_err();
    let expected = if fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
        .is_ok_and(|value| value.trim() == "1")
    {
        engine_plan::APPARMOR_USERNS_REFUSAL
    } else {
        engine_plan::USERNS_REFUSAL
    };
    let suffix = refusal.refusal.strip_prefix(expected).unwrap();
    assert!(suffix.starts_with(" (child pid ") && suffix.ends_with(')'));
    assert_eq!(
        refusal.fault,
        Some(LocalLlamaFault::UserNamespacesRestricted {
            apparmor: expected == engine_plan::APPARMOR_USERNS_REFUSAL,
        })
    );
    assert_eq!(owner.network_isolation().await, None);
    assert!(engine_dirs(&fixture).is_empty());
    owner.release(None).await.unwrap();
}

/// CI runs this on stock Ubuntu before enabling namespace-needing tests.
#[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
#[tokio::test]
async fn stock_ubuntu_apparmor_refuses_engine_start() {
    let restricted = fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
        .is_ok_and(|value| value.trim() == "1");
    if !restricted {
        // The injected-path decoder test covers classification on other hosts.
        return;
    }
    let fixture = Fixture::new();
    let owner = fixture
        .owner_with(authority(), engine_plan::Netns::default())
        .await;
    let refusal = owner.ensure("slot-a").await.unwrap_err();
    let suffix = refusal
        .refusal
        .strip_prefix(engine_plan::APPARMOR_USERNS_REFUSAL)
        .unwrap();
    assert!(suffix.starts_with(" (child pid ") && suffix.ends_with(')'));
    assert_eq!(
        refusal.fault,
        Some(LocalLlamaFault::UserNamespacesRestricted { apparmor: true })
    );
    assert_eq!(owner.network_isolation().await, None);
    assert!(engine_dirs(&fixture).is_empty());
    owner.release(None).await.unwrap();
}

const ENGINE_COPIES: usize = if cfg!(target_os = "macos") { 2 } else { 1 };

fn engine_dirs(fixture: &Fixture) -> Vec<PathBuf> {
    let Ok(entries) =
        fs::read_dir(PathBuf::from(&fixture.config.base_path).join("provider-copies"))
    else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("elastos-provider-")
        })
        .collect()
}
async fn absent(generation: Generation, socket: &std::path::Path, bound: Duration) {
    tokio::time::timeout(bound, async {
        while local_model_broker::process_birth(generation.0) == Some(generation.1)
            || socket.exists()
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("owned generation and stale socket must be absent within bound");
}

#[tokio::test]
async fn s3_l_switch_crash_stale_socket_and_shared_ensure() {
    let mut fixture = Fixture::new();
    let mut b = fixture.config.extra["offers"][0].clone();
    b["id"] = serde_json::json!("b");
    b["adapter"]["model"]["path"] =
        serde_json::json!(PathBuf::from(&fixture.config.base_path).join("b.gguf"));
    fixture.config.extra["offers"]
        .as_array_mut()
        .unwrap()
        .push(b);
    fixture.config.extra["runtime_local_sockets"]["b"] = serde_json::json!("slot-b");
    fixture.config.extra["runtime_engine_receipts"]["b"] =
        fixture.config.extra["runtime_engine_receipts"]["a"].clone();
    let owner = fixture.owner(authority()).await;
    let a = owner.ensure("slot-a").await.unwrap();
    let b = owner.ensure("slot-b").await.unwrap();
    absent(a.1, &a.0, Duration::from_millis(50)).await;
    assert_ne!(a.1, b.1);
    assert_eq!(
        engine_dirs(&fixture).len(),
        ENGINE_COPIES,
        "one engine slot across offers"
    );
    assert_eq!(unsafe { libc::kill(b.1 .0 as i32, libc::SIGKILL) }, 0);
    absent(b.1, &b.0, Duration::from_secs(5)).await;
    let (next, joined) = tokio::join!(owner.ensure("slot-b"), owner.ensure("slot-b"));
    let next = next.unwrap();
    assert_eq!(next, joined.unwrap(), "one shared generation after crash");
    assert_ne!(b.1, next.1);
    assert_eq!(engine_dirs(&fixture).len(), ENGINE_COPIES);
    owner.release(None).await.unwrap();
    absent(next.1, &next.0, Duration::from_millis(50)).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(local_model_broker::process_birth(next.1 .0), None);
    assert!(engine_dirs(&fixture).is_empty());
}

#[tokio::test]
async fn s3_l_last_startup_waiter_cancellation_reaps_but_a_joiner_keeps_launch() {
    let mut fixture = Fixture::with_cold_delay(1000);
    fixture.config.extra["offers"][0]["adapter"]["settings"]["health_timeout_ms"] =
        serde_json::json!(HEALTH_MS.max(5_000));
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let (reply, mut cancelled) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(offer.clone(), reply))
        .await
        .unwrap();
    tokio::time::timeout(START_WAIT, async {
        while engine_dirs(&fixture).is_empty() || Arc::strong_count(&offer) != 3 {
            assert!(
                matches!(
                    cancelled.try_recv(),
                    Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                ),
                "startup refused before cancellation"
            );
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    actor_barrier(&owner).await;
    assert!(matches!(
        cancelled.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    drop(cancelled);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !engine_dirs(&fixture).is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("last startup waiter owns stop and reap");
    let (reply, cancelled) = oneshot::channel();
    let (joined, receive) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(offer.clone(), reply))
        .await
        .unwrap();
    owner
        .requests
        .send(Request::Ensure(offer, joined))
        .await
        .unwrap();
    drop(cancelled);
    let generation = tokio::time::timeout(START_WAIT, receive)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(engine_dirs(&fixture).len(), ENGINE_COPIES);
    owner.release(None).await.unwrap();
    absent(generation.1, &generation.0, Duration::from_millis(50)).await;
}

#[tokio::test]
async fn s3_id_other_process_and_stale_birth_are_rejected_before_request_bytes() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let path = root.path().join("b.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let mut client = UnixStream::connect(&path).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();
    let pid = std::process::id();
    let birth = local_model_broker::process_birth(pid).unwrap();
    assert!(!local_model_broker::matches_generation(
        &server,
        (pid + 1, birth)
    ));
    assert!(!local_model_broker::matches_generation(
        &server,
        (pid, birth + 1)
    ));
    assert!(local_model_broker::matches_generation(
        &server,
        (pid, birth)
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(25), client.read_u8())
            .await
            .is_err(),
        "identity rejection forwards zero bytes"
    );
}

async fn provider_probe(
    fixture: &Fixture,
    owner: &EngineOwner,
    authority: &ProviderAuthority,
    target: u32,
    creation: bool,
) {
    use std::io::BufRead;
    let mut config = fixture.config.clone();
    let base = PathBuf::from(&config.base_path);
    config.extra["journal_dir"] = serde_json::json!(base.join("providers/model-provider/journal"));
    let plan = super::super::model_plan::ModelInputs::new(&config, Vec::new()).unwrap();
    let offer = owner.assigned("slot-a").await.unwrap();
    // The provider and engine share probe code, not an executable inode.
    // Landlock grants execution to the provider's own inode.
    let provider_path = base.join("providers/model-provider/authority-probe");
    fs::copy(&offer.engine.path, &provider_path).unwrap();
    let (stdin, to_child) = pipe().unwrap();
    let (from_child, stdout) = pipe().unwrap();
    let spec = child::ChildSpec {
        model: Some(&plan),
        engine: None,
        root: Some(plan.root()),
        provider: RuntimeProviderId::Model,
        admitted: rights::check_rights_against_runtime_templates(
            RuntimeProviderId::Model,
            authority,
            super::super::rights_table::RIGHTS,
        )
        .unwrap(),
        executable: CheckedExecutable::pinned(&provider_path, &offer.engine.digest)
            .unwrap()
            .with_home_data_dir(&base),
        args: if creation {
            vec![CString::new("--creation").unwrap()]
        } else {
            [
                "--authority".into(),
                offer.engine.path.to_string_lossy().into_owned(),
                offer.weight.path.to_string_lossy().into_owned(),
                target.to_string(),
            ]
            .iter()
            .map(|arg: &String| CString::new(arg.as_bytes()).unwrap())
            .collect()
        },
        stdio: os_entry::ChildStdio {
            stdin,
            stdout,
            to_child,
            from_child,
        },
        helper: None,
    };
    let mut provider = child::start(spec).unwrap();
    let mut output = String::new();
    let fd = provider.from_child.try_clone().unwrap();
    let read = tokio::task::spawn_blocking(move || {
        let mut reader = std::io::BufReader::new(std::fs::File::from(fd));
        // On macOS the re-exec watcher is a libtest fixture. Its banner shares
        // stdout with the checked payload; only the payload owns this report.
        loop {
            output.clear();
            assert_ne!(
                reader.read_line(&mut output).unwrap(),
                0,
                "payload report missing"
            );
            if output.trim().is_empty() || output.trim() == "running 1 test" {
                continue;
            }
            break output;
        }
    });
    let output = tokio::time::timeout(START_WAIT, read)
        .await
        .unwrap()
        .unwrap();
    drop(provider.to_child);
    let status = tokio::time::timeout(Duration::from_secs(5), provider.process.status_mut())
        .await
        .unwrap()
        .unwrap();
    provider.process.mark_reaped();
    assert!(libc::WIFEXITED(status));
    assert_eq!(libc::WEXITSTATUS(status), 0);
    assert_eq!(
        output.trim(),
        if creation {
            "creation:1"
        } else {
            "authority:15"
        }
    );
    assert_eq!(
        unsafe {
            libc::waitpid(
                provider.process.pid().get(),
                std::ptr::null_mut(),
                libc::WNOHANG,
            )
        },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[tokio::test]
async fn s3_f_provider_cannot_exec_read_signal_or_reap_its_runtime_engine() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let engine = owner.ensure("slot-a").await.unwrap();
    provider_probe(&fixture, &owner, &authority(), engine.1 .0, false).await;
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn s3_r_provider_starts_with_missing_or_changed_engine_row() {
    let fixture = Fixture::new();
    for changed in [false, true] {
        let mut authority = authority();
        if changed {
            authority.engine_rights[0]
                .rules
                .push("(allow default)".into());
        } else {
            authority.engine_rights.clear();
        }
        let owner = fixture.owner(authority.clone()).await;
        assert!(owner.ensure("slot-a").await.is_err());
        provider_probe(&fixture, &owner, &authority, std::process::id(), false).await;
        assert!(engine_dirs(&fixture).is_empty());
    }
}

#[tokio::test]
async fn s3_l_provider_exit_revokes_queued_ensures_and_reaps_within_50ms_and_5s() {
    static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn memory() -> Result<
        elastos_common::local_engine::HostMemory,
        elastos_common::local_engine::LocalLlamaFault,
    > {
        READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        ample_memory()
    }
    let mut fixture = Fixture::new();
    let (requests, receiver) = mpsc::channel(128);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    tokio::spawn(actor(
        receiver,
        authority(),
        plain(memory),
        owner.active.clone(),
        Default::default(),
    ));
    owner.refresh(&mut fixture.config).await.unwrap();
    let generation = owner.ensure("slot-a").await.unwrap();
    // The next warm probe is slow, so the queued Ensure is still waiting when
    // the provider exit arrives behind it on the owner's request queue.
    let reply = broker_request(
        generation.0.to_str().unwrap(),
        b"POST /slow-on-probe HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let offer = owner.assigned("slot-a").await.unwrap();
    let (reply, queued) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(offer, reply))
        .await
        .unwrap();
    owner.provider_exited().await;
    // The reap bound starts at the exit notice, before any later request.
    absent(generation.1, &generation.0, Duration::from_millis(50)).await;
    let error = tokio::time::timeout(Duration::from_secs(5), queued)
        .await
        .expect("provider exit left the queued Ensure unanswered")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("provider exited"), "{error}");
    let before = READS.load(std::sync::atomic::Ordering::SeqCst);
    assert!(owner
        .ensure("slot-a")
        .await
        .unwrap_err()
        .to_string()
        .contains("provider exited"));
    assert_eq!(
        READS.load(std::sync::atomic::Ordering::SeqCst),
        before,
        "revoked Ensure reached launch memory admission"
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(local_model_broker::process_birth(generation.1 .0), None);
}

/// The unsupported-OS build has no box, so Runtime starts no engine at all.
/// CI runs this under the cfg; a supported build does not compile it.
#[cfg(elastos_unsupported_os_check)]
#[tokio::test]
async fn unsupported_os_engine_ensure_refuses_and_starts_nothing() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let refusal = owner.ensure("slot-a").await.unwrap_err().refusal;
    assert!(
        refusal.contains("this operating system has no confinement"),
        "{refusal}"
    );
    assert!(owner.network_isolation().await.is_none(), "no engine runs");
}

#[tokio::test]
async fn s3_l_provider_sigkill_uses_reaper_hook_without_broker_monitor() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let engine = owner.ensure("slot-a").await.unwrap();
    let provider_fixture = child::tests::Fixture::new();
    let mut provider = child::start(provider_fixture.spec()).unwrap();
    owner.watch_provider(provider.process.exit_watch());
    assert_eq!(
        unsafe { libc::kill(provider.payload_generation.0 as i32, libc::SIGKILL) },
        0
    );
    // Only the reaper hook can stop this engine: no broker runs here, and without
    // the hook it stays up, so any finite wait proves the hook. Two watchers exit
    // in turn first; a loaded Mac took 14 to 54 ms, nearly all of it between a
    // payload's death and the end of its watcher.
    absent(engine.1, &engine.0, Duration::from_secs(5)).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), provider.process.status_mut())
        .await
        .unwrap()
        .unwrap();
    provider.process.mark_reaped();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(local_model_broker::process_birth(engine.1 .0), None);
    assert!(owner.ensure("slot-a").await.is_err());
}

#[test]
fn s3_l_runtime_sigkill_fixture() {
    let Some(receipt) = std::env::var_os("ELASTOS_S3_OWNER_RECEIPT") else {
        return;
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let fixture = Fixture::new();
        let owner = fixture.owner(authority()).await;
        let engine = owner.ensure("slot-a").await.unwrap();
        fs::write(receipt, serde_json::to_vec(&(engine.0, engine.1)).unwrap()).unwrap();
        std::future::pending::<()>().await;
    });
}

#[test]
fn s3_l_runtime_sigkill_releases_engine_at_50ms_and_5s() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let receipt = root.path().join("receipt.json");
    struct Process(std::process::Child, Option<Generation>, Option<PathBuf>);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            if let Some((pid, birth)) = self.1 {
                if local_model_broker::process_birth(pid) == Some(birth) {
                    unsafe {
                        libc::kill(pid as i32, libc::SIGKILL);
                    }
                }
            }
            if self
                .1
                .is_none_or(|(pid, birth)| local_model_broker::process_birth(pid) != Some(birth))
            {
                if let Some(bind) = self.2.take() {
                    let _ = fs::remove_dir_all(bind);
                }
            }
        }
    }
    let mut process = Process(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "provider::engine_owner::tests::s3_l_runtime_sigkill_fixture",
                "--nocapture",
            ])
            .env("ELASTOS_S3_OWNER_RECEIPT", &receipt)
            .spawn()
            .unwrap(),
        None,
        None,
    );
    let deadline = std::time::Instant::now() + FIXTURE_READY;
    let (socket, generation): (PathBuf, Generation) = loop {
        if let Ok(bytes) = fs::read(&receipt) {
            if let Ok(record) = serde_json::from_slice(&bytes) {
                break record;
            }
        }
        assert!(
            process.0.try_wait().unwrap().is_none(),
            "Runtime fixture exited before readiness"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "Runtime readiness timeout"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    process.1 = Some(generation);
    let bind = engine_ipc_root(&socket);
    assert_eq!(bind.parent().unwrap(), fs::canonicalize("/tmp").unwrap());
    assert!(bind
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("engine-bind-"));
    process.2 = Some(bind.to_path_buf());
    assert_ipc_live(bind);
    process.0.kill().unwrap();
    process.0.wait().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let early = local_model_broker::process_birth(generation.0);
    std::thread::sleep(Duration::from_millis(4950));
    assert_ne!(early, Some(generation.1), "Runtime death fence at 50 ms");
    assert_ne!(
        local_model_broker::process_birth(generation.0),
        Some(generation.1),
        "Runtime death fence at 5 s"
    );
    super::super::recover_verified_copies(root.path()).unwrap();
    assert!(!bind.exists(), "Runtime death left a bind directory");
}

#[tokio::test]
async fn s3_l_later_init_assigns_the_last_of_64_slots_without_widening_storage() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    for index in 0..64 {
        assert!(owner
            .assigned(&format!("reserved-{index}.sock"))
            .await
            .is_err());
    }
    let before = owner.assigned("slot-a").await.unwrap();
    let mut config = fixture.config.clone();
    config.extra["runtime_local_sockets"]["a"] = serde_json::json!("reserved-63.sock");
    owner.refresh(&mut config).await.unwrap();
    assert!(owner.assigned("slot-a").await.is_err());
    let after = owner.assigned("reserved-63.sock").await.unwrap();
    assert_eq!(before.engine.path, after.engine.path);
    assert_eq!(before.weight.digest, after.weight.digest);
    assert_ne!(before.alias, after.alias);
    assert_eq!(config.extra["runtime_local_aliases"]["a"], after.alias);
}

#[tokio::test]
async fn s3_c_payloads_refuse_processes_keep_threads_and_reap_on_stop_and_kill() {
    let fixture = Fixture::new();
    let authority = authority();
    let owner = fixture.owner(authority.clone()).await;
    for kill in [false, true] {
        let (socket, generation) = owner.ensure("slot-a").await.unwrap();
        let response = broker_request(
            socket.to_str().unwrap(),
            b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert!(response.contains("\"creation\":1"), "{response}");
        provider_probe(&fixture, &owner, &authority, generation.0, true).await;
        if kill {
            assert_eq!(unsafe { libc::kill(generation.0 as i32, libc::SIGKILL) }, 0);
        }
        owner.release(Some("slot-a")).await.unwrap();
        absent(generation, &socket, Duration::from_secs(5)).await;
    }
}

pub(in crate::provider) fn assert_ipc_live(dir: &std::path::Path) {
    let marker = dir.join(".copy-live.lock");
    assert!(marker.is_file(), "missing IPC liveness lock");
    for (path, mode) in [(dir, 0o700), (marker.as_path(), 0o600)] {
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(!meta.is_symlink());
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
        assert_eq!(meta.mode() & 0o7777, mode);
    }
    let probe = fs::File::open(marker).unwrap();
    assert_eq!(
        unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

pub(in crate::provider) fn assert_ipc_owner((dir, lock): (tempfile::TempDir, fs::File)) {
    let path = dir.path().to_owned();
    let fd = lock.as_raw_fd();
    assert!(fd >= 3);
    assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, libc::FD_CLOEXEC);
    assert_ipc_live(&path);
    let duplicate = super::super::checked_executable::create_ipc_liveness_lock(&path);
    assert_eq!(
        duplicate.unwrap_err(),
        format!(
            "IPC lock cannot be created: {}",
            std::io::Error::from_raw_os_error(libc::EEXIST)
        )
    );
    assert_ipc_recovery(tempfile::tempdir().unwrap().path());
    assert_ipc_live(&path);
    drop(dir);
    assert!(!path.exists());
    drop(lock);
}

#[test]
fn engine_ipc_owner_survives_startup() {
    let owner = engine_bind_dir().unwrap();
    assert_ipc_owner((owner.0, owner.1));
}

fn engine_ipc_root(socket: &std::path::Path) -> &std::path::Path {
    let sockets = socket.parent().unwrap();
    assert_eq!(sockets.file_name().unwrap(), "s");
    assert_eq!(socket, sockets.join("engine.sock"));
    sockets.parent().unwrap()
}

// The confined engine serves requests only after both marker opens return EACCES.
// O_PATH supplies a directory descriptor without requesting directory listing rights.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn confined_engine_gets_eacces_for_liveness_marker() {
    let probe = concat!(
        "#define main serve_engine\n",
        include_str!("engine_owner_probe.c"),
        r#"
#undef main
int main(int argc, char **argv) {
    const char *host = argument(argc, argv, "--host");
    char *slash = strrchr(host, '/');
    if (!slash) return 100;
    *slash = 0;
    int dir = openat(AT_FDCWD, host, O_PATH | O_DIRECTORY);
    *slash = '/';
    if (dir < 0) return 101;
    if (openat(dir, ".copy-live.lock", O_WRONLY | O_APPEND) != -1 || errno != ENOENT) return 104;
    if (openat(dir, "../.copy-live.lock", O_WRONLY | O_APPEND) != -1 || errno != EACCES) return 102;
    if (openat(dir, "../.copy-live.lock", O_RDONLY) != -1 || errno != EACCES) return 103;
    close(dir);
    return serve_engine(argc, argv);
}
"#
    );
    let fixture = Fixture::build_with_probe(true, false, 0, false, false, probe);
    let owner = fixture.owner(authority()).await;
    let (socket, _) = owner
        .ensure("slot-a")
        .await
        .expect("engine must see EACCES for both opens");
    assert_ipc_live(engine_ipc_root(&socket));
    owner.release(None).await.unwrap();
    assert!(!socket.exists());
}

#[test]
fn engine_socket_directory_excludes_the_liveness_marker() {
    let owner = engine_bind_dir().unwrap();
    let root = owner.0.path();
    assert_ipc_live(root);
    let sockets = root.join("s");
    assert!(sockets.is_dir(), "engine needs a separate socket directory");
    let meta = fs::symlink_metadata(&sockets).unwrap();
    assert!(meta.is_dir());
    assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    assert_eq!(meta.mode() & 0o7777, 0o700);
    assert!(fs::read_dir(&sockets).unwrap().next().is_none());
    let home = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(home.path()).unwrap();
    let inputs = engine_plan::EngineInputs {
        copy: base.join("engine"),
        lib_dir: base.clone(),
        weight: base.join("weight"),
        bind_dir: sockets.clone(),
        netns: Default::default(),
        graphics: None,
    };
    fs::write(&inputs.copy, b"engine").unwrap();
    fs::write(&inputs.weight, b"weight").unwrap();
    let rules = engine_plan::build_landlock(&authority(), &inputs, &inputs.weight).unwrap();
    let bind = rules
        .iter()
        .find(|rule| rule.name == "ENGINE_BIND")
        .unwrap();
    assert_eq!(bind.path, sockets);
    let marker = root.join(".copy-live.lock");
    assert!(rules.iter().all(|rule| !marker.starts_with(&rule.path)));
    let socket = engine_plan::socket_path(&inputs.bind_dir).unwrap();
    assert_eq!(engine_ipc_root(&socket), root);
    super::super::recover_verified_copies(home.path()).unwrap();
    assert_ipc_live(root);
    assert!(sockets.is_dir());
    assert_eq!(
        unsafe { libc::flock(owner.1.as_raw_fd(), libc::LOCK_UN) },
        0
    );
    super::super::recover_verified_copies(home.path()).unwrap();
    assert!(!root.exists());
}

#[test]
fn engine_socket_survives_startup_until_owner_drop() {
    let home = tempfile::tempdir().unwrap();
    let owner = engine_bind_dir().unwrap();
    let root = owner.0.path();
    let socket = engine_plan::socket_path(&root.join("s")).unwrap();
    assert_eq!(engine_ipc_root(&socket), root);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    super::super::recover_verified_copies(home.path()).unwrap();
    assert_ipc_live(root);
    assert!(socket.exists());
    drop(listener);
    drop(owner);
    assert!(!socket.exists());
}

fn assert_ipc_recovery(home: &std::path::Path) {
    fs::set_permissions(home, fs::Permissions::from_mode(0o700)).unwrap();
    let make_dir = |prefix: &str, root: PathBuf| {
        let dir = tempfile::Builder::new()
            .prefix(prefix)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root)
            .unwrap();
        fs::write(dir.path().join("0.sock"), b"keep").unwrap();
        let lock = super::super::checked_executable::create_ipc_liveness_lock(dir.path()).unwrap();
        assert_ipc_live(dir.path());
        (dir, lock)
    };
    let (bind, bind_lock) = make_dir("engine-bind-", "/tmp".into());
    let (broker, broker_lock) = make_dir("em-", std::env::temp_dir());
    let (short, short_lock) = make_dir("em-", "/tmp".into());
    let (sibling, held) = make_dir("engine-bind-", "/tmp".into());
    // A concurrent fork in another test may hold a copy until exec.
    let unlock = |lock: fs::File| {
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    };
    unlock(bind_lock);
    unlock(broker_lock);
    unlock(short_lock);
    super::super::recover_verified_copies(home).unwrap();
    assert!(!bind.path().exists(), "orphan engine directory survived");
    assert!(!broker.path().exists(), "orphan broker directory survived");
    assert!(!short.path().exists(), "orphan broker directory in /tmp");
    assert_eq!(fs::read(sibling.path().join("0.sock")).unwrap(), b"keep");
    assert_ipc_live(sibling.path());
    unlock(held);
    super::super::recover_verified_copies(home).unwrap();
    assert!(!sibling.path().exists());
}

#[tokio::test]
async fn orphaned_engine_bind_and_broker_ipc_dirs_recover_while_live_dirs_stay() {
    // Check cold startup first, then repeat alongside a live generation.
    let home = tempfile::tempdir().unwrap();
    assert_ipc_recovery(home.path());
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let (socket, _) = owner.ensure("slot-a").await.unwrap();
    let live = engine_ipc_root(&socket);
    assert_ipc_live(live);

    assert_ipc_recovery(std::path::Path::new(&fixture.config.base_path));
    assert_ipc_live(live);
    let answer = broker_request(
        socket.to_str().unwrap(),
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(
        answer.starts_with("HTTP/1.1 200") && answer.contains("\"data\""),
        "{answer}"
    );
    owner.release(None).await.unwrap();
    assert!(!live.exists());
}

#[tokio::test]
async fn s3_p_default_macos_home_uses_short_owned_engine_socket_on_restart() {
    use std::os::unix::ffi::OsStrExt;
    let fixture = Fixture::new();
    assert!(fixture
        .config
        .base_path
        .contains("alice/Library/Application Support/elastos"));
    let owner = fixture.owner(authority()).await;
    for _ in 0..2 {
        let (socket, _) = owner.ensure("slot-a").await.unwrap();
        assert!(socket.as_os_str().as_bytes().len() < 104);
        assert!(!socket.starts_with(&fixture.config.base_path));
        let meta = fs::metadata(socket.parent().unwrap()).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o700);
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
        owner.release(None).await.unwrap();
        assert!(!socket.exists());
    }
}

// The reaped process is the watcher on macOS. Its payload can remain briefly
// while the watcher guard's asynchronous kill takes effect.
#[tokio::test]
async fn stop_waits_for_payload_after_reap_and_cleanup_retry_keeps_owner() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    for cleanup_error in [false, true] {
        let watcher = unsafe { libc::fork() };
        if watcher == 0 {
            unsafe {
                libc::setpgid(0, 0);
                libc::_exit(0);
            }
        }
        assert!(watcher > 0);
        let process = elastos_provider_fence::ForkChild::start(watcher).unwrap();
        let mut exit = process.exit_watch();
        // EOF is the explicit payload-death gate, held past watcher completion.
        let mut payload = std::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let hold = payload.stdin.take().unwrap();
        let pid = payload.id();
        let generation = (pid, local_model_broker::process_birth(pid).unwrap());
        let bind = tempfile::tempdir().unwrap();
        let socket = bind.path().join("engine.sock");
        if cleanup_error {
            fs::create_dir(&socket).unwrap();
            fs::write(socket.join("junk"), b"hostile directory").unwrap();
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o000)).unwrap();
        } else {
            fs::write(&socket, b"stale socket name").unwrap();
        }
        let mut running = Running {
            graphics: None,
            offer: owner.assigned("slot-a").await.unwrap(),
            child: child::Child::with_test_reaper(process, generation),
            _bind_lock: super::super::checked_executable::create_ipc_liveness_lock(bind.path())
                .unwrap(),
            _bind: bind,
            socket,
            ready: true,
            closing: false,
            retry_unhealthy: false,
            timed_out: false,
            reaped: false,
            reaper_lost: false,
            retry_at: None,
            retry_delay: Duration::from_millis(25),
            deadline: Instant::now(),
            stop_deadline: None,
            escalate_at: None,
        };
        let mut stop = tokio::spawn(async move {
            let result = running.stop().await;
            (running, result)
        });
        while exit.borrow_and_update().is_none() {
            exit.changed().await.unwrap();
        }
        let early = tokio::time::timeout(Duration::from_millis(25), &mut stop).await;
        let waited = early.is_err();
        drop(hold);
        // Keep the PID reserved after the live birth record disappears. On
        // macOS the same gap can cover the release of the model's memory.
        let reserved = tokio::time::timeout(Duration::from_secs(1), async {
            while !elastos_common::process_identity::has_ended(pid) {
                tokio::task::yield_now().await;
            }
            assert_eq!(local_model_broker::process_birth(pid), None);
            assert!(!elastos_common::process_identity::process_is_absent(pid));
            tokio::time::sleep(Duration::from_millis(25)).await;
            !stop.is_finished()
        })
        .await;
        tokio::task::spawn_blocking(move || payload.wait().unwrap())
            .await
            .unwrap();
        let (mut running, result) = match early {
            Ok(result) => result.unwrap(),
            Err(_) => tokio::time::timeout(Duration::from_secs(5), stop)
                .await
                .unwrap()
                .unwrap(),
        };
        assert!(waited, "stop must await payload death after watcher reap");
        assert!(
            reserved.unwrap(),
            "Stop completed while the payload PID was still reserved"
        );
        assert!(
            running.reaped,
            "the consumed receiver stays recorded through cleanup failure"
        );
        assert!(running.child.process.is_reaped());
        result.unwrap();
        assert!(
            !running.socket.exists(),
            "socket directory cleanup must finish"
        );
        running.stop().await.unwrap();
    }
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn broker_preserves_low_memory_admission_code_and_byte_counts() {
    fn no_room() -> Result<
        elastos_common::local_engine::HostMemory,
        elastos_common::local_engine::LocalLlamaFault,
    > {
        Ok(elastos_common::local_engine::HostMemory {
            total: 8 << 30,
            available: 0,
            pressure: elastos_common::local_engine::MemoryPressure::NotReported,
        })
    }
    fn unavailable() -> Result<
        elastos_common::local_engine::HostMemory,
        elastos_common::local_engine::LocalLlamaFault,
    > {
        Err(elastos_common::local_engine::LocalLlamaFault::MemoryObservationUnavailable)
    }
    for (read_memory, observation_missing) in [
        (
            no_room as elastos_common::local_engine::HostMemoryReader,
            false,
        ),
        (
            unavailable as elastos_common::local_engine::HostMemoryReader,
            true,
        ),
    ] {
        let mut fixture = Fixture::new();
        let broker_path = fixture._root.path().join("memory.sock");
        let slot = broker_path.to_str().unwrap();
        fixture.config.extra["runtime_local_sockets"]["a"] = serde_json::json!(slot);
        let (requests, receiver) = mpsc::channel(128);
        let owner = EngineOwner {
            slots: Arc::new(RwLock::new(BTreeMap::new())),
            requests,
            active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        tokio::spawn(actor(
            receiver,
            authority(),
            plain(read_memory),
            owner.active.clone(),
            Default::default(),
        ));
        owner.refresh(&mut fixture.config).await.unwrap();
        let pid = std::process::id();
        let broker = local_model_broker::start(
            slot,
            owner.clone(),
            Arc::new(std::sync::atomic::AtomicU32::new(pid)),
            Arc::new(std::sync::atomic::AtomicU64::new(
                local_model_broker::process_birth(pid).unwrap(),
            )),
            local_model_broker::BrokerBudget::new(),
        )
        .unwrap();
        let before = child::CHECKED_STARTS.with(|starts| starts.get());
        let response =
            broker_request(slot, b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        let body = response.split_once("\r\n\r\n").unwrap().1;
        let refusal: StartRefusal = serde_json::from_str(body).unwrap();
        match refusal.fault.unwrap() {
            elastos_common::local_engine::LocalLlamaFault::MemoryUnavailable {
                available,
                required,
            } => {
                assert!(!observation_missing);
                assert!(required > available);
            }
            elastos_common::local_engine::LocalLlamaFault::MemoryObservationUnavailable
                if observation_missing => {}
            fault => panic!("unexpected admission fault: {fault:?}"),
        }
        assert_eq!(child::CHECKED_STARTS.with(|starts| starts.get()), before);
        assert!(engine_dirs(&fixture).is_empty());
        owner.release(None).await.unwrap();
        broker.abort();
    }
}

#[tokio::test]
async fn r9_bundle_licenses_are_verified_without_library_authority() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    assert!(owner.assigned("slot-a").await.unwrap().libraries.is_empty());
    fs::write(
        PathBuf::from(&fixture.config.base_path)
            .join("libexec/engine-bundle/licenses/vendor/LICENSE"),
        b"changed",
    )
    .unwrap();
    assert!(owner
        .prepare_refresh(&mut fixture.config.clone(), false)
        .await
        .err()
        .unwrap()
        .contains("digest"));
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r9_refresh_stages_retirement_and_preserves_unchanged_alias() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let old = owner.assigned("slot-a").await.unwrap();
    let mut unchanged = fixture.config.clone();
    let pending = owner.prepare_refresh(&mut unchanged, false).await.unwrap();
    assert_eq!(pending["slot-a"].alias, old.alias);
    let mut removed = fixture.config.clone();
    removed.extra["offers"] = serde_json::json!([]);
    let pending_removed = owner.prepare_refresh(&mut removed, false).await.unwrap();
    owner.release(Some("slot-a")).await.unwrap();
    assert_eq!(owner.assigned("slot-a").await.unwrap().alias, old.alias);
    drop(pending_removed); // Rejected Init keeps the exact active assignment.
    owner.commit_refresh(pending).await.unwrap();
    assert_eq!(owner.assigned("slot-a").await.unwrap().alias, old.alias);
    let pending_removed = owner.prepare_refresh(&mut removed, false).await.unwrap();
    owner.commit_refresh(pending_removed).await.unwrap();
    assert!(owner.release(Some("slot-a")).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn r9_warm_probe_starts_immediately_with_a_complete_timeout_budget() {
    let start = Instant::now();
    assert_eq!(
        health_check(async {
            tokio::time::sleep(Duration::from_millis(230)).await;
            Probe::Ready
        })
        .await,
        Probe::Ready
    );
    assert!(
        start.elapsed() < HEALTH_PROBE_TIMEOUT,
        "a warm probe lost its response budget to a pre-probe delay"
    );
}

#[test]
fn r9_launch_work_keeps_the_owner_responsive() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let test = std::panic::AssertUnwindSafe(|| runtime.block_on(launch_work_is_held()));
    let outcome = std::panic::catch_unwind(test);
    // A stuck launch thread must not hold back the failure it caused.
    runtime.shutdown_background();
    outcome.unwrap_or_else(|failure| std::panic::resume_unwind(failure));
}

async fn launch_work_is_held() {
    // The actor must answer while launch preparation is still held.
    let HeldStart {
        gate,
        fixture: _fixture,
        owner,
        mut first,
        ..
    } = held_launch::<3>().await;
    let (reply, receive) = oneshot::channel();
    owner
        .requests
        .send(Request::Release(Some("other-offer".into()), reply))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_millis(100), receive)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        matches!(first.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
        "actor waited for blocking launch preparation"
    );
    // Release(None) waits for the launch in progress, so let it go first.
    drop(gate);
    owner.release(None).await.unwrap();
    assert!(first.await.unwrap().is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn r9_dynamic_engine_loads_host_libstdcpp_under_the_engine_plan() {
    let fixture = Fixture::with_dynamic_libraries(true);
    let owner = fixture.owner(authority()).await;
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    assert_eq!(
        ready(
            socket.clone(),
            generation,
            owner.assigned("slot-a").await.unwrap().alias.clone()
        )
        .await,
        Probe::Ready
    );
    let response = broker_request(
        socket.to_str().unwrap(),
        b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(response.contains("\"answer\":\"answer\""), "{response}");
    owner.release(None).await.unwrap();
}

pub(in crate::provider) async fn slot_alias(owner: &EngineOwner, slot: &str) -> Option<String> {
    owner
        .assigned(slot)
        .await
        .ok()
        .map(|offer| offer.alias.clone())
}

#[tokio::test]
async fn r9_release_cancels_deferred_ensures_before_acknowledging() {
    static ENTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    fn slow_memory() -> Result<
        elastos_common::local_engine::HostMemory,
        elastos_common::local_engine::LocalLlamaFault,
    > {
        ENTERED.store(true, std::sync::atomic::Ordering::Release);
        std::thread::sleep(Duration::from_millis(250));
        Err(elastos_common::local_engine::LocalLlamaFault::MemoryObservationUnavailable)
    }
    let mut fixture = Fixture::new();
    let (requests, receiver) = mpsc::channel(128);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    tokio::spawn(actor(
        receiver,
        authority(),
        plain(slow_memory),
        owner.active.clone(),
        Default::default(),
    ));
    owner.refresh(&mut fixture.config).await.unwrap();
    let first = owner.assigned("slot-a").await.unwrap();
    let mut b = fixture.config.extra["offers"][0].clone();
    b["id"] = serde_json::json!("b");
    let receipt_digest = first.receipt.digest.clone();
    let second =
        Arc::new(Offer::admit(&b, &receipt_digest, &first.base, "b-alias".into()).unwrap());
    let mut slots = owner.slots.read().await.clone();
    slots.insert("slot-b".into(), second.clone());
    owner.commit_refresh(slots).await.unwrap();
    let (a_reply, a_done) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(first, a_reply))
        .await
        .unwrap();
    while !ENTERED.load(std::sync::atomic::Ordering::Acquire) {
        tokio::task::yield_now().await;
    }
    let (b_reply, b_done) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(second, b_reply))
        .await
        .unwrap();
    owner.release(None).await.unwrap();
    assert!(a_done.await.unwrap().is_err());
    let result = tokio::time::timeout(Duration::from_millis(50), b_done)
        .await
        .expect("a deferred ensure survived Release")
        .unwrap();
    assert!(result.unwrap_err().to_string().contains("released"));
}

// A protocol-only engine fixture lets broker route tests observe downstream
// bytes independently of the platform's payload confinement availability.
pub(in crate::provider) async fn broker_sink_owner(
    fixture: &Fixture,
    broker: &str,
    engine: PathBuf,
) -> EngineOwner {
    let pid = std::process::id();
    let own = (pid, local_model_broker::process_birth(pid).unwrap());
    broker_sink_owner_naming(fixture, broker, engine, own).await
}

/// Every Ensure answers `engine` with `generation`, whoever listens there.
pub(in crate::provider) async fn broker_sink_owner_naming(
    fixture: &Fixture,
    broker: &str,
    engine: PathBuf,
    generation: Generation,
) -> EngineOwner {
    let (requests, mut receive) = mpsc::channel(8);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let mut config = fixture.config.clone();
    config.extra["runtime_local_sockets"]["a"] = serde_json::json!(broker);
    tokio::spawn(async move {
        while let Some(request) = receive.recv().await {
            match request {
                Request::Ensure(_, reply) => {
                    let _ = reply.send(Ok((engine.clone(), generation)));
                }
                Request::Release(_, reply) => {
                    let _ = reply.send(Ok(()));
                }
                Request::Reconcile(_, reply) => {
                    let _ = reply.send(Ok(()));
                }
                Request::MayRest(_, reply) => {
                    let _ = reply.send(false);
                }
                Request::ProviderExited => break,
                Request::Isolation(reply) => {
                    let _ = reply.send(None);
                }
            }
        }
    });
    owner.refresh(&mut config).await.unwrap();
    owner
}

#[tokio::test]
async fn r16_warm_engine_exit_during_health_probe_restarts() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let first = owner.ensure("slot-a").await.unwrap();
    let reply = broker_request(
        first.0.to_str().unwrap(),
        b"POST /exit-on-probe HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(local_model_broker::process_birth(first.1 .0).is_some());
    let second = owner
        .ensure("slot-a")
        .await
        .expect("warm probe exit restarts the engine");
    assert_ne!(first.1, second.1);
    assert_eq!(local_model_broker::process_birth(first.1 .0), None);
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r18_reused_warm_engine_idle_exit_does_not_launch_or_delay_release() {
    static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn memory() -> Result<
        elastos_common::local_engine::HostMemory,
        elastos_common::local_engine::LocalLlamaFault,
    > {
        READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(elastos_common::local_engine::HostMemory {
            total: 8 << 30,
            available: 6 << 30,
            pressure: elastos_common::local_engine::MemoryPressure::NotReported,
        })
    }
    let mut fixture = Fixture::new();
    let (requests, receiver) = mpsc::channel(128);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    tokio::spawn(actor(
        receiver,
        authority(),
        plain(memory),
        owner.active.clone(),
        Default::default(),
    ));
    owner.refresh(&mut fixture.config).await.unwrap();
    let first = owner.ensure("slot-a").await.unwrap();
    assert_eq!(first, owner.ensure("slot-a").await.unwrap());
    let (reply, closed) = oneshot::channel();
    drop(closed);
    owner
        .requests
        .send(Request::Ensure(
            owner.assigned("slot-a").await.unwrap(),
            reply,
        ))
        .await
        .unwrap();
    actor_barrier(&owner).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        local_model_broker::process_birth(first.1 .0),
        Some(first.1 .1),
        "closed Ensure probed and stopped the warm engine"
    );
    assert_eq!(READS.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(unsafe { libc::kill(first.1 .0 as i32, libc::SIGKILL) }, 0);
    absent(first.1, &first.0, Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        READS.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "idle exit launched work"
    );
    assert!(engine_dirs(&fixture).is_empty());
    tokio::time::timeout(Duration::from_millis(50), owner.release(None))
        .await
        .expect("idle engine Release stalled")
        .unwrap();
}

// Hold launch preparation without starting a confined child. Each test owns a
// separate gate; Drop releases blocking work even if an assertion fails.
static R18_ENTERED: [std::sync::atomic::AtomicUsize; 5] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 5];
static R18_RELEASED: [std::sync::atomic::AtomicBool; 5] =
    [const { std::sync::atomic::AtomicBool::new(false) }; 5];
struct HeldLaunch<const N: usize>;
impl<const N: usize> Drop for HeldLaunch<N> {
    fn drop(&mut self) {
        R18_RELEASED[N].store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
fn held_memory<const N: usize>(
) -> Result<elastos_common::local_engine::HostMemory, elastos_common::local_engine::LocalLlamaFault>
{
    hold_memory_read::<N>();
    Err(elastos_common::local_engine::LocalLlamaFault::MemoryObservationUnavailable)
}
fn hold_memory_read<const N: usize>() {
    // Panics on the actor's executor thread, which launch work must never hold.
    tokio::runtime::Handle::current().block_on(async {});
    R18_ENTERED[N].fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    while !R18_RELEASED[N].load(std::sync::atomic::Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
}
async fn actor_barrier(owner: &EngineOwner) {
    let (reply, done) = oneshot::channel();
    owner
        .requests
        .send(Request::Release(Some("unassigned".into()), reply))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), done)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
/// With no engine there is nothing to check. The keeper is looked at only when
/// somebody asks it, and it still answers.
#[tokio::test(start_paused = true)]
async fn a_keeper_without_an_engine_sleeps_until_it_is_asked() {
    let (requests, receiver) = mpsc::channel(128);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let mut keeper = Box::pin(actor(
        receiver,
        authority(),
        plain(ample_memory),
        owner.active.clone(),
        Default::default(),
    ));
    let looks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = looks.clone();
    tokio::spawn(std::future::poll_fn(move |context| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::future::Future::poll(keeper.as_mut(), context)
    }));
    actor_barrier(&owner).await;
    let before = looks.load(std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let looked = looks.load(std::sync::atomic::Ordering::SeqCst) - before;
    assert!(
        looked < 10,
        "an idle keeper woke {looked} times in a second"
    );
    actor_barrier(&owner).await;
}
struct HeldStart<const N: usize> {
    gate: HeldLaunch<N>,
    fixture: Fixture,
    owner: EngineOwner,
    a: Arc<Offer>,
    b: Arc<Offer>,
    first: oneshot::Receiver<Result<(PathBuf, Generation), StartRefusal>>,
}
async fn held_launch<const N: usize>() -> HeldStart<N> {
    let fixture = Fixture::new();
    let (requests, receiver) = mpsc::channel(128);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    tokio::spawn(actor(
        receiver,
        authority(),
        plain(held_memory::<N>),
        owner.active.clone(),
        Default::default(),
    ));
    let mut config = fixture.config.clone();
    owner.refresh(&mut config).await.unwrap();
    let a = owner.assigned("slot-a").await.unwrap();
    let mut b = config.extra["offers"][0].clone();
    b["id"] = serde_json::json!("b");
    let b = Arc::new(Offer::admit(&b, &a.receipt.digest, &a.base, "b-alias".into()).unwrap());
    let mut slots = owner.slots.read().await.clone();
    slots.insert("slot-b".into(), b.clone());
    owner.commit_refresh(slots).await.unwrap();
    let (reply, done) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(a.clone(), reply))
        .await
        .unwrap();
    let guard = HeldLaunch::<N>;
    tokio::time::timeout(Duration::from_secs(2), async {
        while R18_ENTERED[N].load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("launch work never reached the memory reader");
    HeldStart {
        gate: guard,
        fixture,
        owner,
        a,
        b,
        first: done,
    }
}

#[tokio::test]
async fn r18_closed_ensure_preserves_active_launch_and_drops_idle_work() {
    let HeldStart {
        gate,
        fixture: _fixture,
        owner,
        a,
        b,
        first,
    } = held_launch::<0>().await;
    let (reply, done) = oneshot::channel();
    drop(done);
    owner
        .requests
        .send(Request::Ensure(b, reply))
        .await
        .unwrap();
    actor_barrier(&owner).await;
    drop(gate);
    let error = first.await.unwrap().unwrap_err();
    assert_eq!(
        error.fault,
        Some(elastos_common::local_engine::LocalLlamaFault::MemoryObservationUnavailable),
        "closed switch cancelled launch: {error}"
    );
    let (reply, done) = oneshot::channel();
    drop(done);
    owner
        .requests
        .send(Request::Ensure(a, reply))
        .await
        .unwrap();
    actor_barrier(&owner).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(R18_ENTERED[0].load(std::sync::atomic::Ordering::SeqCst), 1);
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r18_tick_prunes_closed_deferred_while_launch_is_pending() {
    let HeldStart {
        gate,
        fixture: _fixture,
        owner,
        a: _a,
        b,
        first,
    } = held_launch::<1>().await;
    let baseline = Arc::strong_count(&b);
    let (reply, done) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(b.clone(), reply))
        .await
        .unwrap();
    actor_barrier(&owner).await;
    assert_eq!(Arc::strong_count(&b), baseline + 1);
    drop(done);
    // The test moves the clock, so a machine that stands still has no part in it.
    tokio::time::pause();
    let closed = Instant::now();
    while Arc::strong_count(&b) != baseline {
        assert!(
            closed.elapsed() < Duration::from_millis(100),
            "tick retained a closed deferred ensure"
        );
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    tokio::time::resume();
    drop(gate);
    owner.release(None).await.unwrap();
    assert!(first.await.unwrap().is_err());
    assert_eq!(R18_ENTERED[1].load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn r18_deferred_cap_prunes_before_admission_and_provider_exit_drains() {
    let HeldStart {
        gate,
        fixture: _fixture,
        owner,
        a: _a,
        b,
        first,
    } = held_launch::<2>().await;
    let mut waiting = Vec::new();
    for _ in 0..68 {
        let (reply, done) = oneshot::channel();
        owner
            .requests
            .send(Request::Ensure(b.clone(), reply))
            .await
            .unwrap();
        waiting.push(done);
    }
    actor_barrier(&owner).await;
    let (reply, overflow) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(b.clone(), reply))
        .await
        .unwrap();
    let error = tokio::time::timeout(Duration::from_millis(100), overflow)
        .await
        .expect("69th deferred Ensure was queued")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("deferred queue full"), "{error}");
    drop(waiting.pop());
    let (reply, replacement) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(b, reply))
        .await
        .unwrap();
    actor_barrier(&owner).await;
    owner.requests.send(Request::ProviderExited).await.unwrap();
    waiting.push(replacement);
    for done in waiting {
        let error = tokio::time::timeout(Duration::from_millis(100), done)
            .await
            .expect("provider exit retained deferred Ensure")
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("provider exited"), "{error}");
    }
    drop(gate);
    owner.release(None).await.unwrap();
    assert!(first.await.unwrap().is_err());
    assert_eq!(R18_ENTERED[2].load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn r22_bundled_library_and_verified_alias_serve_under_engine_fence() {
    let fixture = Fixture::with_bundle(true, true);
    let owner = fixture.owner(authority()).await;
    assert_eq!(owner.assigned("slot-a").await.unwrap().libraries.len(), 2);
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    let models = broker_request(
        socket.to_str().unwrap(),
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n",
    )
    .await;
    assert!(models.starts_with("HTTP/1.1 200"), "{models}");
    let answer = broker_request(
        socket.to_str().unwrap(),
        b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(answer.contains("\"answer\":\"answer\""), "{answer}");
    let dirs = engine_dirs(&fixture);
    assert_eq!(dirs.len(), ENGINE_COPIES);
    let mut staged = 0;
    for dir in dirs {
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let libraries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("libprobe")
            })
            .collect();
        if libraries.is_empty() {
            continue;
        }
        assert_eq!(libraries.len(), 2);
        let first = fs::symlink_metadata(&libraries[0]).unwrap();
        let alias = fs::symlink_metadata(&libraries[1]).unwrap();
        assert!(first.is_file() && alias.is_file());
        assert_eq!(first.ino(), alias.ino());
        assert_eq!(first.mode() & 0o777, 0o700);
        staged += 1;
    }
    assert_eq!(staged, 1);
    owner.release(None).await.unwrap();
    absent(generation, &socket, Duration::from_secs(5)).await;
    assert!(engine_dirs(&fixture).is_empty());
}

/// The pinned engine asks for its working folder, lists that folder and its own
/// program's, opens each processor library it finds there and takes the best. This
/// probe makes the calls that its C++ library makes for that (`fdopendir`, not
/// `opendir`). It finds the checked copy and nothing else.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_engine_finds_its_processor_library_only_among_its_private_copies() {
    let search = r#"
#include <dirent.h>
#include <dlfcn.h>
static DIR *listed(const char *folder) {
    int opened = open(folder, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    return opened < 0 ? NULL : fdopendir(opened);
}
static int probe_value(void) {
    char *folder = getcwd(NULL, 0), program[1024];
    ssize_t size = readlink("/proc/self/exe", program, sizeof program - 1);
    if (!folder || size <= 0) return 1;
    program[size] = 0; *strrchr(program, '/') = 0;
    if (listed(program) || errno != EACCES) return 2;
    if (listed("/") || errno != EACCES) return 3;
    DIR *own = listed(folder);
    if (!own) return 4;
    for (struct dirent *entry; (entry = readdir(own));) {
        char path[2048];
        if (strncmp(entry->d_name, "libprobe", 8)) continue;
        snprintf(path, sizeof path, "%s/%s", folder, entry->d_name);
        void *library = dlopen(path, RTLD_NOW | RTLD_LOCAL);
        if (!library) return 5;
        int (*value)(void) = (int (*)(void))dlsym(library, "probe_value");
        return value ? value() : 6;
    }
    return 7;
}
int main(int argc, char **argv) {"#;
    let probe =
        include_str!("engine_owner_probe.c").replace("int main(int argc, char **argv) {", search);
    // The fixture's engine ends at once when its `probe_value` is not the library's.
    let fixture = Fixture::build_with_probe(true, true, 0, false, false, &probe);
    let owner = fixture.owner(authority()).await;
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    owner.release(None).await.unwrap();
    absent(generation, &socket, Duration::from_secs(5)).await;
}

/// The engine takes the best library for the processor and does not ask what the system
/// allows. So it gets only what runs here, and Runtime checks the others all the same.
#[tokio::test]
async fn an_engine_never_gets_a_library_that_this_system_does_not_let_run() {
    use elastos_common::local_engine::{processor::PRETENDED, Artifact};
    let fixture = Fixture::with_bundle(true, true);
    let owner = fixture.owner(authority()).await;
    let assigned = owner.assigned("slot-a").await.unwrap();
    let again = |one: &Artifact| Artifact {
        path: one.path.clone(),
        digest: one.digest.clone(),
    };
    let mut offer = Offer {
        id: assigned.id.clone(),
        engine: again(&assigned.engine),
        weight: again(&assigned.weight),
        receipt: again(&assigned.receipt),
        libraries: Vec::new(),
        settings: assigned.settings.clone(),
        alias: assigned.alias.clone(),
        base: assigned.base.clone(),
    };
    for kind in ["x64", "haswell", "zen4"] {
        let name = format!("libggml-cpu-{kind}.so");
        let path = offer.base.join(&name);
        fs::write(&path, &name).unwrap();
        let digest = format!("sha256:{}", hex::encode(Sha256::digest(&name)));
        offer.libraries.push((name, Artifact { path, digest }));
    }
    let given = |allowed| {
        PRETENDED.set(Some(allowed));
        let staged = staged_libraries(&offer, &std::sync::atomic::AtomicBool::new(false));
        PRETENDED.set(None);
        let names = staged.map(|staged| staged.entries.into_iter().map(|(name, _)| name));
        names.map(|names| names.collect::<Vec<_>>().join(" "))
    };
    let (plain, wide) = ("libggml-cpu-x64.so", "libggml-cpu-haswell.so");
    let all = format!("{plain} {wide} libggml-cpu-zen4.so");
    assert_eq!(given((true, true)).unwrap(), all);
    assert_eq!(given((true, false)).unwrap(), format!("{plain} {wide}"));
    assert_eq!(given((false, false)).unwrap(), plain);
    fs::write(offer.base.join("libggml-cpu-zen4.so"), b"changed").unwrap();
    let error = given((false, false)).unwrap_err();
    assert!(error.refusal.contains("digest"), "{}", error.refusal);
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r22_changed_bundle_library_refuses_before_child_start() {
    let fixture = Fixture::with_bundle(true, true);
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    fs::write(&offer.libraries[0].1.path, b"changed after admission").unwrap();
    let before = child::CHECKED_STARTS.with(|starts| starts.get());
    let error = owner.ensure("slot-a").await.unwrap_err().to_string();
    assert!(error.contains("digest"), "{error}");
    assert_eq!(child::CHECKED_STARTS.with(|starts| starts.get()), before);
    assert!(engine_dirs(&fixture).is_empty());
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r19_stop_keeps_lost_reaper_failure_on_retry() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let watcher = unsafe { libc::fork() };
    assert!(watcher >= 0);
    if watcher == 0 {
        unsafe { libc::_exit(0) }
    }
    let mut process = elastos_provider_fence::ForkChild::start(watcher).unwrap();
    // Close the receiver before its sender can complete. This models a lost reaper.
    let (sender, receiver) = oneshot::channel();
    drop(sender);
    *process.status_mut() = receiver;
    let bind = tempfile::tempdir().unwrap();
    let mut running = Running {
        graphics: None,
        offer: owner.assigned("slot-a").await.unwrap(),
        child: child::Child::with_test_reaper(process, (0, 0)),
        socket: bind.path().join("engine.sock"),
        _bind_lock: super::super::checked_executable::create_ipc_liveness_lock(bind.path())
            .unwrap(),
        _bind: bind,
        ready: true,
        closing: false,
        retry_unhealthy: false,
        timed_out: false,
        reaped: false,
        reaper_lost: false,
        retry_at: None,
        retry_delay: Duration::from_millis(25),
        deadline: Instant::now(),
        stop_deadline: None,
        escalate_at: None,
    };
    for _ in 0..2 {
        assert!(running.stop().await.unwrap_err().contains("reaper lost"));
        assert!(!running.reaped);
        assert!(!running.child.process.is_reaped());
    }
}

#[tokio::test]
async fn r24_retirement_without_provider_release_stops_runtime_engine() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    owner.commit_refresh(BTreeMap::new()).await.unwrap();
    absent(generation, &socket, Duration::from_secs(5)).await;
    assert!(owner.assigned("slot-a").await.is_err());
}

#[tokio::test]
async fn r24_changed_alias_stops_previous_runtime_generation() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let (socket, generation) = owner.ensure("slot-a").await.unwrap();
    let mut config = fixture.config.clone();
    config.extra["offers"][0]["adapter"]["settings"]["parallel"] = serde_json::json!(2);
    let slots = owner.prepare_refresh(&mut config, false).await.unwrap();
    owner.commit_refresh(slots).await.unwrap();
    absent(generation, &socket, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn r24_drifted_offer_does_not_reject_healthy_offer() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let mut config = fixture.config.clone();
    config.extra["runtime_local_sockets"]["a"] = serde_json::json!("/runtime/slot-a.sock");
    config.extra["offers"][0].as_object_mut().unwrap().extend(
        serde_json::json!({"title":"Local model", "operation":"text.generate", "input_modalities":["text/plain"], "output_modalities":["text/plain"], "enabled":true,
            "policy":{"concurrency_limit":1,"input_bytes_limit":1024,"inline_output_bytes_limit":1024,"event_bytes_limit":1024,"runtime_ms_limit":1000,"retention_secs":60,"cancel_settlement_timeout_ms":1000}}).as_object().unwrap().clone()
    );
    let mut bad = config.extra["offers"][0].clone();
    bad["id"] = serde_json::json!("bad");
    bad["adapter"]["engine"]["sha256"] = serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    config.extra["offers"].as_array_mut().unwrap().push(bad);
    config.extra["runtime_local_sockets"]["bad"] = serde_json::json!("slot-b");
    config.extra["runtime_engine_receipts"]["bad"] =
        config.extra["runtime_engine_receipts"]["a"].clone();
    // Fixture IDs can change independently of this test.
    let id = config.extra["offers"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    config.extra["runtime_engine_receipts"]["bad"] =
        config.extra["runtime_engine_receipts"][&id].clone();
    config.extra["runtime_admitted_offers"] =
        serde_json::json!([{ "offer_id": id }, { "offer_id": "bad" }]);
    let slots = owner.prepare_refresh(&mut config, false).await.unwrap();
    assert_eq!(
        config.extra["runtime_admitted_offers"],
        serde_json::json!([{ "offer_id": id }])
    );
    assert!(config.extra["runtime_local_sockets"].get("bad").is_none());
    assert!(config.extra["runtime_local_aliases"].get("bad").is_none());
    if let Some(path) = std::env::var_os("ELASTOS_R27_PRUNED_CONFIG") {
        // Export the exact prepared Init for the model-provider validator check.
        fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
    }
    assert_eq!(slots.len(), 1);
    assert!(slots.contains_key("/runtime/slot-a.sock"));
    assert_eq!(config.extra["offers"].as_array().unwrap().len(), 1);
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r24_failed_launches_have_a_bounded_rate() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    fs::write(&offer.engine.path, b"drift").unwrap();
    for _ in 0..3 {
        assert!(owner
            .ensure("slot-a")
            .await
            .unwrap_err()
            .to_string()
            .contains("digest"));
    }
    assert!(owner
        .ensure("slot-a")
        .await
        .unwrap_err()
        .to_string()
        .contains("rate"));
    owner.release(None).await.unwrap();
}

async fn ask_while_busy(
    owner: &EngineOwner,
    offer: &Arc<Offer>,
) -> oneshot::Receiver<Result<(PathBuf, Generation), StartRefusal>> {
    let (reply, waiting) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(offer.clone(), reply))
        .await
        .unwrap();
    waiting
}

async fn check_answer_and_release(owner: &EngineOwner, socket: &Path) {
    let answer = broker_request(socket.to_str().unwrap(), b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}").await;
    owner.release(None).await.unwrap();
    assert!(answer.contains("\"answer\":\"answer\""), "{answer}");
}

#[tokio::test]
async fn eight_stops_during_recovery_do_not_inherit_an_earlier_failure() {
    use std::sync::atomic::Ordering::SeqCst;
    static READS: AtomicUsize = AtomicUsize::new(0);
    let fixture = Fixture::new();
    let host = plain(|| match READS.fetch_add(1, SeqCst) {
        0 | 1 => Err(LocalLlamaFault::MemoryObservationUnavailable),
        2 => {
            hold_memory_read::<4>();
            ample_memory()
        }
        _ => ample_memory(),
    });
    let owner = fixture
        .owner_on(host, authority(), Default::default())
        .await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let began = Instant::now();
    for _ in 0..2 {
        let failure = owner.ensure("slot-a").await.unwrap_err();
        assert_eq!(
            failure.fault,
            Some(LocalLlamaFault::MemoryObservationUnavailable)
        );
    }

    // The third start is still in admission when Stop reaches the owner.
    let gate = HeldLaunch::<4>;
    let first = ask_while_busy(&owner, &offer).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while R18_ENTERED[4].load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (reply, mut stopped) = oneshot::channel();
    owner
        .requests
        .send(Request::Release(Some(offer.id.clone()), reply))
        .await
        .unwrap();
    actor_barrier(&owner).await;
    assert!(matches!(
        stopped.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    drop(gate);
    stopped.await.unwrap().unwrap();
    assert_eq!(
        first.await.unwrap().unwrap_err().refusal,
        "engine ensure refused: launch cancelled"
    );

    // Seven more questions are stopped while waiting for the same launch slot.
    for _ in 0..7 {
        let waiting = ask_while_busy(&owner, &offer).await;
        owner.release(Some("slot-a")).await.unwrap();
        assert_eq!(
            waiting.await.unwrap().unwrap_err().refusal,
            "engine ensure refused: released"
        );
    }
    assert!(began.elapsed() < LAUNCHES.1);
    assert_eq!(READS.load(SeqCst), 3);
    tokio::time::pause();
    let mut next = ask_while_busy(&owner, &offer).await;
    actor_barrier(&owner).await;
    assert!(matches!(
        next.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    tokio::time::advance(LAUNCHES.1 - began.elapsed()).await;
    tokio::time::resume();
    let (socket, _) = tokio::time::timeout(START_WAIT, next)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(began.elapsed() >= LAUNCHES.1);
    check_answer_and_release(&owner, &socket).await;
}

/// Each Stop of a person ends the engine. Whoever stops three answers in a row and asks again waits for the turn of
/// the next start and gets an answer, and a Stop while it waits is heard at once.
#[tokio::test]
async fn after_quick_stops_the_next_start_waits_for_its_turn() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let began = Instant::now();
    for _ in 0..3 {
        owner.ensure("slot-a").await.unwrap();
        owner.release(Some("slot-a")).await.unwrap();
    }
    let offer = owner.assigned("slot-a").await.unwrap();
    for _ in 0..5 {
        let waiting = ask_while_busy(&owner, &offer).await;
        owner.release(Some("slot-a")).await.unwrap();
        let ended = waiting.await.unwrap().unwrap_err().to_string();
        assert_eq!(ended, "engine ensure refused: released");
        assert!(began.elapsed() < LAUNCHES.1, "the stop waited for the turn");
        assert!(engine_dirs(&fixture).is_empty(), "a fourth engine started");
    }

    let (socket, _) = owner.ensure("slot-a").await.unwrap();
    assert!(began.elapsed() >= LAUNCHES.1, "four starts in ten seconds");
    check_answer_and_release(&owner, &socket).await;
}

#[tokio::test]
async fn r24_busy_warm_probe_and_disconnected_waiter_keep_engine_alive() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let first = owner.ensure("slot-a").await.unwrap();
    let response = broker_request(
        first.0.to_str().unwrap(),
        b"POST /slow-on-probe HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"));
    let (reply, receive) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(
            owner.assigned("slot-a").await.unwrap(),
            reply,
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(receive);
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(
        local_model_broker::process_birth(first.1 .0),
        Some(first.1 .1)
    );
    assert_eq!(first, owner.ensure("slot-a").await.unwrap());
    let response = broker_request(
        first.0.to_str().unwrap(),
        b"POST /slow-on-probe HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"));
    assert_eq!(first, owner.ensure("slot-a").await.unwrap());
    owner.release(None).await.unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn r24_sigstopped_watcher_is_killed_and_reaped_within_configured_timeout() {
    let mut fixture = Fixture::new();
    fixture.config.extra["offers"][0]["adapter"]["settings"]["shutdown_timeout_ms"] =
        serde_json::json!(1000);
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    let mut running = tokio::task::spawn_blocking(move || {
        launch(
            offer,
            &authority(),
            plain(ample_memory),
            &std::sync::atomic::AtomicBool::new(false),
            Default::default(),
        )
    })
    .await
    .unwrap()
    .unwrap();
    let watcher = running.child.process.pid().get();
    assert_eq!(unsafe { libc::kill(watcher, libc::SIGSTOP) }, 0);
    let before = Instant::now();
    let generation = running.child.payload_generation;
    let socket = running.socket.clone();
    running.stop().await.unwrap();
    assert!(before.elapsed() < Duration::from_millis(900));
    assert!(running.child.process.is_reaped());
    absent(generation, &socket, Duration::from_secs(5)).await;
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r24_idle_critical_pressure_releases_engine_after_active_stream_closes() {
    static PRESSURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    fn memory() -> Result<
        elastos_common::local_engine::HostMemory,
        elastos_common::local_engine::LocalLlamaFault,
    > {
        Ok(elastos_common::local_engine::HostMemory {
            total: 8 << 30,
            available: 6 << 30,
            pressure: if PRESSURE.load(std::sync::atomic::Ordering::Acquire) {
                elastos_common::local_engine::MemoryPressure::Critical
            } else {
                elastos_common::local_engine::MemoryPressure::NotReported
            },
        })
    }
    let mut fixture = Fixture::new();
    let (requests, receiver) = mpsc::channel(128);
    let owner = EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    tokio::spawn(actor(
        receiver,
        authority(),
        plain(memory),
        owner.active.clone(),
        Default::default(),
    ));
    owner.refresh(&mut fixture.config).await.unwrap();
    let activity = owner.activity();
    let first = owner.ensure("slot-a").await.unwrap();
    PRESSURE.store(true, std::sync::atomic::Ordering::Release);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        local_model_broker::process_birth(first.1 .0),
        Some(first.1 .1)
    );
    drop(activity);
    absent(first.1, &first.0, Duration::from_secs(3)).await;
    owner.release(None).await.unwrap();
    PRESSURE.store(false, std::sync::atomic::Ordering::Release);
}

#[tokio::test]
async fn r24_launch_checks_cancellation_during_artifact_verification() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    // With cancellation wired through launch, drift must not force a full hash.
    fs::write(&offer.engine.path, b"drift").unwrap();
    let result = tokio::task::spawn_blocking(move || {
        launch(
            offer,
            &authority(),
            EngineHost::THIS_MACHINE,
            &std::sync::atomic::AtomicBool::new(true),
            Default::default(),
        )
    })
    .await
    .unwrap();
    let error = match result {
        Ok(_) => panic!("cancelled launch started"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("cancelled"), "{error}");
    owner.release(None).await.unwrap();
}

// Other engine_owner tests hash at the same time. Only this license carries the
// marker, so only this admission pauses inside the hash.
const ADMISSION_HASH_YIELD_MARKER: &[u8] = b"ELASTOS_ADMISSION_HASH_YIELD_PROBE_v1";

struct AdmissionHashPause {
    worker: std::thread::ThreadId,
    entered: tokio::sync::oneshot::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

static ADMISSION_HASH_PAUSE: std::sync::Mutex<Option<AdmissionHashPause>> =
    std::sync::Mutex::new(None);

struct ClearAdmissionHashPause;

impl Drop for ClearAdmissionHashPause {
    fn drop(&mut self) {
        if let Ok(mut pause) = ADMISSION_HASH_PAUSE.lock() {
            *pause = None;
        }
    }
}

fn chunk_has_admission_hash_marker(chunk: &[u8]) -> bool {
    let marker = ADMISSION_HASH_YIELD_MARKER;
    chunk.len() >= marker.len() && chunk.windows(marker.len()).any(|window| window == marker)
}

fn pause_admission_hash_when_marked(chunk: &[u8]) {
    if !chunk_has_admission_hash_marker(chunk) {
        return;
    }
    let Some(pause) = ADMISSION_HASH_PAUSE
        .lock()
        .expect("admission hash pause")
        .take()
    else {
        return;
    };
    // Same thread as the current_thread worker: blocking here would stall the
    // probe. Leave the counter unchanged so the test fails instead of hanging.
    if std::thread::current().id() == pause.worker {
        return;
    }
    let _ = pause.entered.send(());
    let _ = pause.release.recv();
}

fn stamp_admission_hash_marker(config: &mut ProviderConfig) {
    let engine = std::path::PathBuf::from(
        config.extra["offers"][0]["adapter"]["engine"]["path"]
            .as_str()
            .expect("engine path"),
    );
    let bundle = engine.parent().expect("engine bundle");
    let license = bundle.join("licenses/vendor/LICENSE");
    let receipt_path = bundle.join(".elastos-engine.json");
    let engine_bytes = fs::read(&engine).expect("engine");
    let receipt_bytes = fs::read(&receipt_path).expect("receipt");
    assert!(
        !chunk_has_admission_hash_marker(&engine_bytes)
            && !chunk_has_admission_hash_marker(&receipt_bytes),
        "yield marker must be unique to the license"
    );
    let mut license_bytes = fs::read(&license).expect("license");
    assert!(
        license_bytes.len() + ADMISSION_HASH_YIELD_MARKER.len() < 1024 * 1024,
        "yield marker must sit in one hash chunk"
    );
    assert!(!chunk_has_admission_hash_marker(&license_bytes));
    license_bytes.extend_from_slice(ADMISSION_HASH_YIELD_MARKER);
    fs::write(&license, &license_bytes).expect("stamp license");
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&receipt_bytes).expect("receipt json");
    let license_digest = format!("sha256:{}", hex::encode(Sha256::digest(&license_bytes)));
    let mut stamped = false;
    for entry in receipt["entries"].as_array_mut().expect("receipt entries") {
        if entry["path"] == "licenses/vendor/LICENSE" {
            entry["sha256"] = serde_json::json!(license_digest);
            stamped = true;
        }
    }
    assert!(stamped, "license receipt entry");
    fs::set_permissions(&receipt_path, fs::Permissions::from_mode(0o600)).expect("receipt mode");
    fs::write(
        &receipt_path,
        serde_json::to_vec(&receipt).expect("receipt bytes"),
    )
    .expect("write receipt");
    fs::set_permissions(&receipt_path, fs::Permissions::from_mode(0o400)).expect("receipt mode");
    config.extra["runtime_engine_receipts"]["a"] = serde_json::json!(digest(&receipt_path));
}

#[tokio::test(flavor = "current_thread")]
async fn r24_offer_admission_yields_the_tokio_worker_while_hashing() {
    let mut fixture = Fixture::new();
    stamp_admission_hash_marker(&mut fixture.config);
    let owner = fixture.owner(authority()).await;
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let _clear = ClearAdmissionHashPause;
    *ADMISSION_HASH_PAUSE.lock().expect("admission hash pause") = Some(AdmissionHashPause {
        worker: std::thread::current().id(),
        entered,
        release: release_rx,
    });
    let _hook = elastos_common::local_engine::install_admission_hash_chunk_hook(
        pause_admission_hash_when_marked,
    );
    let progressed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observer = progressed.clone();
    let probe = tokio::spawn(async move {
        if entered_rx.await.is_ok() {
            observer.fetch_add(1, std::sync::atomic::Ordering::Release);
            let _ = release_tx.send(());
        }
    });
    let mut config = fixture.config.clone();
    owner
        .prepare_refresh(&mut config, false)
        .await
        .expect("admission");
    // Close the probe's channel if admission finished without reaching the hook.
    drop(_hook);
    drop(_clear);
    probe.await.expect("probe");
    assert_eq!(
        progressed.load(std::sync::atomic::Ordering::Acquire),
        1,
        "admission hashing held the Tokio worker"
    );
    owner.release(None).await.expect("release");
}

#[tokio::test]
async fn r27_warm_wrong_alias_restarts_live_generation() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let first = owner.ensure("slot-a").await.unwrap();
    let response = broker_request(
        first.0.to_str().unwrap(),
        b"POST /wrong-alias HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"));
    assert_eq!(
        local_model_broker::process_birth(first.1 .0),
        Some(first.1 .1)
    );
    let second = owner.ensure("slot-a").await.unwrap();
    owner.release(None).await.unwrap();
    assert_ne!(first.1, second.1);
    absent(first.1, &first.0, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn r27_reconcile_propagates_stop_failure_and_retains_cleanup_owner() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let (socket, _) = owner.ensure("slot-a").await.unwrap();
    let parent = socket.parent().unwrap();
    let held = parent.with_extension("held");
    fs::rename(parent, &held).unwrap();
    fs::write(parent, b"cleanup failure").unwrap();
    let result = owner.commit_refresh(BTreeMap::new()).await;
    let retry = owner.release(None).await;
    fs::remove_file(parent).unwrap();
    fs::rename(&held, parent).unwrap();
    owner.release(None).await.unwrap();
    assert!(result.is_err());
    assert!(
        retry.is_err(),
        "failed reconcile must retain the generation for cleanup"
    );
}

// A transport-level stop failure also reaches registry callers without a native launcher.
pub(in crate::provider) fn failed_reconcile_owner() -> EngineOwner {
    let (requests, mut receiver) = mpsc::channel(1);
    tokio::spawn(async move {
        while let Some(request) = receiver.recv().await {
            match request {
                Request::Reconcile(_, reply) => {
                    let _ = reply.send(Err("engine release refused: reaper lost".into()));
                }
                Request::Release(_, reply) => {
                    let _ = reply.send(Ok(()));
                }
                _ => panic!("unexpected request"),
            }
        }
    });
    EngineOwner {
        slots: Arc::new(RwLock::new(BTreeMap::new())),
        requests,
        active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    }
}

#[tokio::test]
async fn r27_reconcile_reports_owner_reply_and_transport_failure() {
    let owner = failed_reconcile_owner();
    assert!(owner
        .commit_refresh(BTreeMap::new())
        .await
        .unwrap_err()
        .contains("reaper lost"));
    let (requests, receiver) = mpsc::channel(1);
    drop(receiver);
    let stopped = EngineOwner { requests, ..owner };
    assert!(stopped
        .commit_refresh(BTreeMap::new())
        .await
        .unwrap_err()
        .contains("owner stopped"));
}

#[tokio::test(start_paused = true)]
async fn r27_health_probe_distinguishes_timeout_from_definitive_failure() {
    assert_eq!(
        health_check(async { Probe::Unhealthy }).await,
        Probe::Unhealthy
    );
    assert_eq!(
        health_check(std::future::pending()).await,
        Probe::BusyTimeout
    );
}

#[tokio::test(start_paused = true)]
async fn r30_closing_checks_back_off_and_release_stays_responsive_after_reaper_loss() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let watcher = unsafe { libc::fork() };
    assert!(watcher >= 0);
    if watcher == 0 {
        unsafe { libc::_exit(0) }
    }
    let mut process = elastos_provider_fence::ForkChild::start(watcher).unwrap();
    let (sender, receiver) = oneshot::channel();
    *process.status_mut() = receiver;
    let bind = tempfile::tempdir().unwrap();
    let pid = std::process::id();
    let mut running = Running {
        graphics: None,
        offer: owner.assigned("slot-a").await.unwrap(),
        child: child::Child::with_test_reaper(
            process,
            (pid, local_model_broker::process_birth(pid).unwrap()),
        ),
        socket: bind.path().join("engine.sock"),
        _bind_lock: super::super::checked_executable::create_ipc_liveness_lock(bind.path())
            .unwrap(),
        _bind: bind,
        ready: true,
        closing: true,
        retry_unhealthy: false,
        timed_out: false,
        reaped: false,
        reaper_lost: false,
        retry_at: None,
        retry_delay: Duration::from_millis(25),
        deadline: Instant::now(),
        stop_deadline: None,
        escalate_at: None,
    };
    for millis in [25, 50, 100, 200, 400, 800, 1600, 3200, 5000, 5000] {
        let now = Instant::now();
        assert!(!running.try_finish_stop().unwrap());
        assert_eq!(running.retry_at, Some(now + Duration::from_millis(millis)));
        tokio::time::advance(Duration::from_millis(millis)).await;
    }
    let now = Instant::now();
    assert!(running
        .stop()
        .await
        .unwrap_err()
        .contains("cleanup pending"));
    assert_eq!(Instant::now(), now, "Release waited for a full stop budget");
    drop(sender);
    assert!(running
        .try_finish_stop()
        .unwrap_err()
        .contains("reaper lost"));
    let retry_at = running.retry_at;
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(!running.try_finish_stop().unwrap());
    assert_eq!(
        running.retry_at, retry_at,
        "lost reaper scheduled another retry"
    );
    assert!(running.stop().await.unwrap_err().contains("reaper lost"));
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r33_local_only_drift_still_refuses_and_structural_errors_stay_fatal() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let mut config = fixture.config.clone();
    config.extra["offers"][0]["adapter"]["engine"]["sha256"] =
        serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    assert!(owner.prepare_refresh(&mut config, false).await.is_err());
    for field in ["id", "socket", "receipt"] {
        let mut config = fixture.config.clone();
        config.extra["offers"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id":"hosted", "adapter":{"kind":"openai_compatible_text"}}));
        match field {
            "id" => {
                config.extra["offers"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("id");
            }
            "socket" => {
                config.extra["runtime_local_sockets"] = serde_json::json!({});
            }
            _ => {
                config.extra["runtime_engine_receipts"] = serde_json::json!({});
            }
        }
        assert!(
            owner.prepare_refresh(&mut config, false).await.is_err(),
            "{field}"
        );
    }
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r33_hosted_refresh_prunes_single_drifted_local_offer() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let mut config = fixture.config.clone();
    config.extra["offers"][0]["adapter"]["engine"]["sha256"] =
        serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    config.extra["offers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"id":"hosted", "adapter":{"kind":"open_ai_compatible_text"}}));
    config.extra["runtime_admitted_offers"] = serde_json::json!([{"offer_id":"a"}]);
    config.extra["runtime_pruned_offers"] = serde_json::json!(["earlier"]);
    let slots = owner.prepare_refresh(&mut config, false).await.unwrap();
    assert_eq!(
        config.extra["runtime_pruned_offers"],
        serde_json::json!(["a", "earlier"])
    );
    owner.prepare_refresh(&mut config, false).await.unwrap();
    assert_eq!(
        config.extra["runtime_pruned_offers"],
        serde_json::json!(["a", "earlier"])
    );
    assert!(slots.is_empty());
    assert_eq!(config.extra["offers"].as_array().unwrap().len(), 1);
    assert_eq!(config.extra["offers"][0]["id"], "hosted");
    assert_eq!(config.extra["runtime_local_sockets"], serde_json::json!({}));
    assert_eq!(config.extra["runtime_local_aliases"], serde_json::json!({}));
    assert_eq!(
        config.extra["runtime_admitted_offers"],
        serde_json::json!([])
    );
    owner.commit_refresh(slots).await.unwrap();
    assert!(owner.assigned("slot-a").await.is_err());
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r45_retiring_refresh_prunes_corrupted_bundle_library_instead_of_refusing() {
    let fixture = Fixture::with_bundle(true, true);
    let owner = fixture.owner(authority()).await;
    let offer = owner.assigned("slot-a").await.unwrap();
    fs::write(&offer.libraries[0].1.path, b"corrupted after admission").unwrap();
    owner.commit_refresh(BTreeMap::new()).await.unwrap();
    let mut config = fixture.config.clone();
    let slots = owner.prepare_refresh(&mut config, true).await.unwrap();
    assert!(slots.is_empty());
    assert_eq!(config.extra["offers"].as_array().unwrap().len(), 0);
    assert_eq!(
        config.extra["runtime_pruned_offers"],
        serde_json::json!(["a"])
    );
    assert_eq!(config.extra["runtime_local_sockets"], serde_json::json!({}));
    assert_eq!(config.extra["runtime_local_aliases"], serde_json::json!({}));
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r45_retiring_refresh_prunes_invalid_weight_binding_instead_of_refusing() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let mut config = fixture.config.clone();
    config.extra["offers"][0]["adapter"]["model"]["sha256"] =
        serde_json::json!(format!("sha256:{}", "g".repeat(64)));
    let slots = owner.prepare_refresh(&mut config, true).await.unwrap();
    assert!(slots.is_empty());
    assert_eq!(config.extra["offers"].as_array().unwrap().len(), 0);
    assert_eq!(
        config.extra["runtime_pruned_offers"],
        serde_json::json!(["a"])
    );
    assert_eq!(config.extra["runtime_local_sockets"], serde_json::json!({}));
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r45_non_retiring_refresh_still_refuses_local_only_drift() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    let mut config = fixture.config.clone();
    config.extra["offers"][0]["adapter"]["model"]["sha256"] =
        serde_json::json!(format!("sha256:{}", "g".repeat(64)));
    assert!(owner.prepare_refresh(&mut config, false).await.is_err());
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r45_retiring_refresh_keeps_structural_errors_fatal() {
    let fixture = Fixture::new();
    let owner = fixture.owner(authority()).await;
    for field in ["id", "socket", "receipt"] {
        let mut config = fixture.config.clone();
        match field {
            "id" => {
                config.extra["offers"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("id");
            }
            "socket" => {
                config.extra["runtime_local_sockets"] = serde_json::json!({});
            }
            _ => {
                config.extra["runtime_engine_receipts"] = serde_json::json!({});
            }
        }
        assert!(
            owner.prepare_refresh(&mut config, true).await.is_err(),
            "{field}"
        );
    }
    owner.release(None).await.unwrap();
}

/// The pid Runtime's one reaper waits on: the watcher on macOS, the engine on Linux.
fn reaper_pid(engine: u32) -> libc::pid_t {
    #[cfg(target_os = "macos")]
    {
        let listed = std::process::Command::new("/bin/ps")
            .args(["-o", "ppid=", "-p", &engine.to_string()])
            .test_output()
            .unwrap();
        String::from_utf8(listed.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
    #[cfg(not(target_os = "macos"))]
    {
        engine as libc::pid_t
    }
}

// A stop that cannot finish must not hold the owner. Linux stops with SIGKILL,
// so SIGSTOP alone wedges nothing there: the fence's reap hold keeps the one
// reaper from answering on both hosts, and macOS also stops the watcher.
#[tokio::test]
async fn r39_wedged_stop_keeps_the_owner_serving_other_requests() {
    use elastos_provider_fence::process_group::test_hooks::set_reap_hold_pid;
    let _hold_tests = child::tests::REAP_HOLD_LOCK.lock().await;
    struct Unhold;
    impl Drop for Unhold {
        fn drop(&mut self) {
            set_reap_hold_pid(0);
        }
    }
    let mut fixture = Fixture::new();
    fixture.config.extra["offers"][0]["adapter"]["settings"]["shutdown_timeout_ms"] =
        serde_json::json!(4000);
    let owner = fixture.owner(authority()).await;
    let generation = owner.ensure("slot-a").await.unwrap();
    let offer = owner.assigned("slot-a").await.unwrap();
    let held = reaper_pid(generation.1 .0);
    let _unhold = Unhold;
    set_reap_hold_pid(held);
    #[cfg(target_os = "macos")]
    assert_eq!(unsafe { libc::kill(held, libc::SIGSTOP) }, 0);
    let (reply, mut wedged) = oneshot::channel();
    owner
        .requests
        .send(Request::Release(Some(offer.id.clone()), reply))
        .await
        .unwrap();
    // The owner's queue is ordered: each request below is behind that release.
    let bound = Duration::from_millis(50);
    let (reply, kept) = oneshot::channel();
    owner
        .requests
        .send(Request::Reconcile(
            vec![(offer.id.clone(), offer.alias.clone())],
            reply,
        ))
        .await
        .unwrap();
    tokio::time::timeout(bound, kept)
        .await
        .expect("Reconcile waited for the wedged stop")
        .unwrap()
        .unwrap();
    let (reply, other) = oneshot::channel();
    owner
        .requests
        .send(Request::Release(Some("another-offer".into()), reply))
        .await
        .unwrap();
    tokio::time::timeout(bound, other)
        .await
        .expect("a Release for another offer waited for the wedged stop")
        .unwrap()
        .unwrap();
    owner.provider_exited().await;
    let refused = tokio::time::timeout(bound, owner.ensure("slot-a"))
        .await
        .expect("the provider exit was not served during the wedged stop")
        .unwrap_err();
    assert!(refused.to_string().contains("provider exited"), "{refused}");
    assert!(
        matches!(wedged.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
        "the stop finished early, so nothing above was served during a wedge"
    );
    set_reap_hold_pid(0);
    tokio::time::timeout(Duration::from_secs(5), wedged)
        .await
        .expect("the released reaper did not finish the stop")
        .unwrap()
        .unwrap();
    absent(generation.1, &generation.0, Duration::from_secs(5)).await;
}

// A wall-clock watchdog also frees a deliberately regressed synchronous wait:
// Tokio timeouts alone cannot run when the single actor worker is blocked.
struct WaitpidHold {
    done: Option<std::sync::mpsc::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl WaitpidHold {
    fn new(pid: libc::pid_t) -> Self {
        use elastos_provider_fence::process_group::test_hooks::set_waitpid_hold_pid;
        set_waitpid_hold_pid(pid);
        let (done, pending) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = pending.recv_timeout(Duration::from_secs(3));
            set_waitpid_hold_pid(0);
        });
        Self {
            done: Some(done),
            worker: Some(worker),
        }
    }
}
impl Drop for WaitpidHold {
    fn drop(&mut self) {
        let _ = self.done.take().unwrap().send(());
        self.worker.take().unwrap().join().unwrap();
    }
}

#[tokio::test]
async fn next_question_waits_for_the_old_reap_and_socket_cleanup() {
    let _serial = child::tests::REAP_HOLD_LOCK.lock().await;
    for block_cleanup in [false, true] {
        let fixture = Fixture::new();
        let owner = fixture.owner(authority()).await;
        let (old, generation) = owner.ensure("slot-a").await.unwrap();
        let offer = owner.assigned("slot-a").await.unwrap();
        let gate = WaitpidHold::new(reaper_pid(generation.0));
        let (reply, mut stopped) = oneshot::channel();
        owner
            .requests
            .send(Request::Release(Some(offer.id.clone()), reply))
            .await
            .unwrap();
        let mut next = ask_while_busy(&owner, &offer).await;
        actor_barrier(&owner).await;
        assert!(matches!(
            stopped.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            next.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_ipc_live(engine_ipc_root(&old));
        assert_eq!(engine_dirs(&fixture).len(), ENGINE_COPIES);

        let parent = old.parent().unwrap();
        let held = parent.with_extension("held");
        if block_cleanup {
            fs::rename(parent, &held).unwrap();
            fs::write(parent, b"cleanup failure").unwrap();
        }
        drop(gate);
        let release = stopped.await.unwrap();
        let result = tokio::time::timeout(START_WAIT, next)
            .await
            .unwrap()
            .unwrap();
        let restarted = if block_cleanup {
            assert!(release.unwrap_err().contains("socket cleanup"));
            let refusal = result.unwrap_err();
            assert!(refusal.refusal.contains("socket cleanup"));
            assert_eq!(
                serde_json::to_value(refusal).unwrap()["fault"]["code"],
                "stop_unconfirmed"
            );
            assert_ipc_live(engine_ipc_root(&old));
            fs::remove_file(parent).unwrap();
            fs::rename(held, parent).unwrap();
            owner.ensure("slot-a").await.unwrap()
        } else {
            release.unwrap();
            result.unwrap()
        };
        assert_ne!(restarted.1, generation);
        assert!(!engine_ipc_root(&old).exists());
        check_answer_and_release(&owner, &restarted.0).await;
    }
}

#[tokio::test]
async fn r41_waitpid_hold_keeps_begin_stop_and_escalation_responsive() {
    let _serial = child::tests::REAP_HOLD_LOCK.lock().await;
    let mut fixture = Fixture::new();
    fixture.config.extra["offers"][0]["adapter"]["settings"]["shutdown_timeout_ms"] =
        serde_json::json!(200);
    let owner = fixture.owner(authority()).await;
    let generation = owner.ensure("slot-a").await.unwrap();
    let offer = owner.assigned("slot-a").await.unwrap();
    let held = reaper_pid(generation.1 .0);
    let gate = WaitpidHold::new(held);
    #[cfg(target_os = "macos")]
    assert_eq!(unsafe { libc::kill(held, libc::SIGSTOP) }, 0);
    let (reply, stopped) = oneshot::channel();
    let began = std::time::Instant::now();
    owner
        .requests
        .send(Request::Release(Some(offer.id.clone()), reply))
        .await
        .unwrap();
    let bound = Duration::from_millis(50);
    for past_escalation in [false, true] {
        if past_escalation {
            tokio::time::sleep(Duration::from_millis(140)).await;
        }
        let answered = std::time::Instant::now();
        tokio::time::timeout(bound, owner.network_isolation())
            .await
            .expect("Isolation blocked in stop");
        assert!(answered.elapsed() < bound, "stop pinned the actor worker");
        let (reply, reconciled) = oneshot::channel();
        owner
            .requests
            .send(Request::Reconcile(
                vec![(offer.id.clone(), offer.alias.clone())],
                reply,
            ))
            .await
            .unwrap();
        tokio::time::timeout(bound, reconciled)
            .await
            .expect("Reconcile blocked in stop")
            .unwrap()
            .unwrap();
        let (reply, other) = oneshot::channel();
        owner
            .requests
            .send(Request::Release(Some("other".into()), reply))
            .await
            .unwrap();
        tokio::time::timeout(bound, other)
            .await
            .expect("other Release blocked in stop")
            .unwrap()
            .unwrap();
    }
    let error = tokio::time::timeout(Duration::from_millis(150), stopped)
        .await
        .expect("release missed deadline")
        .unwrap()
        .unwrap_err();
    assert_eq!(error, "engine release refused: reap timeout");
    assert!(began.elapsed() < Duration::from_millis(350));
    owner.provider_exited().await;
    let refused = tokio::time::timeout(bound, owner.ensure("slot-a"))
        .await
        .unwrap()
        .unwrap_err();
    assert!(refused.to_string().contains("provider exited"));
    drop(gate);
    absent(generation.1, &generation.0, Duration::from_secs(5)).await;
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r41_reconcile_refuses_retired_switch_and_deferred_but_keeps_valid_waiter() {
    let _serial = child::tests::REAP_HOLD_LOCK.lock().await;
    let mut fixture = Fixture::new();
    fixture.config.extra["offers"][0]["adapter"]["settings"]["shutdown_timeout_ms"] =
        serde_json::json!(2000);
    let mut b = fixture.config.extra["offers"][0].clone();
    b["id"] = serde_json::json!("b");
    fixture.config.extra["offers"]
        .as_array_mut()
        .unwrap()
        .push(b);
    fixture.config.extra["runtime_local_sockets"]["b"] = serde_json::json!("slot-b");
    fixture.config.extra["runtime_engine_receipts"]["b"] =
        fixture.config.extra["runtime_engine_receipts"]["a"].clone();
    let owner = fixture.owner(authority()).await;
    let generation = owner.ensure("slot-a").await.unwrap();
    let first = owner.assigned("slot-a").await.unwrap();
    let second = owner.assigned("slot-b").await.unwrap();
    let gate = WaitpidHold::new(reaper_pid(generation.1 .0));
    let (reply, mut switching) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(second.clone(), reply))
        .await
        .unwrap();
    let (reply, mut deferred) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(second, reply))
        .await
        .unwrap();
    let (reply, mut valid) = oneshot::channel();
    owner
        .requests
        .send(Request::Ensure(first.clone(), reply))
        .await
        .unwrap();
    let bound = Duration::from_millis(50);
    tokio::time::timeout(bound, owner.network_isolation())
        .await
        .unwrap();
    for waiter in [&mut switching, &mut deferred, &mut valid] {
        assert!(matches!(
            waiter.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }
    let (reply, reconciled) = oneshot::channel();
    owner
        .requests
        .send(Request::Reconcile(
            vec![(first.id.clone(), first.alias.clone())],
            reply,
        ))
        .await
        .unwrap();
    tokio::time::timeout(bound, reconciled)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    for waiter in [switching, deferred] {
        let error = tokio::time::timeout(bound, waiter)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.to_string(), "engine ensure refused: retired");
    }
    assert!(matches!(
        valid.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    drop(gate);
    let restarted = tokio::time::timeout(START_WAIT, valid)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_ne!(restarted.1, generation.1);
    owner.release(None).await.unwrap();
}

#[tokio::test]
async fn r42_cold_health_timeout_reaches_broker_before_run_timeout() {
    let mut fixture = Fixture::with_cold_hold();
    let broker_path = fixture._root.path().join("health.sock");
    let slot = broker_path.to_str().unwrap();
    fixture.config.extra["runtime_local_sockets"]["a"] = serde_json::json!(slot);
    fixture.config.extra["offers"][0]["adapter"]["settings"]["health_timeout_ms"] =
        serde_json::json!(200);
    let owner = fixture.owner(authority()).await;
    let pid = std::process::id();
    let broker = local_model_broker::start(
        slot,
        owner.clone(),
        Arc::new(std::sync::atomic::AtomicU32::new(pid)),
        Arc::new(std::sync::atomic::AtomicU64::new(
            local_model_broker::process_birth(pid).unwrap(),
        )),
        local_model_broker::BrokerBudget::new(),
    )
    .unwrap();
    // COLD_HOLD cannot bind its health socket until stdin receives a byte.
    // The owner keeps that pipe open and sends no bytes. The gate stays closed
    // through this reply and reap, so startup cannot complete first. START_WAIT
    // is only a watchdog, including macOS checked-image preparation in launch.
    let response = broker_request_with_timeout(
        slot,
        b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\n\r\n",
        START_WAIT,
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
    let refusal: StartRefusal =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    // The broker reply follows the owner's completed stop, before any cleanup
    // request from this test can hide a retained generation or socket owner.
    let stopped = owner.network_isolation().await.is_none();
    let removed_copies = engine_dirs(&fixture).is_empty();
    owner.release(None).await.unwrap();
    broker.abort();
    assert!(stopped, "broker replied while the generation was retained");
    assert!(removed_copies);
    assert_eq!(
        refusal.fault,
        Some(elastos_common::local_engine::LocalLlamaFault::Timeout),
        "{refusal:?}"
    );
}

#[cfg(target_os = "macos")]
pub(super) use graphics::{observe_start, observe_window};

#[cfg(target_os = "macos")]
#[path = "engine_graphics.rs"]
mod graphics;
