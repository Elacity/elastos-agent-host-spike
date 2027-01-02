#[cfg(all(unix, not(elastos_unsupported_os_check)))]
mod emergency {
    use elastos_runtime::signature::{generate_keypair, SigningKey};
    use nix::sys::signal::{killpg, Signal};
    use nix::unistd::Pid;
    use std::{fs, io, process::Stdio};
    use tokio::{
        io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader},
        process::Command,
        time::{timeout, Duration},
    };

    const OUTPUT_LIMIT: usize = 8192;

    async fn capture<T>(
        pipe: impl AsyncRead + Unpin,
        on_first_line: impl FnOnce() -> T,
    ) -> io::Result<(String, T)> {
        let mut reader = BufReader::new(pipe.take((OUTPUT_LIMIT + 1) as u64));
        let mut text = String::new();
        reader.read_line(&mut text).await?;
        let snapshot = on_first_line();
        reader.read_to_string(&mut text).await?;
        if text.len() > OUTPUT_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "excess CLI output",
            ));
        }
        Ok((text, snapshot))
    }

    #[tokio::test]
    async fn rotation_capture_rejects_excess_output() {
        let bytes = [b'x'; OUTPUT_LIMIT + 1];
        let (text, ()) = capture(&bytes[..OUTPUT_LIMIT], || ()).await.unwrap();
        assert_eq!(text.as_bytes(), &bytes[..OUTPUT_LIMIT]);
        let error = capture(&bytes[..], || ()).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "excess CLI output");
    }

    #[tokio::test]
    async fn emergency_rotate_reports_success_only_after_saving_key_and_epoch() {
        let home = tempfile::tempdir().unwrap();
        let data = if cfg!(target_os = "macos") {
            home.path().join("Library/Application Support/elastos")
        } else {
            home.path().join("elastos")
        };
        let store = data.join("capability_store");
        fs::create_dir_all(&store).unwrap();
        let key = data.join("signing_key");
        let epoch = store.join("epoch");
        let (original, _) = generate_keypair();
        fs::write(&key, original.as_bytes()).unwrap();

        let rotate = async || {
            let mut child = Command::new(env!("CARGO_BIN_EXE_elastos"))
                .env_clear()
                .env("HOME", home.path())
                .env("XDG_DATA_HOME", home.path())
                .current_dir(home.path())
                .args(["emergency", "rotate"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let group = Pid::from_raw(child.id().unwrap() as i32);
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let result = timeout(Duration::from_secs(15), async {
                // Snapshot at the success line (or EOF on refusal), before waiting for exit.
                let ((out, (saved_key, saved_epoch)), (err, ())) = tokio::try_join!(
                    capture(stdout, || (fs::read(&key), fs::read(&epoch))),
                    capture(stderr, || ()),
                )?;
                let (bytes, epoch) = (saved_key?, saved_epoch?);
                let status = child.wait().await?;
                let rotated = SigningKey::try_from(bytes.as_slice()).unwrap();
                Ok::<_, io::Error>((status, out, err, rotated, epoch))
            })
            .await;
            let failure = match result {
                Ok(Ok(output)) => return output,
                Ok(Err(error)) => error.to_string(),
                Err(_) => "exceeded 15 seconds".into(),
            };
            let _ = killpg(group, Signal::SIGKILL);
            let _ = child.wait().await;
            panic!("emergency rotate: {failure}");
        };

        // What the owner answered an app, on a Home where answers last.
        let answers = data.join("ElastOS/System/Auth/app-answers.json");
        fs::create_dir_all(answers.parent().unwrap()).unwrap();
        let kept = serde_json::json!({
            "schema": "elastos.apps.answers/v1", "lasts": "until_taken_back",
            "answers": [{
                "id": "a1", "principal_id": "person:local:owner", "publisher_did": "did:key:maker",
                "app_name": "recipes", "install_number": 1, "asks": [], "action": "read",
                "resource": "localhost://Users/0123456789abcdef/Cooking/*", "allowed": true,
                "answered_at": 1, "used_at": 1,
            }],
        });
        fs::write(&answers, kept.to_string()).unwrap();
        let saved_answers = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(&answers).unwrap()).unwrap()
        };

        fs::write(&epoch, b"damaged").unwrap();
        let (status, out, err, saved_key, saved_epoch) = rotate().await;
        assert_eq!(status.code(), Some(1));
        assert!(out.is_empty() && !err.contains("Signing key rotated."));
        assert!(err.contains(
            "Key rotation failed. Check the Home data directory and capability store before retrying."
        ));
        assert!(err.contains("Invalid capability epoch"));
        assert!(saved_key == original);
        assert_eq!(saved_epoch, b"damaged");
        assert_eq!(saved_answers(), kept, "no key changed, so nothing ends");

        fs::write(&epoch, b"7").unwrap();
        let (status, out, err, saved_key, saved_epoch) = rotate().await;
        assert!(status.success(), "{err}");
        assert_eq!(out.lines().next(), Some("Signing key rotated."));
        assert_eq!(saved_epoch, b"8");
        assert!(saved_key != original);
        let public = hex::encode(saved_key.verifying_key().as_bytes());
        assert_eq!(
            out.lines().nth(1).unwrap(),
            format!("  New public key: {public}")
        );
        let mut ended = kept;
        ended["answers"] = serde_json::json!([]);
        assert_eq!(saved_answers(), ended, "no app gets a right back");
    }
}

