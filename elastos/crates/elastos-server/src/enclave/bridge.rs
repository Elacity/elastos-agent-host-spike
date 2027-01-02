//! One slot per admitted guest activation. Only its authenticated shell can detach it.
use super::manager::MAX_ACTIVE_ENCLAVES;
use super::{EnclaveError, EnclaveHandle, EnclaveId, EnclaveManager, EnclaveRelPath};
use crate::resource_bridge::provider_error_result;
use crate::resource_bridge::{provider_ok_result as ok, resource_error_response as error};
use crate::resource_bridge::{read_content_value, request_content_bytes, BridgePrincipal};
use elastos_runtime::session::{Session, SessionId, SessionRegistry};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

tokio::task_local! {
    pub(crate) static CALLER: (Arc<SessionRegistry>, Session, std::sync::OnceLock<Arc<Guest>>);
}
pub(crate) fn current() -> Option<Arc<Guest>> {
    CALLER.try_with(|c| c.2.get().cloned()).ok().flatten()
}
pub(crate) struct Guest {
    pub owner: SessionId,
    shell_token: String,
    sessions: Arc<SessionRegistry>,
    principal: BridgePrincipal,
    auth: std::path::PathBuf,
    managed: bool,
    closed: std::sync::OnceLock<Result<(), EnclaveError>>,
    manager: Arc<EnclaveManager>,
    id: EnclaveId,
    handle: EnclaveHandle,
    names: std::sync::Mutex<Names>,
}

/// The names a guest gives its files. They stay in memory, like the key: on the
/// disk a file has a number.
#[derive(Default)]
struct Names {
    files: std::collections::BTreeMap<String, u64>,
    next: u64,
}

impl Names {
    fn number(&self, name: &str) -> Result<u64, EnclaveError> {
        self.files.get(name).copied().ok_or(EnclaveError::NotFound)
    }

    /// The number to write under. A file and a folder cannot share a name.
    fn number_to_write(&self, name: &str) -> Result<u64, EnclaveError> {
        let inside = |folder: &str, file: &str| {
            let rest = file.strip_prefix(folder);
            rest.is_some_and(|rest| rest.starts_with('/'))
        };
        if (self.files.keys()).any(|file| inside(name, file) || inside(file, name)) {
            return Err(EnclaveError::InvalidPath);
        }
        Ok(self.number(name).unwrap_or(self.next))
    }

    fn wrote(&mut self, name: &str, number: u64) {
        self.files.insert(name.into(), number);
        self.next = self.next.max(number + 1);
    }
}

impl Guest {
    pub fn open(
        manager: Option<&Arc<EnclaveManager>>,
        home: &Path,
        principal: &BridgePrincipal,
    ) -> anyhow::Result<()> {
        let auth = crate::api::gateway::home_launch_auth_data_dir(home);
        anyhow::ensure!(
            crate::host_trust::host_trusted(&auth),
            say!("server.guest_storage_requires_a_trusted_host")
        );
        let manager = manager
            .cloned()
            .ok_or_else(|| anyhow::anyhow!(say!("server.guest_storage_is_unavailable")))?;
        anyhow::ensure!(
            principal.guest_session_active(&auth),
            say!("server.guest_session_ended")
        );
        CALLER
            .try_with(|(sessions, session, slot)| {
                let id = EnclaveId::parse(SessionId::new().as_str())?;
                let handle = manager.create_enclave(id.clone()).map_err(|e| {
                    anyhow::Error::new(e).context(say!("server.cannot_create_guest_storage"))
                })?;
                let guest = Self {
                    owner: session.id.clone(),
                    shell_token: session.token.clone(),
                    sessions: sessions.clone(),
                    principal: principal.clone(),
                    managed: auth != home,
                    auth,
                    closed: Default::default(),
                    manager,
                    id,
                    handle,
                    names: Default::default(),
                };
                slot.set(Arc::new(guest))
                    .map_err(|_| anyhow::anyhow!(say!("server.guest_storage_is_already_open")))
            })
            .map_err(|_| anyhow::anyhow!(say!("server.attach_before_starting_a_guest")))?
    }

    /// Open guest storage for one start. With every place taken, a failed wipe
    /// is tried again to free one. The others are tried behind this start.
    pub async fn start(
        manager: Option<&Arc<EnclaveManager>>,
        home: &Path,
        principal: &BridgePrincipal,
    ) -> anyhow::Result<()> {
        let no_place = |opened: &anyhow::Result<()>| {
            let error = opened.as_ref().err();
            let error = error.and_then(|e| e.downcast_ref::<EnclaveError>());
            matches!(error, Some(EnclaveError::LimitExceeded(_)))
        };
        let mut opened = Self::open(manager, home, principal);
        if let Some(manager) = manager {
            for _ in 0..MAX_ACTIVE_ENCLAVES {
                if !no_place(&opened) {
                    break;
                }
                let full = manager.clone();
                let freed = tokio::task::spawn_blocking(move || full.free_a_place());
                if !freed.await.unwrap_or(false) {
                    break;
                }
                opened = Self::open(Some(manager), home, principal);
            }
            if opened.is_ok() {
                retry_behind(manager);
            }
        }
        opened
    }

