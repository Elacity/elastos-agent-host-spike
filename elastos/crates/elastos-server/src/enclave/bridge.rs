//! One slot per admitted guest activation. Only its authenticated shell can detach it.
use super::{EnclaveError, EnclaveHandle, EnclaveId, EnclaveManager, EnclaveRelPath};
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
            "Guest storage requires a trusted host."
        );
        let manager = manager
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Guest storage is unavailable."))?;
        anyhow::ensure!(
            principal.guest_session_active(&auth),
            "Guest session ended."
        );
        CALLER
            .try_with(|(sessions, session, slot)| {
                let id = EnclaveId::parse(SessionId::new().as_str())?;
                let handle = manager
                    .create_enclave(id.clone())
                    .map_err(|_| anyhow::anyhow!("Cannot create guest storage."))?;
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
                };
                slot.set(Arc::new(guest))
                    .map_err(|_| anyhow::anyhow!("Guest storage is already open."))
            })
            .map_err(|_| anyhow::anyhow!("Attach before starting a guest."))?
    }
    pub fn close(&self) -> Result<(), EnclaveError> {
        self.closed
            .get_or_init(|| self.manager.shutdown_enclave(&self.id).map(|_| ()))
            .clone()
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
        }
        self.release_managed_shell().await;
        // Settlement reads this same result, including a failed wipe.
        let _ = self.close();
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
            return error("denied", "Guests can use only local scratch files.");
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
        let flags = ["append", "recursive", "ranged", "create_only"];
        if flags
            .iter()
            .any(|&k| !body[k].is_null() && body[k] != false)
            || ["offset", "length", "if_revision"]
                .iter()
                .any(|&k| !body[k].is_null())
        {
            return unsupported();
        }
        let store = &self.handle;
        let result = match (op, path) {
            ("list", _) => {
                let prefix = if name.is_empty() {
                    String::new()
                } else {
                    format!("{name}/")
                };
                // One entry at most per file in the store's 4096-file limit.
                store.list_files().map(|items| {
                    json!(items
                        .iter()
                        .filter_map(|p| p.as_str().strip_prefix(&prefix))
                        .map(|n| n.split_once('/').map_or((n, false), |(dir, _)| (dir, true)))
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .map(|(n, dir)| json!({"name":n,"is_file":!dir,"is_dir":dir}))
                        .collect::<Vec<_>>())
                })
            }
            ("write", Ok(p)) => {
                let Ok(bytes) = request_content_bytes(body) else {
                    return error("invalid_content", "Supply text or bytes to write.");
                };
                store
                    .write_file(&p, &bytes)
                    .map(|()| json!({"bytes_written":bytes.len()}))
            }
            ("read", Ok(p)) => store.read_file(&p).map(|bytes| {
                let content = read_content_value(&bytes, body["check_revision"] == true);
                json!({"content":content,"size":bytes.len()})
            }),
            ("delete", Ok(p)) => store.remove_file(&p).map(|()| Value::Null),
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
        let grant = crate::api::gateway::VerifiedLaunchGrant::for_test("person:local:visitor");
        BridgePrincipal::from_grant(&grant, "auth:visitor", "grant:visitor")
    }

    pub(super) fn grant(home: &Path) -> anyhow::Result<()> {
        use elastos_runtime::auth::AuthSessionGrantV1;
        let now = crate::auth::now_ts();
        let person = crate::auth::store_test_human_principal(home, "person:local:visitor");
        crate::auth::store_session_grant(
            home,
            AuthSessionGrantV1 {
                schema: AuthSessionGrantV1::SCHEMA.into(),
                session_id: "auth:visitor".into(),
                grant_id: "grant:visitor".into(),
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
