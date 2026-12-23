//! The host-test harness every Bus v1 component capsule of the capsule kit
//! shares (kit item A2): a fake Runtime bridge behind the Bus hostcall, a run
//! of the built component in the Runtime's own `ComponentProvider`, the
//! Runtime's own admission import check, and a fuel runner.
//!
//! Moved here from `examples/photo-viewer/host-test/tests/component.rs`. Each
//! capsule's own `host-test/tests/component.rs` keeps its fixtures and tests.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use elastos_common::localhost::canonicalize_resource_uri as one_name;
use elastos_common::CapsuleManifest;
use elastos_compute::ComputeProvider;
use elastos_server::worker_load_home::app_provider;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

// This test code stands in for the Runtime's launch by CID, which does not exist yet.
pub mod stand_in;
use stand_in::dispatch_principal;
pub use stand_in::StandInBinding;
pub use stand_in::{dispatch, record_loaded_instance, STAND_IN_TEST_PRINCIPAL};

#[cfg(test)]
mod stand_in_tests;

// --- fake Runtime bridge ---------------------------------------------------------

#[derive(Default)]
pub struct Bridge {
    pub objects: BTreeMap<String, Vec<u8>>,
    pub allowed: BTreeSet<(String, String)>,
    pub issued: BTreeMap<String, (String, String)>,
    pub written: BTreeMap<String, String>,
    pub lines: Vec<Value>,
    pub bytes_served: BTreeMap<String, usize>,
    pub provider_errors: BTreeMap<String, String>,
    pub stand_in: Option<StandInBinding>,
    /// A content launch: launch names are answered from `objects` and
    /// `allowed` like any other, a grant on a pattern ending in `*` covering
    /// the names under it. Off, every launch name answers `not_found`.
    pub launch: bool,
}

impl Bridge {
    /// A bridge holding a list object at `list`
    /// (`{"schema": schema, "items": [{"uri": ...}, ...]}` for `objects`),
    /// each object, a read grant on the list and on each object, and a write
    /// grant on `output`.
    pub fn with_list<S: AsRef<str>>(
        list: &str,
        schema: &str,
        output: &str,
        objects: &[(S, Vec<u8>)],
    ) -> Self {
        let items: Vec<Value> = objects
            .iter()
            .map(|(uri, _)| json!({ "uri": uri.as_ref() }))
            .collect();
        let mut bridge = Bridge::default();
        bridge.put(
            list,
            serde_json::to_vec(&json!({ "schema": schema, "items": items })).unwrap(),
        );
        bridge.allow(list, "read");
        bridge.allow(output, "write");
        for (uri, bytes) in objects {
            bridge.put(uri.as_ref(), bytes.clone());
            bridge.allow(uri.as_ref(), "read");
        }
        bridge
    }

    pub fn put(&mut self, uri: &str, bytes: Vec<u8>) {
        self.objects.insert(uri.to_string(), bytes);
    }

    pub fn allow(&mut self, uri: &str, action: &str) {
        self.allowed.insert((uri.to_string(), action.to_string()));
    }

    pub fn deny(&mut self, uri: &str, action: &str) {
        self.allowed.remove(&(uri.to_string(), action.to_string()));
    }

    pub fn invokes_on(&self, uri: &str) -> usize {
        self.lines
            .iter()
            .filter(|line| {
                line["request"]["type"] == "resource_invoke" && line["request"]["uri"] == uri
            })
            .count()
    }

    pub fn answer(&mut self, line: &str) -> Value {
        let envelope: Value = serde_json::from_str(line).expect("bridge line is JSON");
        self.lines.push(envelope.clone());
        let id = envelope["id"].clone();
        let request = &envelope["request"];
        let response = match request["type"].as_str() {
            Some("request_capability") => self.capability(request),
            Some("resource_invoke") => self.invoke(request),
            other => error("invalid", &format!("unexpected request type {other:?}")),
        };
        json!({ "id": id, "response": response })
    }