    pub fn close(&self) -> Result<(), EnclaveError> {
        let wiped = || self.manager.shutdown_enclave(&self.id).map(|_| ());
        let result = self.closed.get_or_init(wiped).clone();
        // The names go with the visit, also when a wipe failed.
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        names.files.clear();
        result
    }

    /// A wipe can overwrite 256 MiB. Keep that file work off the async workers.
    pub async fn wipe(self: &Arc<Self>) -> Result<(), EnclaveError> {
        let guest = self.clone();
        let closed = match tokio::task::spawn_blocking(move || guest.close()).await {
            Ok(result) => result,
            // A Runtime that is shutting down takes no more blocking work.
            Err(_) => self.close(),
        };
        // An ending visit also tries what is left of earlier ones.
        retry_behind(&self.manager);
        closed
    }

    /// Whether this guest's failed wipe no longer stands in the way: it worked
    /// this time, or the visit is over and the next Home start removes the rest.
    pub(crate) async fn wipe_settled(self: &Arc<Self>) -> bool {
        let guest = self.clone();
        let again = tokio::task::spawn_blocking(move || {
            guest.manager.wipe_again(&guest.id).is_ok()
                || !guest.principal.guest_session_active(&guest.auth)
        });
        again.await.unwrap_or(false)
    }

    pub(crate) fn is_for(&self, person: &BridgePrincipal) -> bool {
        person.same_person(&self.principal)
    }

    pub(crate) fn is_unwiped(&self) -> bool {
        self.manager.is_unwiped(&self.id)
    }

    pub fn wipe_failed(&self) -> bool {
        self.closed.get().is_some_and(Result::is_err)
    }

    pub async fn attached(&self) -> bool {
        self.sessions
            .validate_token(&self.shell_token)
            .await
            .is_some()
    }

    pub async fn release_managed_shell(&self) {
        // Home attaches a fresh shell for each launch. A standalone shell is shared.
        if self.managed {
            self.sessions.invalidate_session(&self.shell_token).await;
        }
    }

