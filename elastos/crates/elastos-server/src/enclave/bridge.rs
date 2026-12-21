//! One slot per admitted guest activation. Only its authenticated shell can detach it.
use super::{EnclaveError, EnclaveHandle, EnclaveId, EnclaveManager, EnclaveRelPath};
use crate::resource_bridge::{provider_ok_result as ok, resource_error_response as error};
use crate::resource_bridge::{read_content_value, request_content_bytes};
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
    manager: Arc<EnclaveManager>,
    id: EnclaveId,
    handle: EnclaveHandle,
}
impl Guest {
    pub fn open(manager: Option<&Arc<EnclaveManager>>, home: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            crate::host_trust::host_trusted(home),
            "Guest storage requires a trusted host."
        );
        let manager = manager
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Guest storage is unavailable."))?;
        CALLER
            .try_with(|(_, session, slot)| {
                let id = EnclaveId::parse(SessionId::new().as_str())?;
                let handle = manager
                    .create_enclave(id.clone())
                    .map_err(|_| anyhow::anyhow!("Cannot create guest storage."))?;
                let guest = Self {
                    owner: session.id.clone(),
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
        self.manager.shutdown_enclave(&self.id).map(|_| ())
    }
    pub(crate) fn dispatch_foreign_enclave_io(&self, op: &str, body: &Value) -> Value {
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
                store.list_files().map(|items| {
                    json!(items
                        .iter()
                        .filter_map(|p| p.as_str().strip_prefix(&prefix))
                        .filter(|n| !n.contains('/'))
                        .map(|n| json!({"name":n,"is_file":true,"is_dir":false}))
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
    crate::host_trust::seed_for_test(home.path(), true);
    let manager = Arc::new(EnclaveManager::new(home.path())?);
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let shell = Session::new_shell("owner".into());
    let open = |name: &str| -> anyhow::Result<Arc<Guest>> {
        let caller = (sessions.clone(), shell.clone(), Default::default());
        CALLER.sync_scope(caller, || {
            Guest::open(Some(&manager), home.path())?;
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
    let home = tempfile::tempdir()?;
    let manager = Arc::new(EnclaveManager::new(home.path())?);
    let id = EnclaveId::parse("visitor")?;
    let guest = Guest {
        owner: SessionId::new(),
        handle: manager.create_enclave(id.clone())?,
        manager,
        id,
    };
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
    guest.close()?;
    assert_eq!(io("read", file)["code"], "denied");
    Ok(())
}