    pub fn capability(&mut self, request: &Value) -> Value {
        let resource = request["resource"].as_str().unwrap_or_default().to_string();
        let action = request["action"].as_str().unwrap_or_default().to_string();
        // The Runtime answers a launch name itself, at once. Unless the bridge
        // plays a content launch, the answer is the one it gives with none.
        if one_name(&resource).starts_with("localhost://launch/") && !self.launch {
            return error(
                "not_found",
                "no content launch binds this name for this capsule",
            );
        }
        // As the Runtime does: either spelling of a name is the same name.
        let named = |(name, act): &(String, String)| {
            one_name(name) == one_name(&resource) && *act == action
        };
        if !self.allowed.iter().any(named) {
            return error("denied", &format!("no {action} grant for {resource}"));
        }
        let token = format!("token-{}", self.issued.len() + 1);
        self.issued.insert(token.clone(), (resource, action));
        json!({ "type": "capability_token", "token": token })
    }

    fn object(&self, uri: &str) -> Option<&Vec<u8>> {
        let mut objects = self.objects.iter();
        objects
            .find(|(name, _)| one_name(name) == one_name(uri))
            .map(|(_, bytes)| bytes)
    }

    pub fn invoke(&mut self, request: &Value) -> Value {
        let uri = request["uri"].as_str().unwrap_or_default().to_string();
        let operation = request["operation"].as_str().unwrap_or_default();
        let body = &request["body"];
        let token = request["token"].as_str().unwrap_or_default();
        if token.is_empty() {
            return error(
                "missing_token",
                "resource_invoke requires a capability token",
            );
        }
        let action = match operation {
            "read" => "read",
            "digest" => "read",
            "write" => "write",
            _ => return error("invalid_resource_invoke", "unsupported operation"),
        };
        match self.issued.get(token) {
            Some((resource, granted)) if covers(resource, &uri) && granted == action => {}
            _ => return error("capability_denied", "Capability validation failed"),
        }
        if body["path"].as_str() != Some(uri.as_str()) {
            return error("invalid_resource_invoke", "path must equal the resource");
        }
        let result = if operation == "digest" {
            let only_path = body
                .as_object()
                .is_some_and(|object| object.keys().all(|key| key == "path"));
            if !only_path {
                json!({ "status": "error", "code": "invalid_request", "message": "digest takes only path" })
            } else {
                match self.object(&uri) {
                    None => {
                        json!({ "status": "error", "code": "read_failed", "message": "not found" })
                    }
                    Some(bytes) => json!({
                        "status": "ok",
                        "data": {
                            "path": uri,
                            "size": bytes.len(),
                            "algorithm": "sha256",
                            "sha256": format!("{:x}", Sha256::digest(bytes)),
                        },
                    }),
                }
            }
        } else if let Some(problem) = provider_body_problem(action, body) {
            json!({ "status": "error", "code": "invalid_request", "message": problem })
        } else if let Some(message) = self.provider_errors.get(&uri) {
            json!({ "status": "error", "code": "read_failed", "message": message })
        } else if action == "read" {
            match self.object(&uri) {
                None => json!({ "status": "error", "code": "read_failed", "message": "not found" }),
                Some(bytes) => {
                    // resource_bridge.rs:594-604
                    let start = body["offset"].as_u64().unwrap_or(0) as usize;
                    let window: Vec<u8> = if start >= bytes.len() {
                        Vec::new()
                    } else {
                        let length = body["length"].as_u64().unwrap() as usize;
                        let end = start.saturating_add(length).min(bytes.len());
                        bytes[start..end].to_vec()
                    };
                    *self.bytes_served.entry(uri.clone()).or_default() += window.len();
                    json!({ "status": "ok", "data": { "content": window, "size": window.len() } })
                }
            }
        } else {
            let content: Vec<u8> = serde_json::from_value(body["content"].clone()).unwrap();
            let written = content.len();
            self.written
                .insert(uri.clone(), String::from_utf8(content).unwrap());
            json!({ "status": "ok", "data": { "bytes_written": written } })
        };
        json!({ "type": "resource_result", "result": result, "audit": "component-invoke:test" })
    }
}

/// A grant covers its own name and, on a content launch, a launch pattern
/// ending in `*` covers the names under it.
fn covers(granted: &str, uri: &str) -> bool {
    let (granted, uri) = (one_name(granted), one_name(uri));
    granted == uri
        || granted.starts_with("localhost://launch/")
            && granted
                .strip_suffix('*')
                .is_some_and(|prefix| uri.starts_with(prefix))
}