#[cfg(unix)]
#[test]
fn security_status_requires_the_running_gateway() {
    use elastos_common::test_process::TestCommand as _;
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_elastos"))
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path())
        .args(["security", "status"])
        .test_output()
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

    // The CLI talks to a fixture supervisor. Only the VM is simulated at
    // launch: its console connects to the production bridge on a Unix socket.
    #[tokio::test]
    async fn wire_u05_capsule_cli_receives_bridge_refusal() {
        use elastos_runtime::provider::ProviderRegistry;
        use elastos_server::resource_bridge::spawn_resource_bridge;
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, BufReader};

        let home = tempfile::tempdir_in("/tmp").unwrap();
        let path = home.path().to_owned();
        let manifest = json!({
            "schema":"elastos.capsule/v1","name":"frame-test","version":"0.1.0",
            "role":"app","type":"microvm","entrypoint":"rootfs.ext4"
        });
        std::fs::write(path.join("capsule.json"), manifest.to_string()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let coords = path.join("runtime-coords.json");
        let runtime = json!({
            "api_url":format!("http://{}",listener.local_addr().unwrap()),
            "attach_secret":"fixture","pid":std::process::id(),"runtime_kind":"operator"
        });
        std::fs::write(&coords, runtime.to_string()).unwrap();
        let socket = path.join("console");
        let launch = move |Json(body): Json<Value>| async move {
            assert_eq!(body["name"], "frame-test");
            let registry = Arc::new(ProviderRegistry::new());
            spawn_resource_bridge(&socket, registry, String::new(), None)
                .await
                .unwrap();
            let mut guest = tokio::net::UnixStream::connect(socket).await.unwrap();
            guest.write_all(&vec![b'x'; 1_048_577]).await.unwrap();
            // 3 s to detect a wait for LF, 15 s overall including CLI startup and attach.
            let mut lines = BufReader::new(guest).lines();
            let read = tokio::time::timeout(Duration::from_secs(3), lines.next_line()).await;
            let code = match read {
                Ok(Ok(Some(line))) => {
                    serde_json::from_str::<Value>(&line).unwrap()["response"]["code"].clone()
                }
                _ => json!("missing bridge reply"),
            };
            Json(json!({"status":"error","error":code}))
        };
        let plan = Json(json!({"status":"ok","capsules":["frame-test"],"externals":[]}));
        let ensure = Json(json!({"status":"ok","path":path}));
        let api = Router::new()
            .route("/api/health", get("ok"))
            .route("/api/auth/attach", post(Json(json!({"token":"fixture"}))))
            .route("/api/supervisor/resolve-plan", post(plan))
            .route("/api/supervisor/ensure-capsule", post(ensure))
            .route("/api/supervisor/launch-capsule", post(launch));
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        let mut child = Command::new(env!("CARGO_BIN_EXE_elastos"))
            .process_group(0)
            .kill_on_drop(true)
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("ELASTOS_RUNTIME_COORDS_FILE", coords)
            .args(["capsule", "frame-test"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let wait = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
        server.abort();
        let _ = server.await;
        if wait.is_err() {
            use nix::sys::signal::{killpg, Signal};
            let group = nix::unistd::Pid::from_raw(child.id().unwrap() as i32);
            let _ = killpg(group, Signal::SIGKILL);
            child.wait().await.unwrap();
            panic!("capsule launch exceeded 15 seconds");
        }
        let output = child.wait_with_output().await.unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("launch-capsule returned error: request_too_large"),
            "{error}"
        );
    }

    struct Gateway {
        home: tempfile::TempDir,
        task: tokio::task::JoinHandle<()>,
        /// What came to the doors of the key store and of a new passphrase.
        asked: Arc<Mutex<Vec<(String, Value)>>>,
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
            // The one change that the owner read about and approved.
            let approved = Arc::new(Mutex::new(Value::Null));
            let read_by_owner = approved.clone();
            let register = move |Json(body): Json<Value>| async move {
                *read_by_owner.lock().unwrap() = body["change"].clone();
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
            let covered = approved.clone();
            let change = move |Path(action): Path<String>, headers: HeaderMap, body: Bytes| async move {
                assert!(headers["x-elastos-home-token"] == GRANT);
                let sent = serde_json::from_slice(&body).unwrap_or_default();
                assert_eq!(
                    covered.lock().unwrap().take(),
                    what_it_takes(&action, &sent)
                );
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
            let asked = Arc::new(Mutex::new(Vec::new()));
            let door = |keys: Option<(bool, bool)>| {
                let (asked, covered) = (asked.clone(), approved.clone());
                post(
                    move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| async move {
                        assert!(headers["x-elastos-home-token"] == GRANT);
                        let body = match body.is_empty() {
                            true => Value::Null,
                            false => serde_json::from_slice(&body).unwrap(),
                        };
                        let action = uri.path().strip_prefix("/api/auth/home/").unwrap();
                        assert_eq!(covered.lock().unwrap().take(), what_it_takes(action, &body));
                        let refused = body["passphrase"] == "a wrong passphrase";
                        asked.lock().unwrap().push((uri.path().to_owned(), body));
                        if refused {
                            let text =
                                "That is not the passphrase of this Home. Nothing was changed.";
                            return (StatusCode::UNAUTHORIZED, text).into_response();
                        }
                        match keys {
                            Some(keys) => status(keys).into_response(),
                            None => Json(store()).into_response(),
                        }
                    },
                )
            };
            let store = "/api/auth/home/key-store";
            let app = Router::new()
                .route(store, door(None))
                .route(&format!("{store}/turn-on"), door(None))
                .route(&format!("{store}/turn-off"), door(None))
                .route(&format!("{store}/unlock"), door(Some((true, false))))
                .route(
                    "/api/auth/home/change-passphrase",
                    door(Some((true, false))),
                )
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
            Self { home, task, asked }
        }
    }

    /// The change that Home's owner has to approve before this door opens.
    fn what_it_takes(action: &str, body: &Value) -> Value {
        let command = match action {
            "lock" => json!("lock"),
            "unlock" => json!("unlock"),
            "wrap-keys" => json!({ "wrap_keys": {
                "without_recovery_kit": body["without_recovery_kit"],
                "recovery_kit_saved": body["recovery_kit_saved"],
            } }),
            "change-passphrase" if body["forgotten"] == true => json!("replace_passphrase"),
            "change-passphrase" => json!("change_passphrase"),
            "key-store" => json!("key_store_status"),
            "key-store/turn-on" => json!("key_store_on"),
            "key-store/turn-off" => json!("key_store_off"),
            "key-store/unlock" => json!("unlock_by_key_store"),
            _ => panic!("no owner approves {action}"),
        };
        json!({ "keys": command })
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
            let output = tokio::time::timeout(elastos_common::test_process::LIMIT, async {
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
                child.wait_with_output().await.unwrap()
            })
            .await
            .unwrap_or_else(|_| panic!("security {action} timed out"));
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

    fn store() -> Value {
        json!({
            "on": true, "offered": true, "name": "key store", "signed_in": true,
            "place": "the key store of the computer that runs this Home"
        })
    }

    /// Each command asks its own door with exactly what its person typed.
    #[tokio::test]
    async fn the_key_store_and_a_new_passphrase_from_the_terminal() {
        let gateway = Gateway::start().await;
        let next = "another passphrase";
        let old = PHRASE;
        let open = status((true, false)).0;
        let typed = json!({ "passphrase": old });
        for (words, input, door, body, answer) in [
            (
                &["key-store", "on"][..],
                format!("{old}\n"),
                "home/key-store/turn-on",
                typed.clone(),
                store(),
            ),
            (
                &["key-store", "status"],
                String::new(),
                "home/key-store",
                Value::Null,
                store(),
            ),
            (
                &["unlock", "--key-store"],
                String::new(),
                "home/key-store/unlock",
                Value::Null,
                open.clone(),
            ),
            (
                &["change-passphrase"],
                format!("{old}\n{next}\n"),
                "home/change-passphrase",
                json!({ "passphrase": old, "forgotten": false, "new_passphrase": next }),
                open.clone(),
            ),
            (
                &["change-passphrase", "--forgotten"],
                format!("{next}\n"),
                "home/change-passphrase",
                json!({ "forgotten": true, "new_passphrase": next }),
                open,
            ),
            (
                &["key-store", "off"],
                format!("{old}\n"),
                "home/key-store/turn-off",
                typed,
                store(),
            ),
        ] {
            let output = tokio::time::timeout(elastos_common::test_process::LIMIT, async {
                let mut child = gateway.command(words[0]).args(&words[1..]).spawn().unwrap();
                let mut stdin = child.stdin.take().unwrap();
                // A command that asks nothing can end before it is written to.
                let _ = stdin.write_all(input.as_bytes()).await;
                drop(stdin);
                child.wait_with_output().await.unwrap()
            })
            .await
            .unwrap_or_else(|_| panic!("security {words:?} timed out"));
            let stderr = String::from_utf8(output.stderr).unwrap();
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert!(output.status.success(), "{words:?}: {stderr}");
            for secret in [old, next, GRANT] {
                assert!(!stderr.contains(secret) && !stdout.contains(secret));
            }
            let printed: Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(printed, answer, "{words:?}");
            let asked = gateway.asked.lock().unwrap().pop().unwrap();
            assert_eq!(asked, (format!("/api/auth/{door}"), body), "{words:?}");
        }
        let output = tokio::time::timeout(elastos_common::test_process::LIMIT, async {
            let mut child = gateway.command("key-store").arg("on").spawn().unwrap();
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(b"a wrong passphrase\n").await.unwrap();
            drop(stdin);
            child.wait_with_output().await.unwrap()
        })
        .await
        .unwrap_or_else(|_| panic!("security key-store on timed out"));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success());
        assert!(
            stderr.contains("That is not the passphrase of this Home. Nothing was changed."),
            "{stderr}"
        );
        assert!(!stderr.contains("a wrong passphrase"));
    }

    /// A new passphrase is typed twice in a terminal. Two that differ send
    /// nothing, so Home keeps its keys as they are.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_new_passphrase_is_asked_twice_in_a_terminal() {
        use std::os::fd::FromRawFd;
        use tokio::time::{timeout, Duration};
        let gateway = Gateway::start().await;
        for (again, wrapped, said) in [
            (
                "fixture phrase onyl",
                false,
                Some("The two passphrases differ"),
            ),
            ("short", false, Some("The two passphrases differ")),
            (PHRASE, true, None),
        ] {
            let (mut master, mut slave) = (-1, -1);
            let null = std::ptr::null_mut();
            // SAFETY: openpty writes two fresh descriptors, and each File owns one.
            let (mut master, tty) = unsafe {
                assert_eq!(
                    libc::openpty(&mut master, &mut slave, null, null as _, null as _),
                    0
                );
                (
                    std::fs::File::from_raw_fd(master),
                    std::fs::File::from_raw_fd(slave),
                )
            };
            // The terminal keeps both lines until the command asks for them.
            std::io::Write::write_all(&mut master, format!("{PHRASE}\n{again}\n").as_bytes())
                .unwrap();
            let child = gateway.command("wrap-keys").stdin(tty).spawn().unwrap();
            let output = timeout(Duration::from_secs(10), child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
            let shown = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.success(), wrapped, "{shown}");
            assert!(shown.contains("Home passphrase: "), "{shown}");
            assert!(shown.contains("Type it again: "), "{shown}");
            assert!(said.is_none_or(|said| shown.contains(said)), "{shown}");
            assert!(!shown.contains(PHRASE), "{shown}");
            let state = timeout(Duration::from_secs(10), gateway.command("status").output())
                .await
                .unwrap_or_else(|_| panic!("security status timed out"))
                .unwrap();
            let state = serde_json::from_slice::<Value>(&state.stdout).unwrap();
            assert_eq!(state, status((wrapped, true)).0);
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

/// A small script that runs the program in a terminal window of its own.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod in_a_script {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct Window {
        keys: std::fs::File,
        screen: mpsc::Receiver<Vec<u8>>,
        shown: String,
        script: Child,
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = self.script.kill();
            let _ = self.script.wait();
        }
    }

    impl Window {
        fn open(home: &std::path::Path, script: &str) -> Self {
            let (mut master, mut slave) = (-1, -1);
            let null = std::ptr::null_mut();
            // SAFETY: openpty writes two fresh descriptors, and each File owns one.
            let (keys, tty) = unsafe {
                assert_eq!(
                    libc::openpty(&mut master, &mut slave, null, null as _, null as _),
                    0
                );
                (
                    std::fs::File::from_raw_fd(master),
                    std::fs::File::from_raw_fd(slave),
                )
            };
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", script])
                .env("ELASTOS", env!("CARGO_BIN_EXE_elastos"))
                .env("HOME", home)
                .env("XDG_DATA_HOME", home)
                .stdin(Stdio::from(tty.try_clone().unwrap()))
                .stdout(Stdio::from(tty.try_clone().unwrap()))
                .stderr(Stdio::from(tty));
            // SAFETY: only async-signal-safe calls between fork and exec.
            unsafe {
                command.pre_exec(move || {
                    if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::close(master);
                    Ok(())
                })
            };
            let script = command.spawn().unwrap();
            let (tell, screen) = mpsc::channel();
            let mut seen = keys.try_clone().unwrap();
            std::thread::spawn(move || {
                let mut some = [0; 1024];
                while let Ok(read @ 1..) = seen.read(&mut some) {
                    if tell.send(some[..read].to_vec()).is_err() {
                        break;
                    }
                }
            });
            Self {
                keys,
                screen,
                shown: String::new(),
                script,
            }
        }

        fn shows(&mut self, text: &str) {
            let limit = Instant::now() + Duration::from_secs(20);
            while !self.shown.contains(text) {
                let left = limit.saturating_duration_since(Instant::now());
                match self.screen.recv_timeout(left) {
                    Ok(some) => self.shown.push_str(&String::from_utf8_lossy(&some)),
                    Err(_) => panic!("no {text:?} in: {}", self.shown),
                }
            }
        }

        fn types(&mut self, keys: &[u8]) {
            self.keys.write_all(keys).unwrap();
        }
    }

    /// The program reads the answer to its question, and Ctrl+C ends it, also
    /// when a script runs it and not the person's own shell.
    #[test]
    fn a_question_takes_its_answer_and_ctrl_c() {
        let home = tempfile::tempdir().unwrap();
        let asks = r#"trap 'echo heard' INT; "$ELASTOS" identity nickname set; echo "ended $?.""#;
        let mut window = Window::open(home.path(), asks);
        window.shows("Nickname: ");
        window.types(b"alice\n");
        window.shows("Nickname set to 'alice'.");
        window.shows("ended 0.");

        let mut window = Window::open(home.path(), asks);
        window.shows("Nickname [alice]: ");
        window.types(b"\x03");
        window.shows("ended 130.");
    }
}
