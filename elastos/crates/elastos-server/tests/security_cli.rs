#[cfg(unix)]
#[test]
fn security_status_requires_the_running_gateway() {
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_elastos"))
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path())
        .args(["security", "status"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("running Home"));
}

#[cfg(unix)]
mod loopback {
    use axum::{
        body::Bytes,
        extract::Path,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use serde_json::{json, Value};
    use std::{
        process::Stdio,
        sync::{Arc, Mutex},
    };
    use tokio::{io::AsyncWriteExt, process::Command};

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const PHRASE: &str = "fixture phrase only";
    const GRANT: &str = "fixture_grant";

    struct Gateway {
        home: tempfile::TempDir,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Gateway {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Gateway {
        fn command(&self, action: &str) -> Command {
            let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
            command
                .env("HOME", self.home.path())
                .env("XDG_DATA_HOME", self.home.path())
                .args(["security", action])
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .stdout(Stdio::piped());
            command
        }

        async fn start() -> Self {
            use elastos_server::runtime_control::write_runtime_coords;
            let home = tempfile::tempdir().unwrap();
            let data = if cfg!(target_os = "macos") {
                home.path().join("Library/Application Support")
            } else {
                home.path().to_owned()
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            write_runtime_coords(
                &data.join("elastos/gateway-runtime-coords.json"),
                &serde_json::from_value(json!({
                    "api_url":base, "home_url":format!("{base}/home/"), "pid":std::process::id(),
                    "runtime_kind":"gateway", "attach_secret":"fixture-control"
                }))
                .unwrap(),
            )
            .unwrap();
            let state = Arc::new(Mutex::new((false, true)));
            let read = state.clone();
            let approval = Arc::new(Mutex::new(None));
            let pending = approval.clone();
            let register = move |Json(body): Json<Value>| async move {
                *pending.lock().unwrap() = Some(body["requester_secret"].clone());
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap();
                Json(json!({
                    "schema": "elastos.home.cli-mint.request.result/v1",
                    "status": "pending", "request_id": ID, "expires_at": now.as_secs()+60
                }))
            };
            let claim = move |Json(body): Json<Value>| async move {
                assert_eq!(body["request_id"], ID);
                assert!(
                    approval.lock().unwrap().take().as_ref() == Some(&body["requester_secret"])
                );
                Json(json!({
                    "schema": "elastos.home.cli-mint.claim.result/v1",
                    "status": "delivered", "request_id": ID, "grant": GRANT
                }))
            };
            let change = move |Path(action): Path<String>, headers: HeaderMap, body: Bytes| async move {
                assert!(headers["x-elastos-home-token"] == GRANT);
                if action == "lock" {
                    assert!(body.is_empty());
                } else {
                    let input = serde_json::from_slice::<Value>(&body).unwrap();
                    assert!(input["passphrase"].as_str().unwrap().trim() == PHRASE);
                }
                let mut keys = state.lock().unwrap();
                match action.as_str() {
                    "unlock" if !keys.0 => {
                        return (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "Run elastos security wrap-keys to wrap this Home's recovery key.",
                        )
                            .into_response()
                    }
                    "wrap-keys" => keys.0 = true,
                    "unlock" => keys.1 = false,
                    "lock" => keys.1 = true,
                    _ => panic!("unexpected action"),
                }
                status(*keys).into_response()
            };
            let app = Router::new()
                .route("/api/health", get(|| async { StatusCode::OK }))
                .route(
                    "/api/auth/attach",
                    post(|Json(body): Json<Value>| async move {
                        assert_eq!(body["secret"], "fixture-control");
                        StatusCode::OK
                    }),
                )
                .route("/api/home/cli-mint/request", post(register))
                .route("/api/home/cli-mint/claim", post(claim))
                .route(
                    "/api/auth/home/lock-status",
                    get(move |headers: HeaderMap| async move {
                        assert_eq!(headers["origin"], base);
                        status(*read.lock().unwrap())
                    }),
                )
                .route("/api/auth/home/:action", post(change));
            let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            Self { home, task }
        }
    }

    fn status((wrapped, locked): (bool, bool)) -> Json<Value> {
        Json(json!({
            "locked": locked,
            "kek_backend": if wrapped { "passphrase-argon2id" } else { "legacy-plaintext" },
            "legacy_plaintext_keys_present": true,
            "later": false
        }))
    }

    #[tokio::test]
    async fn security_commands_use_the_running_home_and_explain_refusals() {
        let gateway = Gateway::start().await;
        for (action, expected) in [
            ("status", Some((false, true))),
            ("unlock", None),
            ("wrap-keys", Some((true, true))),
            ("unlock", Some((true, false))),
            ("lock", Some((true, true))),
            ("status", Some((true, true))),
        ] {
            let mut child = gateway.command(action).spawn().unwrap();
            if matches!(action, "unlock" | "wrap-keys") {
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(format!("{PHRASE}\n").as_bytes())
                    .await
                    .unwrap();
            }
            let output = child.wait_with_output().await.unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            let stdout = String::from_utf8(output.stdout).unwrap();
            for secret in [PHRASE, GRANT, "fixture-control"] {
                assert!(!stderr.contains(secret) && !stdout.contains(secret));
            }
            if let Some(keys) = expected {
                assert!(output.status.success(), "{action}: {stderr}");
                assert_eq!(
                    serde_json::from_str::<Value>(&stdout).unwrap(),
                    status(keys).0
                );
            } else {
                assert!(!output.status.success());
                assert!(
                    stderr.contains("Run elastos security wrap-keys"),
                    "{stderr}"
                );
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn interrupt_restores_terminal_echo() {
        use std::os::fd::{AsRawFd, FromRawFd};
        use tokio::time::{sleep, timeout, Duration};
        let gateway = Gateway::start().await;
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty writes two distinct descriptors on success.
        let (_master, tty) = unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                0
            );
            (
                std::fs::File::from_raw_fd(master),
                std::fs::File::from_raw_fd(slave),
            )
        };
        let echo = || {
            let mut settings = std::mem::MaybeUninit::uninit();
            // SAFETY: tty stays open and tcgetattr initializes settings on success.
            unsafe {
                assert_eq!(libc::tcgetattr(tty.as_raw_fd(), settings.as_mut_ptr()), 0);
                settings.assume_init().c_lflag & libc::ECHO != 0
            }
        };
        assert!(echo());
        let mut child = gateway
            .command("unlock")
            .stdin(tty.try_clone().unwrap())
            .spawn()
            .unwrap();
        timeout(Duration::from_secs(10), async {
            while echo() {
                assert!(child.try_wait().unwrap().is_none());
                sleep(Duration::from_millis(10)).await;
            }
            // SAFETY: the child is still ours and has not been reaped.
            assert_eq!(
                unsafe { libc::kill(child.id().unwrap() as i32, libc::SIGINT) },
                0
            );
            assert!(!child.wait().await.unwrap().success());
        })
        .await
        .unwrap();
        assert!(echo());
    }
}