/// What the localhost provider would refuse in this body
/// (`elastos/capsules/localhost-provider/src/main.rs:25-48`, unknown fields
/// refused; `length` required here because the provider underflows without it).
pub fn provider_body_problem(action: &str, body: &Value) -> Option<String> {
    let allowed: &[&str] = match action {
        "read" => &["path", "offset", "length", "encoding"],
        _ => &["path", "content", "append"],
    };
    let object = body.as_object()?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Some(format!("unknown field `{key}`"));
    }
    if action == "read" {
        return (!body["length"].is_u64()).then(|| "read must name a length".into());
    }
    if serde_json::from_value::<Vec<u8>>(body["content"].clone()).is_err() {
        return Some("write content must be a byte array".into());
    }
    (!body["append"].is_boolean()).then(|| "write must say append".into())
}

pub fn error(code: &str, message: &str) -> Value {
    json!({ "type": "error", "code": code, "message": message })
}

/// A Home folder with the app worker of this checkout. The owner's `dev_mode`
/// lets a Home without a signed release start it, as a developer's Home does.
fn home_with_worker() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let elastos = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../elastos");
        let built = Command::new(env!("CARGO"))
            .current_dir(elastos)
            .args(["build", "--locked", "-p", "elastos-component-worker"])
            .arg("--message-format=json")
            .output()
            .expect("cargo builds the app worker");
        let said = String::from_utf8_lossy(&built.stderr);
        assert!(
            built.status.success(),
            "the app worker does not build: {said}"
        );
        let worker = String::from_utf8(built.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find_map(|row| row["executable"].as_str().map(PathBuf::from))
            .expect("cargo names the app worker");
        let home = worker.with_file_name("capsule-v1-host-test-home");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        // Test processes can share this folder. Each file appears whole, and one
        // that is right already stays, because another test may be starting it.
        let place = |bytes: Vec<u8>, mode: u32, to: PathBuf| {
            if std::fs::read(&to).is_ok_and(|found| found == bytes) {
                return;
            }
            let mine = to.with_extension(std::process::id().to_string());
            std::fs::write(&mine, bytes).unwrap();
            std::fs::set_permissions(&mine, PermissionsExt::from_mode(mode)).unwrap();
            std::fs::rename(mine, to).unwrap();
        };
        let bytes = std::fs::read(&worker).unwrap();
        let installed = home.join("bin").join(worker.file_name().unwrap());
        place(bytes, 0o755, installed);
        place(
            b"dev_mode = true\n".to_vec(),
            0o600,
            home.join("config.toml"),
        );
        home
    })
}

/// Loads and starts the capsule in `capsule_dir` once in `ComponentProvider`,
/// the way Home does it: the app runs in a worker process of its own.
/// Returns the Runtime's result and the bridge after the run.
pub async fn run(
    capsule_dir: &Path,
    manifest: CapsuleManifest,
    bridge: Bridge,
) -> (Result<(), String>, Bridge) {
    let bridge = Arc::new(Mutex::new(bridge));
    let provider = app_provider(home_with_worker());
    let host = bridge.clone();
    provider.set_bus_hostcall(Arc::new(move |line, capsule, principal| {
        let response = dispatch_principal(&mut host.lock().unwrap(), line, capsule, principal);
        Ok(response.to_string())
    }));
    let handle = provider
        .load(capsule_dir, manifest)
        .await
        .expect("ComponentProvider loads the capsule");
    provider
        .set_bridge_principal(&handle.id, Some(STAND_IN_TEST_PRINCIPAL.into()))
        .await;
    record_loaded_instance(&mut bridge.lock().unwrap(), &handle.id.0);
    let result = provider.start(&handle).await.map_err(|err| err.to_string());
    // The provider keeps the hostcall, so take the state out through the lock.
    let bridge = std::mem::take(&mut *bridge.lock().unwrap());
    (result, bridge)
}

/// The component's import and export names, as Wasmtime reads them.
pub fn imports_and_exports(component: &Path) -> (Vec<String>, Vec<String>) {
    // The Runtime engine uses signal traps. Wasmtime keeps one trap mode per
    // process, so this engine uses that mode too.
    let mut config = wasmtime::Config::new();
    config.wasm_component_model(true);
    config.macos_use_mach_ports(false);
    let engine = wasmtime::Engine::new(&config).unwrap();
    let component = wasmtime::component::Component::from_file(&engine, component).unwrap();
    let ty = component.component_type();
    let imports = ty
        .imports(&engine)
        .map(|(name, _)| name.to_string())
        .collect();
    let exports = ty
        .exports(&engine)
        .map(|(name, _)| name.to_string())
        .collect();
    (imports, exports)
}