    // One check per second per live slot (at most 16), inside the activation watcher.
    // A sign-out, revoke, expiration or unreadable store ends idle access too.
    pub async fn wait_for_session_end(self: &Arc<Self>) {
        while self.closed.get().is_none() && self.attached().await {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let guest = self.clone();
            if !tokio::task::spawn_blocking(move || {
                guest.principal.guest_session_active(&guest.auth)
            })
            .await
            .unwrap_or(false)
            {
                break;
            }
            // Home drops its one-use launch token. Only the live signed session
            // keeps that shell active. Touch cannot restore a detached token.
            if self.managed {
                self.sessions.touch_session(&self.shell_token).await;
            }
        }
        self.release_managed_shell().await;
        // Settlement reads this same result, including a failed wipe.
        let _ = self.wipe().await;
    }
    pub(crate) fn dispatch_foreign_enclave_io(&self, op: &str, body: &Value) -> Value {
        if !self.principal.guest_session_active(&self.auth) {
            let _ = self.close();
            return error("denied", "Guest session ended.");
        }
        let uri = body["path"].as_str().unwrap_or_default();
        let Some(name) = uri
            .strip_prefix("localhost://Local/")
            .or_else(|| (uri == "localhost://Local").then_some(""))
        else {
            return error("denied", crate::resource_bridge::VISITORS_FILES_ONLY);
        };
        let path = EnclaveRelPath::parse(name);
        if name.contains(['?', '#']) || (path.is_err() && !(op == "list" && name.is_empty())) {
            return error("invalid_localhost_path", "Choose a file in guest storage.");
        }
        let unsupported = || {
            error(
                "operation_not_allowed",
                "Guest storage supports whole files only.",
            )
        };
        // Bus v2 names a window on every read, for a whole file too.
        let window = ["ranged", "offset", "length"];
        let whole = ["append", "recursive"];
        let asks = |k: &&str| !body[k].is_null() && body[k] != false;
        if whole.iter().any(asks)
            || (op != "read" && window.iter().any(asks))
            || (!matches!(op, "read" | "write") && asks(&"if_revision"))
            || (op != "write" && asks(&"create_only"))
        {
            return unsupported();
        }
        let store = &self.handle;
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        if store.while_open(|| ()).is_err() {
            return error("denied", "Guest storage is closed.");
        }
        let on_disk = |number: u64| EnclaveRelPath::parse(&number.to_string());
        let result = match (op, path) {
            ("list", _) => {
                let prefix = if name.is_empty() {
                    String::new()
                } else {
                    format!("{name}/")
                };
                // One entry at most per file in the store's 4096-file limit.
                store.while_open(|| {
                    json!(names
                        .files
                        .keys()
                        .filter_map(|p| p.strip_prefix(&prefix))
                        .map(|n| n.split_once('/').map_or((n, false), |(dir, _)| (dir, true)))
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .map(|(n, dir)| json!({"name":n,"is_file":!dir,"is_dir":dir}))
                        .collect::<Vec<_>>())
                })
            }
            ("write", Ok(_)) => {
                let Ok(bytes) = request_content_bytes(body) else {
                    return error("invalid_content", "Supply text or bytes to write.");
                };
                // What is there now, for a save that must not replace it.
                let there = match names.number(name).map(|n| store.read_file(&on_disk(n)?)) {
                    Ok(Ok(bytes)) => Some(revision_of(&bytes)),
                    Ok(Err(_)) => return error("unavailable", "Guest file access failed."),
                    Err(_) => None,
                };
                let expected = body["if_revision"].as_str();
                if (asks(&"create_only") && there.is_some())
                    || (asks(&"if_revision")
                        && (expected.is_none() || there.as_deref() != expected))
                {
                    return provider_error_result(
                        "revision_conflict",
                        say!("server.the_file_is_another_one_now"),
                    );
                }
                names.number_to_write(name).and_then(|number| {
                    store.write_file(&on_disk(number)?, &bytes)?;
                    names.wrote(name, number);
                    Ok(json!({"bytes_written":bytes.len(),"revision":revision_of(&bytes)}))
                })
            }
            ("read", Ok(_)) => match names
                .number(name)
                .and_then(|number| store.read_file(&on_disk(number)?))
            {
                Ok(bytes) => match read_window(&bytes, body) {
                    Ok(data) => Ok(data),
                    Err(refusal) => return refusal,
                },
                Err(error) => Err(error),
            },
            ("delete", Ok(_)) => names.number(name).and_then(|number| {
                store.remove_file(&on_disk(number)?)?;
                names.files.remove(name);
                Ok(Value::Null)
            }),
            _ => return unsupported(),
        };
        match result {
            Ok(data) => ok(data),
            Err(EnclaveError::NotFound) => error("not_found", "Guest file not found."),
            Err(EnclaveError::Closed) => error("denied", "Guest storage is closed."),
            Err(_) => error("unavailable", "Guest file access failed."),
        }
    }
}
/// Try all failed wipes again, and let nobody wait for it.
fn retry_behind(manager: &Arc<EnclaveManager>) {
    let manager = manager.clone();
    tokio::task::spawn_blocking(move || manager.retry_failed_wipes());
}

fn revision_of(bytes: &[u8]) -> String {
    hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes))
}

/// The part of a file a read asks for, as Home's own storage answers it. A whole
/// Bus v2 read asks for one byte more than its cap, so a larger file is refused.
pub(crate) fn read_window(bytes: &[u8], body: &Value) -> Result<Value, Value> {
    let (offset, length) = (body["offset"].as_u64(), body["length"].as_u64());
    let (ranged, v2) = (body["ranged"] == true, body["check_revision"] == true);
    let cap = length.filter(|_| v2 && !ranged);
    if cap.is_some_and(|length| bytes.len() as u64 >= length) {
        return Err(error(
            "invalid",
            "The file is larger than this read allows.",
        ));
    }
    let revision = revision_of(bytes);
    if body["if_revision"].as_str().is_some_and(|r| r != revision) {
        // In the shape that an app hears as a conflict, as from Home's storage.
        return Err(provider_error_result(
            "stale_revision",
            say!("server.the_file_changed_since_the_last_read"),
        ));
    }
    let part = crate::resource_bridge::apply_read_window(bytes.to_vec(), offset, length);
    Ok(json!({"content":read_content_value(&part, v2),"size":part.len(),"revision":revision}))
}

impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(all(
    test,
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn detach_closes_every_guest_even_when_wipes_fail() -> anyhow::Result<()> {
    use super::key::imp::tests::KEY_TEST_LOCK;
    use elastos_runtime::primitives::audit::AuditLog;

    let (runtime, home) = crate::runtime::tests::test_runtime().await;
    let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    tests::grant(home.path())?;
    crate::host_trust::seed_for_test(home.path(), true);
    let manager = Arc::new(EnclaveManager::new(home.path())?);
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let shell = Session::new_shell("owner".into());
    let open = |name: &str| -> anyhow::Result<Arc<Guest>> {
        let caller = (sessions.clone(), shell.clone(), Default::default());
        CALLER.sync_scope(caller, || {
            Guest::open(Some(&manager), home.path(), &tests::principal())?;
            runtime.plant_activation_stop_for_test(name);
            Ok(current().unwrap())
        })
    };
    let guests = [open("one")?, open("two")?];
    assert!(runtime.detach_guest(&SessionId::new()));
    // Move both directories so either iteration order encounters a failure first.
    for guest in &guests {
        assert!(guest.handle.list_files().is_ok());
        let id = guest.id.as_str();
        std::fs::rename(home.path().join("enclaves").join(id), home.path().join(id))?;
    }
    assert!(!runtime.detach_guest(&shell.id));
    for guest in &guests {
        assert_eq!(guest.handle.list_files(), Err(EnclaveError::Closed));
    }
    Ok(())
}

#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn guest_files_stay_in_the_slot() -> anyhow::Result<()> {
    let _guard = super::key::imp::tests::KEY_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert!(matches!(
        super::key::imp::tests::KEY_TEST_LOCK.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ));
    let home = tempfile::tempdir()?;
    let guest = tests::in_slot(home.path(), || Ok(current().unwrap()))?;
    let io = |op, name: &str| {
        guest.dispatch_foreign_enclave_io(
            op,
            &json!({"path":format!("localhost://{name}"),"content":"ok"}),
        )
    };
    for root in [
        "Users",
        "UsersAI",
        "ElastOS",
        "LOCAL",
        "LoCaL",
        "Locals",
        "localFiles",
        "[::1]",
        "",
    ] {
        assert_eq!(io("write", &format!("{root}/x"))["code"], "denied");
    }
    for name in ["", "a?", "a#", "a//b", ".", "../x", "a/./b"] {
        assert_eq!(
            io("write", &format!("Local/{name}"))["code"],
            "invalid_localhost_path"
        );
    }
    let file = "Local/a: b😀";
    assert_eq!(io("write", file)["result"]["data"]["bytes_written"], 2);
    assert_eq!(
        io("read", file)["result"]["data"]["content"],
        json!([111, 107])
    );
    assert_eq!(io("list", "Local")["result"]["data"][0]["name"], "a: b😀");
    assert_eq!(io("delete", file)["result"]["status"], "ok");
    assert_eq!(io("rename", file)["code"], "operation_not_allowed");
    for name in ["Local/sub/one", "Local/sub/two", "Local/sub/deep/three"] {
        assert_eq!(io("write", name)["result"]["status"], "ok");
    }
    let dir = |name: &str| json!({"name":name,"is_dir":true,"is_file":false});
    let entry = |name: &str| json!({"name":name,"is_dir":false,"is_file":true});
    assert_eq!(io("list", "Local")["result"]["data"], json!([dir("sub")]));
    let children = json!([dir("deep"), entry("one"), entry("two")]);
    assert_eq!(io("list", "Local/sub")["result"]["data"], children);
    // The bodies Bus v2 sends: a whole file under a cap, then parts of it.
    let read = |body: Value| {
        let mut body = body;
        body["path"] = "localhost://Local/sub/one".into();
        body["check_revision"] = true.into();
        let reply = guest.dispatch_foreign_enclave_io("read", &body);
        match reply["code"].as_str().or(reply["result"]["code"].as_str()) {
            Some(code) => (code.to_owned(), Value::Null),
            None => ("ok".to_owned(), reply["result"]["data"].clone()),
        }
    };
    let (code, whole) = read(json!({"offset":0,"length":3}));
    assert_eq!(
        (code.as_str(), &whole["content"]["b64"]),
        ("ok", &json!("b2s="))
    );
    assert_eq!(whole["size"], 2);
    assert_eq!(read(json!({"offset":0,"length":2})).0, "invalid");
    let revision = whole["revision"].clone();
    let part = json!({"offset":1,"length":9,"ranged":true,"if_revision":revision});
    let (code, part) = read(part);
    assert_eq!(
        (code.as_str(), &part["content"]["b64"]),
        ("ok", &json!("aw=="))
    );
    assert_eq!(part["revision"], revision);
    let old = json!({"offset":0,"length":1,"ranged":true,"if_revision":"old"});
    assert_eq!(read(old).0, "stale_revision");
    let window = json!({"path":"localhost://Local/sub/one","content":"x","offset":0,"length":1});
    let reply = guest.dispatch_foreign_enclave_io("write", &window);
    assert_eq!(reply["code"], "operation_not_allowed");
    // What `elastos:webspace/files` sends: a save that must not replace a newer
    // text, and one file less.
    let write = |body: Value| {
        let mut body = body;
        body["path"] = "localhost://Local/sub/one".into();
        body["content"] = json!({"b64": "bmV3"});
        guest.dispatch_foreign_enclave_io("write", &body)["result"].take()
    };
    for stale in [json!({"create_only":true}), json!({"if_revision":"old"})] {
        assert_eq!(write(stale)["code"], "revision_conflict");
    }
    let saved = write(json!({"if_revision":revision}));
    let (_, now) = read(json!({"offset":0,"length":9,"ranged":true}));
    assert_eq!(now["content"]["b64"], "bmV3");
    assert_eq!(saved["data"]["revision"], now["revision"]);
    assert_eq!(write(json!({"if_revision":7}))["code"], "revision_conflict");
    let remove = json!({"path":"localhost://Local/sub/one","one_file":true});
    let reply = guest.dispatch_foreign_enclave_io("delete", &remove);
    assert_eq!(reply["result"]["status"], "ok");
    assert_eq!(
        write(json!({"if_revision":saved["data"]["revision"]}))["code"],
        "revision_conflict"
    );
    assert_eq!(write(json!({"create_only":true}))["status"], "ok");
    guest.close()?;
    assert_eq!(io("read", file)["code"], "denied");
    Ok(())
}

#[cfg(all(
    test,
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) mod tests {
    use super::*;
    use elastos_runtime::primitives::audit::AuditLog;
    pub(super) fn principal() -> BridgePrincipal {
        signed_in("visitor")
    }

    /// The visitor in the visit of this name.
    pub(crate) fn signed_in(visit: &str) -> BridgePrincipal {
        let grant = crate::api::gateway::VerifiedLaunchGrant::for_test("person:local:visitor");
        BridgePrincipal::from_grant(&grant, &format!("auth:{visit}"), &format!("grant:{visit}"))
    }

    pub(crate) fn grant(home: &Path) -> anyhow::Result<()> {
        sign_in(home, "visitor")
    }

    pub(crate) fn sign_in(home: &Path, visit: &str) -> anyhow::Result<()> {
        use elastos_runtime::auth::AuthSessionGrantV1;
        let now = crate::auth::now_ts();
        let person = crate::auth::store_test_human_principal(home, "person:local:visitor");
        crate::auth::store_session_grant(
            home,
            AuthSessionGrantV1 {
                principal_did: None,
                schema: AuthSessionGrantV1::SCHEMA.into(),
                session_id: format!("auth:{visit}"),
                grant_id: format!("grant:{visit}"),
                principal_id: person.principal_id,
                proof_binding_id: person.proof_binding_id,
                issued_at: now,
                expires_at: now + 600,
                apps: vec!["home".into()],
            },
        )
    }

    #[test]
    fn guest_files_stay_in_the_slot_only_while_signed_in() -> anyhow::Result<()> {
        with_guest(|home| {
            let guest = current().unwrap();
            let request = json!({"path":"localhost://Local/note","content":"ok"});
            let io = |op| guest.dispatch_foreign_enclave_io(op, &request);
            assert_eq!(io("write")["result"]["status"], "ok");
            crate::auth::revoke_session_grant(home, "auth:visitor", crate::auth::now_ts())?;
            assert_eq!(io("read"), error("denied", "Guest session ended."));
            assert_eq!(guest.handle.list_files(), Err(EnclaveError::Closed));
            Ok(())
        })
    }

    pub(crate) fn with_guest(run: impl FnOnce(&Path) -> anyhow::Result<()>) -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let _guard = super::super::key::imp::tests::KEY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        in_slot(home.path(), || run(home.path()))
    }

    /// A visitor who opens apps, each start with a shell and storage of its own.
    pub(crate) struct Visitor {
        manager: Arc<EnclaveManager>,
        sessions: Arc<SessionRegistry>,
        _keys: std::sync::MutexGuard<'static, ()>,
    }

    impl Visitor {
        pub(crate) fn new(home: &Path) -> anyhow::Result<Self> {
            let lock = &super::super::key::imp::tests::KEY_TEST_LOCK;
            let _keys = lock.lock().unwrap_or_else(|e| e.into_inner());
            grant(home)?;
            crate::host_trust::seed_for_test(home, true);
            Ok(Self {
                manager: Arc::new(EnclaveManager::new(home)?),
                sessions: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
                _keys,
            })
        }

        pub(crate) async fn open<T>(
            &self,
            home: &Path,
            person: &BridgePrincipal,
            start: impl std::future::Future<Output = T>,
        ) -> T {
            self.scoped(async {
                Guest::open(Some(&self.manager), home, person).unwrap();
                start.await
            })
            .await
        }

        async fn scoped<T>(&self, run: impl std::future::Future<Output = T>) -> T {
            let kind = elastos_runtime::session::SessionType::Shell;
            let shell = self.sessions.create_session(kind, None).await;
            let caller = (self.sessions.clone(), shell, Default::default());
            CALLER.scope(caller, run).await
        }
    }

    pub(super) fn in_slot<T>(
        home: &Path,
        run: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        grant(home)?;
        crate::host_trust::seed_for_test(home, true);
        let manager = Arc::new(EnclaveManager::new(home)?);
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = Session::new_shell("owner".into());
        let caller = (sessions, shell, Default::default());
        CALLER.sync_scope(caller, || {
            Guest::open(Some(&manager), home, &principal())?;
            run()
        })
    }

    /// The names of a guest's files and folders never reach the disk.
    #[test]
    fn a_guests_file_names_stay_in_memory() -> anyhow::Result<()> {
        with_guest(|home| {
            let guest = current().unwrap();
            let io = |op: &str, name: &str, content: &str| {
                let path = format!("localhost://Local{name}");
                let body = json!({"path":path,"content":content});
                let reply = guest.dispatch_foreign_enclave_io(op, &body);
                if let Some(code) = reply["code"].as_str() {
                    return json!(code);
                }
                let mut data = reply["result"]["data"].clone();
                if op == "write" {
                    let revision = data.as_object_mut().unwrap().remove("revision");
                    assert_eq!(revision, Some(revision_of(content.as_bytes()).into()));
                }
                data
            };
            for (name, content) in [("/Taxes/2026.pdf", "a"), ("/Taxes/old/x", "b"), ("/c", "c")] {
                assert_eq!(io("write", name, content), json!({"bytes_written":1}));
            }
            assert_eq!(io("write", "/c", "cc"), json!({"bytes_written":2}));
            let slot = home.join("enclaves").join(guest.id.as_str());
            let mut on_disk: Vec<_> = std::fs::read_dir(slot)?
                .map(|entry| entry.unwrap().file_name())
                .collect();
            on_disk.sort_unstable();
            assert_eq!(on_disk, [".enclave-live.lock", "0", "1", "2"]);
            assert_eq!(io("read", "/Taxes/2026.pdf", "")["content"], json!(b"a"));
            assert_eq!(io("read", "/c", "")["content"], json!(b"cc"));
            let entry = |name: &str, dir: bool| json!({"name":name,"is_file":!dir,"is_dir":dir});
            assert_eq!(
                io("list", "", ""),
                json!([entry("Taxes", true), entry("c", false)])
            );
            let inside = json!([entry("2026.pdf", false), entry("old", true)]);
            assert_eq!(io("list", "/Taxes", ""), inside);
            // A file and a folder cannot share a name.
            for name in ["/Taxes", "/c/d"] {
                assert_eq!(io("write", name, "x"), "unavailable");
            }
            assert_eq!(io("delete", "/c", ""), Value::Null);
            assert_eq!(io("read", "/c", ""), "not_found");
            assert_eq!(io("write", "/d", "d"), json!({"bytes_written":1}));
            assert_eq!(io("read", "/Taxes/old/x", "")["content"], json!(b"b"));
            assert_eq!(io("read", "/d", "")["content"], json!(b"d"));
            // The names go when the visit ends, also when the wipe fails.
            std::fs::rename(
                home.join("enclaves").join(guest.id.as_str()),
                home.join("away"),
            )?;
            assert!(guest.close().is_err());
            assert!(guest.names.lock().unwrap().files.is_empty());
            assert_eq!(io("list", "", ""), "denied");
            Ok(())
        })
    }

    /// Only a missing place is worth another try. Any other refusal comes at
    /// once and leaves the failed wipes alone.
    #[test]
    fn a_start_refused_for_another_reason_does_not_retry() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let visitor = Visitor::new(home.path())?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let start = async || {
            let person = principal();
            let start = Guest::start(Some(&visitor.manager), home.path(), &person);
            let limit = std::time::Duration::from_secs(10);
            let refused = tokio::time::timeout(limit, visitor.scoped(start)).await;
            refused.expect("refused at once").unwrap_err().to_string()
        };
        rt.block_on(async {
            let failed = EnclaveId::parse("failed")?;
            let (place, away) = (
                home.path().join("enclaves/failed"),
                home.path().join("away"),
            );
            visitor.manager.create_enclave(failed.clone())?;
            std::fs::rename(&place, &away)?;
            assert!(visitor.manager.shutdown_enclave(&failed).is_err());
            std::fs::rename(&away, &place)?;
            crate::auth::revoke_session_grant(home.path(), "auth:visitor", crate::auth::now_ts())?;
            assert_eq!(start().await, "Guest session ended.");
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            assert!(visitor.manager.is_unwiped(&failed) && place.exists());
            grant(home.path())?;
            visitor.manager.shutdown_all();
            assert_eq!(start().await, "Cannot create guest storage.");
            assert!(visitor.manager.is_unwiped(&failed) && place.exists());
            Ok(())
        })
    }

    /// Every storage place is held by a failed wipe. Once the disk works again,
    /// a guest opens an app without a Home restart.
    #[test]
    fn guests_can_open_again_after_every_place_failed_to_wipe() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let visitor = Visitor::new(home.path())?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (area, away) = (home.path().join("enclaves"), home.path().join("away"));
        std::fs::create_dir(&away)?;
        let folders = |dir: &Path| -> anyhow::Result<Vec<_>> {
            let names = std::fs::read_dir(dir)?.map(|slot| Ok(slot?.file_name()));
            names.collect()
        };
        let open = || {
            visitor.scoped(async {
                Guest::start(Some(&visitor.manager), home.path(), &principal()).await?;
                Ok::<_, anyhow::Error>(current().unwrap())
            })
        };
        rt.block_on(async {
            for _ in 0..MAX_ACTIVE_ENCLAVES {
                let guest = open().await?;
                let slot = guest.id.as_str();
                std::fs::rename(area.join(slot), away.join(slot))?;
                assert!(guest.wipe().await.is_err());
            }
            let refusal = open().await.err().unwrap().to_string();
            assert_eq!(refusal, "Cannot create guest storage.");
            for slot in folders(&away)? {
                std::fs::rename(away.join(&slot), area.join(&slot))?;
            }
            // Two guests start in the same moment. Both get a place, and what
            // is left of the failed wipes goes behind them.
            let (one, two) = tokio::join!(open(), open());
            let (one, two) = (one?, two?);
            let mut open = [one.id.as_str(), two.id.as_str()];
            open.sort_unstable();
            let settled = async {
                loop {
                    let mut left = folders(&area).unwrap();
                    left.sort_unstable();
                    if left == open {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(30), settled).await?;
            Ok(())
        })
    }

    #[test]
    fn guest_app_cannot_write_to_storage_that_outlives_it() -> anyhow::Result<()> {
        use crate::provider_resource::{build_capability_resource, provider_operation_action};
        use crate::resource_bridge::{
            handle_component_resource_request, tests::plan_wait_bridge_for_test, ActivationStopFlag,
        };
        use elastos_runtime::capability::{ResourceId, TokenConstraints};
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        with_guest(|home| {
            let mut ctx = plan_wait_bridge_for_test(home, "person:local:visitor", "app", "session");
            let refusal = error("denied", "Guests can use only local scratch files.");
            // Only a model run reads this field. The others ignore it.
            let body = json!({"offer_id":"local:test"});
            for (scheme, op, lasting) in [
                ("object", "write", true),
                ("object", "delete_permanently", true),
                ("content", "publish", true),
                ("block-graph", "import_graph", true),
                ("availability", "ensure", true),
                ("model", "runs_create", true),
                ("operator-drive-adapter", "write_bytes", true),
                ("object", "list", false),
            ] {
                let resource = build_capability_resource(scheme, op, &body).unwrap();
                ctx.manifest_capabilities
                    .push(elastos_common::AuthorityBound {
                        resource: resource.clone(),
                        actions: None,
                    });
                let token = ctx.capability_manager.grant(
                    &ctx.capsule_id,
                    ResourceId::new(&resource),
                    provider_operation_action(scheme, op).unwrap(),
                    TokenConstraints::default(),
                    None,
                );
                let line = json!({"id":1,"request":{"type":"resource_invoke","uri":resource,
                    "operation":op,"token":crate::app_grant_id::id_for_app(&token).unwrap(),"body":body}})
                .to_string();
                for guest in [current(), None] {
                    let refused = lasting && guest.is_some();
                    ctx.stop = Some(Arc::new(ActivationStopFlag {
                        guest,
                        ..Default::default()
                    }));
                    let reply =
                        rt.block_on(handle_component_resource_request(&line, ctx.clone()))?;
                    let same = reply["response"]["message"] == refusal["message"];
                    assert_eq!(same, refused, "{scheme}/{op}: {reply}");
                }
            }
            Ok(())
        })
    }

    /// Nobody can allow a visitor files that a visit does not have. The app
    /// hears so at once, and no question stays open for half a minute.
    #[test]
    fn a_visitors_app_is_refused_at_once_for_files_outside_the_visit() -> anyhow::Result<()> {
        use crate::resource_bridge::{
            handle_component_resource_request, tests::plan_wait_bridge_for_test,
            ActivationStopFlag, VISITORS_FILES_ONLY,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        with_guest(|home| {
            for (file, visits, asks) in [
                ("localhost://Public/a.txt", true, false),
                ("localhost://Local/a.txt", true, true),
                ("localhost://Public/a.txt", false, true),
            ] {
                let mut ctx = plan_wait_bridge_for_test(home, "person:local:visitor", "a", "s");
                ctx.manifest_capabilities
                    .push(elastos_common::AuthorityBound {
                        resource: file.into(),
                        actions: None,
                    });
                ctx.stop = Some(Arc::new(ActivationStopFlag {
                    guest: current().filter(|_| visits),
                    ..Default::default()
                }));
                let store = ctx.pending_store.clone();
                let asked = async {
                    while store.list_pending().await.is_empty() {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                };
                let line = json!({"id":1,"request":{"type":"request_capability",
                    "resource":file,"action":"read"}})
                .to_string();
                let reply = rt.block_on(async {
                    tokio::select! {
                        reply = handle_component_resource_request(&line, ctx) => reply.map(Some),
                        () = asked => Ok(None),
                    }
                })?;
                assert_eq!(reply.is_none(), asks, "{file} {visits}: {reply:?}");
                if let Some(reply) = reply {
                    assert_eq!(reply["response"]["code"], "denied", "{reply}");
                    assert_eq!(reply["response"]["message"], VISITORS_FILES_ONLY);
                }
            }
            Ok(())
        })
    }

    #[test]
    fn only_managed_guests_survive_idle_shell_cleanup() -> anyhow::Result<()> {
        use elastos_runtime::session::SessionType;
        use tokio::time::{timeout, Duration};
        let _guard = super::super::key::imp::tests::KEY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let parent = tempfile::tempdir()?;
        let child = tempfile::tempdir()?;
        grant(parent.path())?;
        crate::host_trust::seed_for_test(parent.path(), true);
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        for home in [parent.path(), child.path()] {
            let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
            let shell = rt.block_on(sessions.create_session(SessionType::Shell, None));
            let manager = Arc::new(EnclaveManager::new(home)?);
            let guest = CALLER.sync_scope(
                (sessions.clone(), shell.clone(), Default::default()),
                || {
                    Guest::open(Some(&manager), home, &principal()).unwrap();
                    current().unwrap()
                },
            );
            let file = EnclaveRelPath::parse("note")?;
            guest.handle.write_file(&file, b"keep")?;
            rt.block_on(async {
                sessions
                    .get_session_mut(&shell.token, |s| s.last_active.unix_secs -= 601)
                    .await
                    .unwrap();
                // Allow two 1 s checks before the 600 s idle sweep. Detach ends the next check.
                assert!(
                    timeout(Duration::from_secs(2), guest.wait_for_session_end())
                        .await
                        .is_err()
                );
                assert_eq!(
                    sessions.cleanup_stale_sessions(600).await,
                    usize::from(home == parent.path())
                );
                if home == child.path() {
                    assert_eq!(&*guest.handle.read_file(&file)?, b"keep");
                    assert!(sessions.invalidate_session(&shell.token).await.is_some());
                }
                timeout(Duration::from_secs(5), guest.wait_for_session_end()).await?;
                assert_eq!(guest.handle.list_files(), Err(EnclaveError::Closed));
                assert!(!guest.attached().await);
                Ok::<_, anyhow::Error>(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn storage_constructor_leaves_launch_trust_to_startup() -> anyhow::Result<()> {
        let parent = tempfile::tempdir()?;
        let child = tempfile::tempdir()?;
        let auth = parent.path();
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(auth);
        crate::host_trust::seed_wci_host_for_test(auth);
        crate::host_trust::restart_for_test(auth);
        let _host = crate::enclave::start_host_enclaves(child.path()).unwrap();
        std::fs::remove_file(crate::host_trust::host_trust_path(auth))?;
        assert!(!crate::host_trust::host_trusted(auth));
        Ok(())
    }

    #[test]
    fn managed_guest_uses_parent_trust() -> anyhow::Result<()> {
        use crate::host_trust::{
            host_trust_path, restart_for_test, seed_for_test, seed_wci_host_for_test,
        };
        use elastos_runtime::session::SessionType;
        use tokio::time::{timeout, Duration};
        let parent = tempfile::tempdir()?;
        let child = tempfile::tempdir()?;
        let auth = parent.path();
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(auth);
        let _guard = super::super::key::imp::tests::KEY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        grant(auth)?;
        seed_wci_host_for_test(auth);
        restart_for_test(auth);
        crate::enclave::capture_launch_host_trust(child.path());
        let host = crate::enclave::start_host_enclaves(child.path()).unwrap();
        std::fs::remove_file(host_trust_path(auth))?;
        let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
        let shell = rt.block_on(sessions.create_session(SessionType::Shell, None));
        let caller = || (sessions.clone(), shell.clone(), Default::default());
        let open = || Guest::open(Some(&host.manager), child.path(), &principal());
        let guest = CALLER.sync_scope(caller(), || {
            open().unwrap();
            current().unwrap()
        });
        assert!(rt.block_on(guest.attached()));
        crate::auth::revoke_session_grant(auth, "auth:visitor", crate::auth::now_ts())?;
        // One 1 s idle check fits inside this 5 s test deadline.
        rt.block_on(async { timeout(Duration::from_secs(5), guest.wait_for_session_end()).await })?;
        assert!(!rt.block_on(guest.attached()));
        assert_eq!(guest.handle.list_files(), Err(EnclaveError::Closed));
        let refusal = || {
            CALLER.sync_scope(caller(), || {
                let message = open().unwrap_err().to_string();
                assert!(current().is_none());
                message
            })
        };
        assert_eq!(refusal(), "Guest session ended.");
        restart_for_test(auth);
        seed_for_test(child.path(), true);
        assert_eq!(refusal(), "Guest storage requires a trusted host.");
        Ok(())
    }
}