// --- the Runtime's admission import check -----------------------------------------
//
// The check is the Runtime's own (`elastos/crates/elastos-server/src/component.rs`),
// exported at the crate root of elastos-server so this harness can call it (kit
// item A2). There is no copy here: the copy drifted — it never gained the parse
// caps — so a component the Runtime refuses could pass these host tests.
pub use elastos_server::{validate_component_imports, ALLOWED_BUS_IMPORTS};

// --- fuel measurement ---------------------------------------------------------------
//
// ComponentProvider fixes fuel at 100_000_000 (`component.rs:28`) and reports a
// trap without its cause (`component.rs:134` formats only the outer context).
// This runner uses the same world, engine config and store limits, but its own
// Store, so it can read how much fuel a run used.

pub mod measure {
    use std::path::Path;

    use super::Bridge;
    use serde_json::{json, Value};
    use wasmtime::component::{bindgen, Access, Component, HasSelf, Linker};
    use wasmtime::{AsContext, Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

    bindgen!({
        path: "../../../elastos/wit",
        world: "product-capsule-v1",
        imports: {
            "elastos:bus/capabilities.request": store,
            "elastos:bus/providers.invoke": store,
        },
    });

    use elastos::bus::types::{
        BusError, CapabilityGrant, CapabilityRequest, IdentityContext, InvokeRequest,
        InvokeResponse, RuntimeInfo,
    };

    pub const RUNTIME_FUEL: u64 = 100_000_000;

    /// Guest fuel for a run and each write from its grant to its invocation.
    #[derive(Debug)]
    pub struct RunFuel {
        pub total: u64,
        pub write_steps: Vec<u64>,
    }

    struct State {
        bridge: Bridge,
        capsule: String,
        limits: StoreLimits,
        after_write_grant: Option<u64>,
        write_steps: Vec<u64>,
    }

    fn bus_error(response: &Value) -> BusError {
        let message = response["message"].as_str().unwrap_or_default().to_string();
        match response["code"].as_str().unwrap_or_default() {
            "denied" | "capability_denied" | "missing_token" | "invalid_token" => {
                BusError::Denied(message)
            }
            // As the Runtime's component provider maps it.
            "not_found" => BusError::NotFound(message),
            _ => BusError::Invalid(message),
        }
    }

    impl elastos::bus::types::Host for State {}

    impl elastos::bus::runtime::Host for State {
        fn info(&mut self) -> RuntimeInfo {
            self.after_write_grant = None;
            RuntimeInfo {
                abi: "elastos.component/v1".into(),
                runtime_version: "host-test".into(),
            }
        }
    }

    impl elastos::bus::identity::Host for State {
        fn context(&mut self) -> IdentityContext {
            self.after_write_grant = None;
            IdentityContext {
                principal: Some("person:local:test".into()),
                capsule: self.capsule.clone(),
                session: self.capsule.clone(),
                device: None,
            }
        }
    }

    impl elastos::bus::capabilities::Host for State {}

    impl elastos::bus::capabilities::HostWithStore<State> for HasSelf<State> {
        fn request(
            mut host: Access<'_, State, Self>,
            request: CapabilityRequest,
        ) -> Result<CapabilityGrant, BusError> {
            host.get().after_write_grant = None;
            let response = host.get().bridge.capability(&json!({
                "resource": request.resource,
                "action": request.actions[0],
            }));
            match response["token"].as_str() {
                Some(token) => {
                    if request.actions.first().map(String::as_str) == Some("write") {
                        let remaining = host.as_context().get_fuel().unwrap();
                        host.get().after_write_grant = Some(remaining);
                    }
                    Ok(CapabilityGrant {
                        id: token.into(),
                        resource: request.resource,
                        actions: request.actions,
                        expires_at_ms: None,
                    })
                }
                None => Err(bus_error(&response)),
            }
        }
    }

    impl elastos::bus::providers::Host for State {}

    impl elastos::bus::providers::HostWithStore<State> for HasSelf<State> {
        fn invoke(
            mut host: Access<'_, State, Self>,
            request: InvokeRequest,
        ) -> Result<InvokeResponse, BusError> {
            // Every hostcall ends the pending interval. Only the immediately
            // following write invocation is a write step.
            if let ("write", Some(before)) = (
                request.operation.as_str(),
                host.get().after_write_grant.take(),
            ) {
                let remaining = host.as_context().get_fuel().unwrap();
                host.get()
                    .write_steps
                    .push(before.checked_sub(remaining).expect("fuel is monotonic"));
            }
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let response = host.get().bridge.invoke(&json!({
                "uri": request.resource,
                "operation": request.operation,
                "body": body,
                "token": request.grant.unwrap_or_default(),
            }));
            if response["type"] != "resource_result" {
                return Err(bus_error(&response));
            }
            let result = &response["result"];
            Ok(InvokeResponse {
                status: result["status"].as_str().unwrap_or("ok").into(),
                body: serde_json::to_vec(result).unwrap(),
                audit: None,
            })
        }
    }

    /// Runs `component` (as capsule `capsule`) once with `fuel`. Returns the
    /// outcome and the fuel used.
    ///
    /// The engine is the Runtime's version of Wasmtime (the manifest pins the
    /// same one), set up for measuring only: fuel on, the store limits below.
    /// It has no epoch deadline and none of the Runtime's compile caps, so a
    /// number from here is the guest's fuel on that engine version, not a
    /// statement about the Runtime's time limit or what it refuses to compile.
    pub fn run(
        bridge: Bridge,
        component: &Path,
        capsule: &str,
        fuel: u64,
    ) -> (Result<(), String>, u64) {
        let (outcome, fuel) = run_detailed(bridge, component, capsule, fuel);
        (outcome, fuel.total)
    }

    /// Like `run`, with guest fuel between a successful write grant and the
    /// immediately following write invocation. A missing write has no entry.
    /// Host work consumes no guest fuel; lowering and lifting at the Bus
    /// boundary are included. Any intervening hostcall clears the interval.
    pub fn run_detailed(
        bridge: Bridge,
        component: &Path,
        capsule: &str,
        fuel: u64,
    ) -> (Result<(), String>, RunFuel) {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.consume_fuel(true);
        // The Runtime engine uses signal traps. Wasmtime keeps one trap mode
        // per process, so this measuring engine uses that mode too.
        config.macos_use_mach_ports(false);
        let engine = Engine::new(&config).unwrap();
        let component = Component::from_file(&engine, component).unwrap();
        let limits = StoreLimitsBuilder::new()
            .memory_size(128 * 1024 * 1024)
            .instances(16)
            .tables(32)
            .memories(4)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(
            &engine,
            State {
                bridge,
                capsule: capsule.to_string(),
                limits,
                after_write_grant: None,
                write_steps: Vec::new(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_fuel(fuel).unwrap();
        let mut linker = Linker::new(&engine);
        ProductCapsuleV1::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).unwrap();
        let bindings = ProductCapsuleV1::instantiate(&mut store, &component, &linker).unwrap();
        let outcome = match bindings.elastos_bus_lifecycle().call_run(&mut store) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(format!("{err:?}")),
            Err(trap) => Err(format!("{:?}", trap.root_cause())),
        };
        let used = fuel - store.get_fuel().unwrap();
        let write_steps = std::mem::take(&mut store.data_mut().write_steps);
        (
            outcome,
            RunFuel {
                total: used,
                write_steps,
            },
        )
    }
}

// --- one owner ----------------------------------------------------------------------

#[cfg(test)]
mod admission_owner_tests {
    type Check = fn(&[u8]) -> Result<(), String>;

    #[test]
    fn the_kit_calls_the_runtimes_admission_check_not_a_copy() {
        assert!(
            std::ptr::fn_addr_eq(
                crate::validate_component_imports as Check,
                elastos_server::validate_component_imports as Check,
            ),
            "capsule-v1-host-test's admission check is not \
             elastos-server::validate_component_imports: a local copy of the \
             Runtime's admission check is back in the kit (kit item A2)"
        );
    }

    #[test]
    fn the_kit_reads_the_runtimes_import_table() {
        assert!(
            std::ptr::eq(
                crate::ALLOWED_BUS_IMPORTS as *const [&str],
                elastos_server::ALLOWED_BUS_IMPORTS as *const [&str],
            ),
            "capsule-v1-host-test's ALLOWED_BUS_IMPORTS is not the Runtime's \
             table: a second allowlist is back in the kit (kit item A2)"
        );
    }
}
