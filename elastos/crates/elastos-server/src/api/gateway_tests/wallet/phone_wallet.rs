//! A stand-in phone through Home's own line: pair, pay, refuse, break off,
//! start again. The relay service lives in the test; nothing leaves this computer.
use super::*;
use elastos_phone_wallet::stand_in::{Phone, Relay, ADDRESS, DAY, OTHER};
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex as StdMutex;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

const PHONE: &str = "/api/apps/wallet-walletconnect/phone";
const PLACE: &str = ".AppData/ElastOS/PhoneWallet/connection.json";
const SHOWN: &str = "0xabababababababababababababababababababababababababababababababab";
const PAID: &str = "0x7f6e504bfad60b485450578e05678ed3e8e8c4751d3c6160be17160d63ec90f9";

/// The relay service of the test. It gives a message out again on each new line
/// until Home says that it has it, as the real one does.
#[derive(Default)]
struct Service {
    relay: Relay,
    lines: Vec<UnboundedSender<Option<String>>>,
    kept: Vec<(Value, String, String)>,
}

impl Service {
    fn bring(&mut self, topic: &str, message: &str) -> Value {
        let (id, frame) = self.relay.delivery(topic, message);
        if self.relay.listening.iter().any(|known| known == topic) {
            if let Some(line) = self.lines.last() {
                let _ = line.send(Some(frame.clone()));
            }
        }
        self.kept.push((id.clone(), topic.to_owned(), frame));
        id
    }
    fn take(&mut self, frame: &str) -> Vec<String> {
        let mut out: Vec<_> = self.relay.take(frame).into_iter().collect();
        let receipts = &self.relay.receipts;
        self.kept.retain(|(id, _, _)| !receipts.contains(id));
        let frame: Value = serde_json::from_str(frame).unwrap();
        if frame["method"] == "irn_subscribe" {
            let waiting = self.kept.iter();
            out.extend(
                waiting
                    .filter(|(_, topic, _)| frame["params"]["topic"] == topic.as_str())
                    .map(|(_, _, frame)| frame.clone()),
            );
        }
        out
    }
}

/// What Wallet does with a yes, so that a test can stop it in the middle.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wallet {
    Works,
    /// It does not use the yes up.
    Refuses,
    /// It uses the yes up, and its answer gets lost.
    LosesTheAnswer,
    /// It uses the yes up and never answers.
    Hangs,
    /// It writes a no down, and its answer gets lost.
    LosesTheNo,
    /// It does not write a no down.
    RefusesTheNo,
    /// It works, and meanwhile the disk stops taking anything from Home.
    FillsTheDisk,
    /// It uses the yes up, and answers when it does something else.
    WaitsWithTheYes,
    /// It does not write a no down until it does something else.
    WaitsWithTheNo,
    /// It does nothing at all until it does something else.
    Waits,
}

struct TestWallet {
    inner: RecordingWalletProvider,
    does: StdMutex<Wallet>,
    /// It has begun to wait.
    waits: tokio::sync::Notify,
    folder: PathBuf,
}

impl TestWallet {
    async fn wait(&self) {
        let does = *self.does.lock().unwrap();
        self.waits.notify_one();
        while *self.does.lock().unwrap() == does {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[async_trait::async_trait]
impl Provider for TestWallet {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.inner.handle(request).await
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "phone-wallet-test-wallet"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let yes = request.to_string().contains("approve_connector_handoff");
        let does = *self.does.lock().unwrap();
        if yes && does == Wallet::Refuses {
            return Err(ProviderError::Provider("not now".into()));
        }
        let no = request.to_string().contains("reject_approval");
        if no && does == Wallet::RefusesTheNo {
            return Err(ProviderError::Provider("not now".into()));
        }
        if does == Wallet::Waits || no && does == Wallet::WaitsWithTheNo {
            self.wait().await;
        }
        let answer = self.inner.send_raw(request).await;
        if no && does == Wallet::LosesTheNo {
            return Err(ProviderError::Provider("the answer got lost".into()));
        }
        if yes {
            match does {
                Wallet::Works
                | Wallet::Refuses
                | Wallet::LosesTheNo
                | Wallet::RefusesTheNo
                | Wallet::WaitsWithTheNo
                | Wallet::Waits => {}
                Wallet::WaitsWithTheYes => self.wait().await,
                Wallet::FillsTheDisk => rights(&self.folder, 0o500),
                Wallet::LosesTheAnswer => {
                    return Err(ProviderError::Provider("the answer got lost".into()))
                }
                Wallet::Hangs => std::future::pending::<()>().await,
            }
        }
        answer
    }
}

struct World {
    f: Fixture,
    service: Arc<StdMutex<Service>>,
    server: tokio::task::JoinHandle<()>,
    wallet: Arc<TestWallet>,
    principal: String,
}

impl Drop for World {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// One line of Home at the stand-in relay service.
async fn serve(
    mut connection: UnixStream,
    acceptor: tokio_rustls::TlsAcceptor,
    service: Arc<StdMutex<Service>>,
) {
    while let Ok(byte) = connection.read_u8().await {
        if byte == b'\n' {
            break;
        }
    }
    let Ok(tls) = acceptor.accept(connection).await else {
        return;
    };
    let Ok(mut socket) = tokio_tungstenite::accept_async(tls).await else {
        return;
    };
    let (line, mut from_test) = unbounded_channel();
    {
        let mut service = service.lock().unwrap();
        service.lines.push(line);
        service.relay.listening.clear();
    }
    loop {
        tokio::select! {
            frame = from_test.recv() => match frame.flatten() {
                Some(frame) => if socket.send(Message::Text(frame)).await.is_err() { return },
                None => return,
            },
            frame = socket.next() => match frame {
                Some(Ok(Message::Text(frame))) => {
                    let answers = service.lock().unwrap().take(&frame);
                    for answer in answers {
                        if socket.send(Message::Text(answer)).await.is_err() { return }
                    }
                }
                Some(Ok(Message::Ping(_))) => if socket.flush().await.is_err() { return },
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

impl World {
    async fn new() -> Self {
        Self::with(true).await
    }
    /// `sealed`: the person's files have a key, and it opens with a passphrase.
    async fn with(sealed: bool) -> Self {
        let data = tempfile::Builder::new()
            .prefix("pw-")
            .tempdir_in(if cfg!(target_os = "macos") {
                "/private/tmp"
            } else {
                "/tmp"
            })
            .unwrap();
        std::fs::set_permissions(data.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        elastos_identity::load_or_create_did(data.path()).unwrap();
        unlock(data.path());
        let f = Fixture::with_data(data).await;
        let principal = runtime_wallet_authority_for_app_token(
            f.data.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            &f.connector,
        )
        .verified_context()
        .principal_id()
        .to_owned();
        if sealed {
            crate::auth::store_test_principal_root_protection(f.data.path(), &principal);
        }
        let wallet = Arc::new(TestWallet {
            inner: RecordingWalletProvider::new(MockWalletProvider::default()),
            does: StdMutex::new(Wallet::Works),
            waits: Default::default(),
            folder: file_of(f.data.path(), &principal)
                .parent()
                .unwrap()
                .to_owned(),
        });
        let registry = f.state.provider_registry.as_ref().unwrap();
        registry
            .register_sub_provider("wallet", wallet.clone())
            .await
            .unwrap();
        // The fixture's own relay only echoes. This one takes its place.
        f.relay.abort();
        let path = f.data.path().join("relay.sock");
        std::fs::remove_file(&path).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let (client, acceptor) = relay_certificate();
        *f.state.walletconnect.tls.lock().unwrap() = Some(client);
        let service = Arc::new(StdMutex::new(Service::default()));
        let shared = service.clone();
        let server = tokio::spawn(async move {
            let mut lines = tokio::task::JoinSet::new();
            while let Ok((connection, _)) = listener.accept().await {
                lines.spawn(serve(connection, acceptor.clone(), shared.clone()));
            }
        });
        Self {
            f,
            service,
            server,
            wallet,
            principal,
        }
    }

    async fn call_as(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let request = Request::builder()
            .header(HOST, self.f.addr.as_str())
            .header("origin", "null")
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .method(method)
            .uri(format!("{PHONE}{path}"))
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let response = self.f.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"text": text})),
        )
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call_as(&self.f.connector, method, path, body).await
    }
    async fn look(&self) -> Value {
        self.look_as(&self.f.connector).await
    }
    async fn look_as(&self, token: &str) -> Value {
        let (status, view) = self.call_as(token, "GET", "", None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        view
    }
    /// Looks as a page does, until something holds.
    async fn until(&self, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
        self.until_as(&self.f.connector, what, holds).await
    }
    async fn until_as(&self, token: &str, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let view = self.look_as(token).await;
            if holds(&view) {
                return view;
            }
            assert!(std::time::Instant::now() < deadline, "{what}: {view}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    async fn told(&self, what: &str) -> Value {
        let view = self
            .until(what, |view| {
                news(view).iter().any(|one| one["what"] == what)
            })
            .await;
        news(&view)
            .iter()
            .rev()
            .find(|one| one["what"] == what)
            .unwrap()
            .clone()
    }
    async fn posted(&self, tag: u64, count: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while self.count(tag) < count {
            assert!(
                std::time::Instant::now() < deadline,
                "no message {tag} at the relay service"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    fn count(&self, tag: u64) -> usize {
        let service = self.service.lock().unwrap();
        (service.relay.posted.iter())
            .filter(|posted| posted.tag == tag)
            .count()
    }
    fn says(&self, phone: &Phone, message: &str) -> Value {
        self.service.lock().unwrap().bring(&phone.topic(), message)
    }
    fn break_the_line(&self) {
        for line in self.service.lock().unwrap().lines.drain(..) {
            let _ = line.send(None);
        }
    }

    /// Shows a code, scans it and allows two addresses for paying.
    async fn pair(&self) -> Phone {
        let codes = self.count(1100);
        let (status, shown) = self.call("POST", "", None).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(shown["stage"], "code");
        self.posted(1100, codes + 1).await;
        let mut phone = Phone::scan(
            shown["code"].as_str().unwrap(),
            &self.service.lock().unwrap().relay,
        );
        let yes = phone.yes();
        self.service
            .lock()
            .unwrap()
            .bring(&phone.pairing_topic(), &yes);
        let settled = phone.settle(
            json!({"eip155": {"accounts": [format!("eip155:20:{ADDRESS}"), format!("eip155:8453:{ADDRESS}")],
                "methods": ["personal_sign", "eth_sendTransaction"], "events": []}}),
            now_ts() + 7 * DAY,
        );
        self.says(&phone, &settled);
        self.until("connected", |view| view["stage"] == "connected")
            .await;
        phone
    }

    /// A payment that waits in Wallet for its yes.
    async fn payment(&self, id: &str, change: impl FnOnce(&mut Value)) {
        let mut request = json!({
            "request_id": id, "status": "pending", "intent": "transaction_intent",
            "requested_by_actor": "documents", "resource": "elastos://content/buy", "reason": "A payment",
            "account_id": format!("wallet:eip155:20:{ADDRESS}"), "address": ADDRESS, "proof_type": "siwe",
            "chain_namespace": "eip155:20", "connector_id": WALLET_WALLETCONNECT_CAPSULE_ID,
            "principal_id": self.principal, "session_id": self.session(&self.f.connector),
            "payload_hash": SHOWN, "created_at": now_ts(), "expires_at": now_ts() + 600,
            // What the stand-in Wallet hands over.
            "payload": {"from": ADDRESS, "to": format!("0x{}", "22".repeat(20)), "value": "0x1", "data": "0x",
                "gas_limit": "0x5208", "gas_price": "0x3b9aca00", "nonce": "0x1", "chain_id": 20},
        });
        change(&mut request);
        let approvals = &self.wallet.inner.provider.approvals;
        approvals.lock().await.push(request);
    }
    /// Words of a website that wait in Wallet for their yes.
    async fn words(&self, id: &str) {
        self.payment(id, |request| {
            request["intent"] = json!("browser_personal_sign");
            request["payload"] = json!({"message": "Sign in to the shop"});
        })
        .await;
    }
    fn session(&self, token: &str) -> String {
        runtime_wallet_authority_for_app_token(
            self.f.data.path(),
            WALLET_WALLETCONNECT_CAPSULE_ID,
            token,
        )
        .verified_context()
        .session_id()
        .to_owned()
    }
    async fn record(&self, id: &str) -> Value {
        let approvals = self.wallet.inner.provider.approvals.lock().await;
        approvals
            .iter()
            .find(|request| request["request_id"] == id)
            .unwrap()
            .clone()
    }
    async fn yes_to(&self, id: &str) -> (StatusCode, Value) {
        let body = json!({"payload_hash": SHOWN});
        self.call("POST", &format!("/requests/{id}"), Some(body))
            .await
    }
    /// The last question, as the phone reads it.
    fn question(&self, phone: &Phone) -> Value {
        let service = self.service.lock().unwrap();
        let posted = service.relay.posted.iter().rev();
        phone.hears(posted.clone().find(|posted| posted.tag == 1108).unwrap())
    }

    /// While Wallet waits in the middle of `call`, `end` happens. No key stays in
    /// the memory, and the call ends without Wallet. Gives what it answered.
    async fn ended_by(
        &self,
        does: Wallet,
        call: impl std::future::Future<Output = (StatusCode, Value)>,
        end: impl std::future::Future<Output = ()>,
    ) -> (StatusCode, Value) {
        *self.wallet.does.lock().unwrap() = does;
        let wiped = async {
            self.wallet.waits.notified().await;
            end.await;
            // A turn that goes on holds the place, and this waits for it.
            while !gateway_walletconnect::phone::forgotten_for_test(&self.f.state).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let both = async { tokio::join!(call, wiped).0 };
        let answer = tokio::time::timeout(Duration::from_secs(10), both)
            .await
            .expect("the end does not wait for Wallet");
        *self.wallet.does.lock().unwrap() = Wallet::Works;
        answer
    }
    async fn lock(&self) {
        crate::HomeKeyVault::lock(self.f.data.path());
    }
    async fn turn_off(&self) {
        let (_, grant) = self.f.route(&self.f.inbox, INTERNET, None).await;
        self.f.answer(&grant, true).await;
        assert!(!self.file().exists());
    }

    /// Home stops and starts again: nothing but its disk is left.
    async fn restart(&mut self) {
        let old = self.f.state.clone();
        self.f.state.walletconnect = Default::default();
        *self.f.state.walletconnect.tls.lock().unwrap() =
            old.walletconnect.tls.lock().unwrap().clone();
        gateway_walletconnect::phone::process_ends_for_test(&old, &self.principal).await;
        self.f.app =
            gateway_router_with_api_url(self.f.state.clone(), format!("http://{}", self.f.addr));
    }
    fn file(&self) -> PathBuf {
        file_of(self.f.data.path(), &self.principal)
    }
}

fn file_of(data: &std::path::Path, principal: &str) -> PathBuf {
    let root = crate::auth::principal_localhost_root(principal);
    rooted_localhost_fs_path(data, &format!("{root}/{PLACE}")).unwrap()
}

fn rights(folder: &std::path::Path, mode: u32) {
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn unlock(dir: &std::path::Path) {
    // Works also in a build that cannot unlock with a passphrase.
    crate::auth::archive_custody::unlock_fixture(dir);
}

fn news(view: &Value) -> Vec<Value> {
    view["news"].as_array().cloned().unwrap_or_default()
}

fn told_of(view: &Value, id: &str, what: &str) -> bool {
    news(view)
        .iter()
        .any(|one| one["request_id"] == id && one["what"] == what)
}

#[tokio::test]
async fn phone_wallet_pairs_pays_refuses_breaks_off_and_starts_again() {
    let mut world = World::new().await;
    let (status, refused) = world.call("POST", "", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["error"], "walletconnect_internet_off");
    world.f.allow().await;
    let nothing = world.look().await;
    assert_eq!(nothing["stage"], "none");
    assert!(!world.file().exists(), "a look alone keeps nothing");
    assert!(world.service.lock().unwrap().lines.is_empty());

    let phone = world.pair().await;
    let view = world.told("connected").await;
    assert_eq!(view["number"], 1);
    let view = world.look().await;
    assert_eq!(view["phone"], "Stand-in Wallet");
    assert_eq!(view["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(view["accounts"][0]["chain_namespace"], "eip155:20");
    assert_eq!(view["code"], Value::Null, "the code is told once");

    // One yes, one question, one payment.
    world.payment("pay-1", |_| {}).await;
    let (status, view) = world.yes_to("pay-1").await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["asked"][0]["kind"], "payment");
    assert_eq!(view["asked"][0]["state"], "waiting");
    world.posted(1108, 1).await;
    assert_eq!(world.record("pay-1").await["status"], "approved");
    let question = world.question(&phone);
    assert_eq!(
        question["params"]["request"]["params"][0],
        json!({"from": ADDRESS, "to": format!("0x{}", "22".repeat(20)), "value": "0x1", "data": "0x",
            "gas": "0x5208", "gasPrice": "0x3b9aca00", "nonce": "0x1", "chainId": "0x14"})
    );
    assert_ne!(world.yes_to("pay-1").await.0, StatusCode::OK);
    let paid = phone.answer(question["id"].as_u64().unwrap(), json!(PAID));
    world.says(&phone, &paid);
    let told = world.told("paid").await;
    assert_eq!(told["request_id"], "pay-1");
    assert_eq!(told["transaction_hash"], PAID);
    let record = world.record("pay-1").await;
    assert_eq!(record["status"], "completed");
    assert_eq!(record["signed_result"]["transaction_hash"], PAID);
    assert_ne!(world.yes_to("pay-1").await.0, StatusCode::OK);
    assert_eq!(world.count(1108), 1);

    // The phone's own no.
    world.payment("pay-2", |_| {}).await;
    assert_eq!(world.yes_to("pay-2").await.0, StatusCode::OK);
    world.posted(1108, 2).await;
    let id = world.question(&phone)["id"].as_u64().unwrap();
    let no = phone.error(id, 5000);
    world.says(&phone, &no);
    assert_eq!(world.told("declined").await["request_id"], "pay-2");
    assert_eq!(world.record("pay-2").await["wallet_outcome"], "declined");

    // The line breaks while the phone has a question; it is not asked again.
    world.payment("pay-3", |_| {}).await;
    assert_eq!(world.yes_to("pay-3").await.0, StatusCode::OK);
    world.posted(1108, 3).await;
    world.break_the_line();
    world
        .until("the line opens again", |view| {
            let service = world.service.lock().unwrap();
            let listens = service.relay.listening == [phone.topic()];
            view["line"] == "open" && listens && !service.lines.is_empty()
        })
        .await;
    assert_eq!(world.count(1108), 3);

    // Home stops, the phone answers meanwhile, Home starts again.
    let id = world.question(&phone)["id"].as_u64().unwrap();
    world.restart().await;
    world.break_the_line();
    let paid = phone.answer(id, json!(PAID.replace("7f", "8f")));
    world.says(&phone, &paid);
    let view = world.look().await;
    assert_eq!(view["stage"], "connected");
    let told = world.until("paid after a start", |view| {
        news(view)
            .iter()
            .any(|one| one["request_id"] == "pay-3" && one["what"] == "paid")
    });
    told.await;
    assert_eq!(world.record("pay-3").await["status"], "completed");
    assert_eq!(world.count(1108), 3);

    // Disconnect while the phone has a question. It may still pay, so nobody says
    // that it was not asked, and the payment stays open in Wallet.
    world.payment("pay-4", |_| {}).await;
    assert_eq!(world.yes_to("pay-4").await.0, StatusCode::OK);
    world.posted(1108, 4).await;
    let (status, view) = world.call("DELETE", "", None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["stage"], "none");
    world.posted(1112, 1).await;
    let view = world.look().await;
    assert_eq!(view["asked"], json!([]));
    assert!(told_of(&view, "pay-4", "no_answer"), "{view}");
    assert!(!told_of(&view, "pay-4", "not_asked"), "{view}");
    let record = world.record("pay-4").await;
    assert_eq!(record["status"], "approved");
    assert_eq!(record["wallet_outcome"], Value::Null);
}

#[tokio::test]
async fn phone_wallet_is_kept_under_the_lock_and_ends_with_it() {
    let world = World::new().await;
    world.f.allow().await;
    let (_, shown) = world.call("POST", "", None).await;
    let code = shown["code"].as_str().unwrap().to_owned();
    let key = code.split("symKey=").nth(1).unwrap()[..64].to_owned();
    let on_disk = || String::from_utf8_lossy(&std::fs::read(world.file()).unwrap()).into_owned();
    assert!(!on_disk().contains(&key));
    let phone = world.pair().await;
    for word in ["talk", "asked", "news", "consent", ADDRESS, "Stand-in"] {
        assert!(!on_disk().contains(word), "{word} is readable");
    }
    let mode = std::fs::metadata(world.file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0);

    crate::HomeKeyVault::lock(world.f.data.path());
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let closed = {
                let service = world.service.lock().unwrap();
                service.lines.iter().all(|line| line.is_closed())
            };
            if closed && gateway_walletconnect::phone::forgotten_for_test(&world.f.state).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    closed.await.expect("the lock of Home ends line and memory");
    let (status, locked) = world.call("GET", "", None).await;
    assert_ne!(status, StatusCode::OK, "{locked}");
    assert_eq!(locked["accounts"], Value::Null);

    unlock(world.f.data.path());
    assert_eq!(world.look().await["stage"], "connected");
    // The connection is the same one: the phone can still end it.
    let mut phone = phone;
    let bye = phone.request("wc_sessionDelete", json!({}));
    world.says(&phone, &bye);
    world.told("disconnected_by_phone").await;
}

#[tokio::test]
async fn phone_wallet_is_not_paired_where_it_could_only_be_kept_in_the_open() {
    let world = World::with(false).await;
    world.f.allow().await;
    let (status, refused) = world.call("POST", "", None).await;
    assert_ne!(status, StatusCode::OK, "{refused}");
    assert_eq!(refused["code"], Value::Null);
    assert!(!world.file().exists());
    assert!(world.service.lock().unwrap().relay.posted.is_empty());
}

#[tokio::test]
async fn phone_wallet_that_cannot_be_read_is_not_an_empty_one() {
    let mut world = World::new().await;
    world.f.allow().await;
    world.pair().await;
    world.restart().await;
    std::fs::write(world.file(), b"{}").unwrap();
    for (method, path) in [("GET", ""), ("POST", "")] {
        let (status, view) = world.call(method, path, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{view}");
        assert_eq!(view["code"], "phone_unreadable");
    }
    assert_eq!(std::fs::read(world.file()).unwrap(), b"{}");
    // The person's own way out.
    let (status, view) = world.call("DELETE", "", None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.pair().await;
}

#[tokio::test]
async fn phone_wallet_refuses_a_request_before_its_yes_is_used_up() {
    let world = World::new().await;
    world.f.allow().await;
    let refused = |id: &'static str| {
        let world = &world;
        async move {
            let (status, answer) = world.yes_to(id).await;
            assert_ne!(status, StatusCode::OK, "{id}: {answer}");
            assert_eq!(world.record(id).await["status"], "pending", "{id}");
            assert_eq!(world.count(1108), 0, "{id}");
            answer
        }
    };
    world.payment("no-phone", |_| {}).await;
    assert_eq!(refused("no-phone").await["code"], "phone_not_connected");
    world.pair().await;
    for (id, field, value) in [
        (
            "changed",
            "payload_hash",
            json!(format!("0x{}", "cd".repeat(32))),
        ),
        ("not-allowed", "address", json!(OTHER)),
        ("other-chain", "chain_namespace", json!("eip155:1")),
        ("typed", "intent", json!("browser_typed_data_sign")),
        ("soon", "expires_at", json!(now_ts() + 200)),
        (
            "other-wallet",
            "connector_id",
            json!(WALLET_METAMASK_CAPSULE_ID),
        ),
    ] {
        world
            .payment(id, |request| request[field] = value.clone())
            .await;
        refused(id).await;
    }
    world
        .payment("odd-field", |request| {
            request["payload"]["value"] = json!(1)
        })
        .await;
    refused("odd-field").await;
    assert_eq!(world.look().await["asked"], json!([]));
}

#[tokio::test]
async fn phone_wallet_knows_when_the_phone_was_surely_not_asked() {
    // Wallet used the yes up, and its answer got lost.
    let mut world = World::new().await;
    world.f.allow().await;
    let phone = world.pair().await;
    *world.wallet.does.lock().unwrap() = Wallet::LosesTheAnswer;
    world.payment("lost", |_| {}).await;
    let (status, answer) = world.yes_to("lost").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["code"], "phone_not_asked");
    assert_eq!(world.told("not_asked").await["request_id"], "lost");
    let reason = elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON;
    assert_eq!(world.record("lost").await["rejection_reason"], reason);
    // Wallet did not take the yes. It may have been late only, so the request ends.
    *world.wallet.does.lock().unwrap() = Wallet::Refuses;
    world.payment("refused", |_| {}).await;
    assert_eq!(world.yes_to("refused").await.1["code"], "phone_not_asked");
    assert_eq!(world.record("refused").await["status"], "rejected");
    assert_eq!(world.record("refused").await["rejection_reason"], reason);

    // The way is free again.
    *world.wallet.does.lock().unwrap() = Wallet::Works;
    assert_eq!(world.count(1108), 0);
    world.payment("next", |_| {}).await;
    assert_eq!(world.yes_to("next").await.0, StatusCode::OK);
    world.posted(1108, 1).await;
    // An error of the phone is neither a yes nor a no.
    let id = world.question(&phone)["id"].as_u64().unwrap();
    world.says(&phone, &phone.error(id, -32000));
    assert_eq!(world.told("answer_unclear").await["request_id"], "next");
    assert_eq!(world.record("next").await["status"], "approved");

    // Home stops in the middle: the yes is used up, the question never written.
    *world.wallet.does.lock().unwrap() = Wallet::Hangs;
    world.payment("stopped", |_| {}).await;
    let asking = tokio::time::timeout(Duration::from_secs(1), world.yes_to("stopped"));
    assert!(asking.await.is_err());
    assert_eq!(world.record("stopped").await["status"], "approved");
    *world.wallet.does.lock().unwrap() = Wallet::Works;
    world.restart().await;
    let told = world.until("not asked after a start", |view| {
        news(view)
            .iter()
            .any(|one| one["request_id"] == "stopped" && one["what"] == "not_asked")
    });
    told.await;
    assert_eq!(world.record("stopped").await["rejection_reason"], reason);
    assert_eq!(world.count(1108), 1);

    // Wallet wrote the phone's no down, and its answer got lost. The person hears it.
    *world.wallet.does.lock().unwrap() = Wallet::LosesTheNo;
    world.payment("no", |_| {}).await;
    assert_eq!(world.yes_to("no").await.0, StatusCode::OK);
    world.posted(1108, 2).await;
    let id = world.question(&phone)["id"].as_u64().unwrap();
    world.says(&phone, &phone.error(id, 5000));
    assert_eq!(world.told("declined").await["request_id"], "no");
    assert_eq!(world.record("no").await["wallet_outcome"], "declined");
}

#[tokio::test]
async fn phone_wallet_keeps_before_it_sends() {
    let world = World::new().await;
    world.f.allow().await;
    let mut phone = world.pair().await;
    let folder = world.wallet.folder.as_path();
    rights(folder, 0o500);
    // No receipt for a message that Home could not keep, and no question.
    let longer = phone.request("wc_sessionExtend", json!({}));
    let id = world.says(&phone, &longer);
    world.payment("full", |_| {}).await;
    let (status, answer) = world.yes_to("full").await;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.record("full").await["status"], "pending");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!world.service.lock().unwrap().relay.receipts.contains(&id));
    assert_eq!(world.count(1108), 0);

    rights(folder, 0o700);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !world.service.lock().unwrap().relay.receipts.contains(&id) {
        assert!(std::time::Instant::now() < deadline, "it comes again");
        world.call("GET", "", None).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(world.yes_to("full").await.0, StatusCode::OK);
    world.posted(1108, 1).await;

    // The disk refuses after the yes, when the question itself has to be kept.
    // What is not kept does not go out, and the next start knows it.
    *world.wallet.does.lock().unwrap() = Wallet::FillsTheDisk;
    world.payment("late", |_| {}).await;
    let (status, answer) = world.yes_to("late").await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["code"], "phone_not_asked");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.count(1108), 1);
    rights(folder, 0o700);
    assert_eq!(world.told("not_asked").await["request_id"], "late");
    let reason = elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON;
    assert_eq!(world.record("late").await["rejection_reason"], reason);
    assert_eq!(world.count(1108), 1);
}

#[tokio::test]
async fn phone_wallet_ends_for_everybody_at_turn_off() {
    let world = World::new().await;
    world.f.allow().await;
    let phone = world.pair().await;
    assert!(world.file().exists());
    let kept = std::fs::read(world.file()).unwrap();
    world.turn_off().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !(world.service.lock().unwrap().lines.iter()).all(|line| line.is_closed()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the line is still open"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(world.call("GET", "", None).await.0, StatusCode::FORBIDDEN);

    // Also a file that comes back is void under the next permission.
    std::fs::write(world.file(), &kept).unwrap();
    // Until then nobody writes it, whoever takes the last address out of Wallet.
    let connector = WALLET_WALLETCONNECT_CAPSULE_ID;
    let owner =
        runtime_wallet_authority_for_app_token(world.f.data.path(), connector, &world.f.connector);
    gateway_walletconnect::phone::end_with_addresses(&world.f.state, &owner)
        .await
        .unwrap();
    let same = std::fs::read(world.file()).unwrap() == kept;
    assert!(same, "the file was written after Turn Off");
    world.f.allow().await;
    let view = world.look().await;
    assert_eq!(view["stage"], "none");
    assert_eq!(view["news"], json!([]));
    drop(phone);
    world.pair().await;
}

#[tokio::test]
async fn phone_wallet_turn_off_does_not_wait_for_wallet_and_nothing_comes_back() {
    let world = World::new().await;
    world.f.allow().await;
    world.pair().await;
    // In the middle of a yes, with a line.
    world.payment("off", |_| {}).await;
    let (yes, off) = (world.yes_to("off"), world.turn_off());
    let (status, answer) = world.ended_by(Wallet::WaitsWithTheYes, yes, off).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!world.file().exists());
    assert_eq!(world.count(1108), 0);

    // In the middle of a look, which has no line yet.
    world.f.allow().await;
    world.pair().await;
    world.payment("look", |_| {}).await;
    let yes = world.yes_to("look");
    world
        .ended_by(Wallet::WaitsWithTheYes, yes, world.lock())
        .await;
    unlock(world.f.data.path());
    let (look, off) = (world.call("GET", "", None), world.turn_off());
    let (status, answer) = world.ended_by(Wallet::Waits, look, off).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!world.file().exists());
}

#[tokio::test]
async fn phone_wallet_key_does_not_wait_for_wallet_when_home_locks() {
    let world = World::new().await;
    world.f.allow().await;
    world.pair().await;
    let data = world.f.data.path();
    let reason = elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON;
    world.payment("locked", |_| {}).await;
    let yes = world.yes_to("locked");
    let (status, answer) = world
        .ended_by(Wallet::WaitsWithTheYes, yes, world.lock())
        .await;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.record("locked").await["status"], "approved");
    // The same in a look that has no line yet.
    unlock(data);
    let look = world.call("GET", "", None);
    let (status, answer) = world.ended_by(Wallet::Waits, look, world.lock()).await;
    assert_ne!(status, StatusCode::OK, "{answer}");

    // The yes again, before anybody looked: the phone never had this request.
    unlock(data);
    let (status, answer) = world.yes_to("locked").await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["code"], "phone_not_asked");
    assert_eq!(world.told("not_asked").await["request_id"], "locked");
    assert_eq!(world.record("locked").await["rejection_reason"], reason);
    assert_eq!(world.count(1108), 0);
    assert_eq!(world.look().await["stage"], "connected");

    // A sign-out in the middle of the yes, and in a look of the other window.
    let (_, other) = second_session_connector(&world.f).await;
    let signs_out = |token: String, everybody: bool| {
        let (world, session) = (&world, world.session(&token));
        async move {
            crate::auth::revoke_session_grant(world.f.data.path(), &session, now_ts()).unwrap();
            let (state, person) = (&world.f.state, &world.principal);
            if everybody {
                gateway_walletconnect::cancel_principal_sockets(state, person).await
            } else {
                gateway_walletconnect::cancel_session_sockets(state, person, &session).await
            }
            .unwrap();
        }
    };
    world.payment("signed-out", |_| {}).await;
    let yes = world.yes_to("signed-out");
    let end = signs_out(world.f.connector.clone(), false);
    let (status, answer) = world.ended_by(Wallet::WaitsWithTheYes, yes, end).await;
    assert_ne!(status, StatusCode::OK, "{answer}");
    let look = world.call_as(&other, "GET", "", None);
    let end = signs_out(other.clone(), true);
    let (status, answer) = world.ended_by(Wallet::Waits, look, end).await;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert_eq!(world.count(1108), 0);
}

#[tokio::test]
async fn phone_wallet_answer_that_is_written_down_counts_when_home_locks_at_the_next_one() {
    let mut world = World::new().await;
    world.f.allow().await;
    let key = EvmSigningKey::from_slice(&[7; 32]).unwrap();
    let address = evm_test_display_address(&evm_test_address(&key));
    let mut phone = world.pair().await;
    let both = phone.request(
        "wc_sessionUpdate",
        json!({"namespaces": {"eip155": {"accounts": [format!("eip155:20:{ADDRESS}"), format!("eip155:20:{address}")],
            "methods": ["personal_sign", "eth_sendTransaction"], "events": []}}}),
    );
    world.says(&phone, &both);
    let two = |view: &Value| view["accounts"][1]["address"] == address.as_str();
    world.until("the second address", two).await;
    let wish = json!({"address": address, "chain_id": 20});
    let (status, view) = world.call("POST", "/link", Some(wish)).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.posted(1108, 1).await;
    let link = world.question(&phone);
    world.payment("no", |_| {}).await;
    assert_eq!(world.yes_to("no").await.0, StatusCode::OK);
    world.posted(1108, 2).await;
    let no = world.question(&phone)["id"].as_u64().unwrap();

    // Both answers are kept: the one for the window that has not looked yet, and
    // the no, because Home locks while Wallet writes it down.
    let (_, other) = second_session_connector(&world.f).await;
    world.restart().await;
    world.break_the_line();
    let proof = link["params"]["request"]["params"][0].as_str().unwrap();
    let proof = String::from_utf8(hex::decode(&proof[2..]).unwrap()).unwrap();
    let proof = json!(evm_sign_message(&key, &proof));
    world.says(&phone, &phone.answer(link["id"].as_u64().unwrap(), proof));
    let waits = |view: &Value| view["asked"][0]["state"] == "answered";
    world.until_as(&other, "the link waits", waits).await;
    let answer = async {
        world.says(&phone, &phone.error(no, 5000));
        (StatusCode::OK, Value::Null)
    };
    world
        .ended_by(Wallet::WaitsWithTheNo, answer, world.lock())
        .await;

    // Its own window looks: the link is written down, and Home locks at the no.
    unlock(world.f.data.path());
    let look = world.call("GET", "", None);
    world
        .ended_by(Wallet::WaitsWithTheNo, look, world.lock())
        .await;
    unlock(world.f.data.path());
    assert_eq!(world.told("declined").await["request_id"], "no");
    let view = world.look().await;
    let told = |what: &str| news(&view).iter().filter(|one| one["what"] == what).count();
    assert_eq!((told("linked"), told("link_failed")), (1, 0), "{view}");
}

#[tokio::test]
async fn phone_wallet_links_an_address_that_the_phone_proves() {
    let world = World::new().await;
    world.f.allow().await;
    let key = EvmSigningKey::from_slice(&[7; 32]).unwrap();
    let address = evm_test_display_address(&evm_test_address(&key));
    let mut phone = world.pair().await;
    let more = phone.request(
        "wc_sessionUpdate",
        json!({"namespaces": {"eip155": {"accounts": [format!("eip155:20:{address}")],
            "methods": ["personal_sign"], "events": []}}}),
    );
    world.says(&phone, &more);
    world
        .until("the new address", |view| {
            view["accounts"][0]["address"] == address.as_str()
        })
        .await;
    let wish = json!({"address": address, "chain_id": 20});
    for (count, (right, told)) in [(false, "link_failed"), (true, "linked")]
        .into_iter()
        .enumerate()
    {
        let (status, view) = world.call("POST", "/link", Some(wish.clone())).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        assert_eq!(view["asked"][0]["kind"], "link");
        world.posted(1108, count + 1).await;
        let question = world.question(&phone);
        let words = question["params"]["request"]["params"][0].as_str().unwrap();
        let words = String::from_utf8(hex::decode(&words[2..]).unwrap()).unwrap();
        assert!(words.contains(&world.principal), "{words}");
        let signed = if right { words } else { "other".into() };
        let answer = phone.answer(
            question["id"].as_u64().unwrap(),
            json!(evm_sign_message(&key, &signed)),
        );
        world.says(&phone, &answer);
        world.told(told).await;
    }
    let accounts = world.wallet.inner.provider.accounts.lock().await;
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["connector_id"], WALLET_WALLETCONNECT_CAPSULE_ID);
    drop(accounts);

    // The newest wish counts: an answer to the older one is nothing.
    world.call("POST", "/link", Some(wish.clone())).await;
    world.posted(1108, 3).await;
    let older = world.question(&phone)["id"].as_u64().unwrap();
    // Older ones take no place either, however often the person asks again.
    let mut view = Value::Null;
    for _ in 0..17 {
        let (status, next) = world.call("POST", "/link", Some(wish.clone())).await;
        assert_eq!(status, StatusCode::OK, "{next}");
        view = next;
    }
    assert_eq!(view["asked"].as_array().unwrap().len(), 1);
    let late = phone.answer(older, json!("0xabcd"));
    let id = world.says(&phone, &late);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !world.service.lock().unwrap().relay.receipts.contains(&id) {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(world.look().await["asked"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn phone_wallet_writes_a_payment_down_for_the_window_that_started_it() {
    let world = World::new().await;
    world.f.allow().await;
    let phone = world.pair().await;
    world.payment("signed-out", |_| {}).await;
    assert_eq!(world.yes_to("signed-out").await.0, StatusCode::OK);
    world.posted(1108, 1).await;
    let first = world.session(&world.f.connector);
    let (_, other) = second_session_connector(&world.f).await;
    let data = world.f.data.path();
    crate::auth::revoke_session_grant(data, &first, now_ts()).unwrap();
    gateway_walletconnect::cancel_session_sockets(&world.f.state, &world.principal, &first)
        .await
        .unwrap();
    assert_ne!(world.call("GET", "", None).await.0, StatusCode::OK);
    let id = world.question(&phone)["id"].as_u64().unwrap();
    world.says(&phone, &phone.answer(id, json!(PAID)));
    world.wallet.inner.clear_requests().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while world.record("signed-out").await["status"] != "completed" {
        assert!(std::time::Instant::now() < deadline);
        let (status, view) = world.call_as(&other, "GET", "", None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let requests = world.wallet.inner.requests.lock().await;
    let completed = requests
        .iter()
        .find(|request| request.to_string().contains("complete_connector_handoff"))
        .unwrap();
    assert_eq!(completed["request"]["authority"]["session_id"], first);
}

#[tokio::test]
async fn phone_wallet_hands_a_signature_to_the_window_that_asked() {
    let mut world = World::new().await;
    world.f.allow().await;
    let key = EvmSigningKey::from_slice(&[7; 32]).unwrap();
    let address = evm_test_display_address(&evm_test_address(&key));
    let mut phone = world.pair().await;
    let both = phone.request(
        "wc_sessionUpdate",
        json!({"namespaces": {"eip155": {"accounts": [format!("eip155:20:{ADDRESS}"), format!("eip155:20:{address}")],
            "methods": ["personal_sign"], "events": []}}}),
    );
    world.says(&phone, &both);
    let two = |view: &Value| view["accounts"][1]["address"] == address.as_str();
    world.until("the second address", two).await;
    let signature = format!("0x{}", "5a".repeat(65));
    let first = world.f.connector.clone();
    let (_, other) = second_session_connector(&world.f).await;

    world.words("words").await;
    let (status, view) = world.yes_to("words").await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["asked"][0]["kind"], "signature");
    world.posted(1108, 1).await;
    let question = world.question(&phone);
    assert_eq!(question["params"]["request"]["method"], "personal_sign");
    let id = question["id"].as_u64().unwrap();
    world.says(&phone, &phone.answer(id, json!(signature)));
    assert_eq!(world.told("signed").await["request_id"], "words");
    assert_eq!(world.record("words").await["status"], "completed");

    // Home starts again, and another window looks first. The one that asked is
    // still signed in: what the phone signed waits for it.
    world.words("later").await;
    assert_eq!(world.yes_to("later").await.0, StatusCode::OK);
    world.posted(1108, 2).await;
    let words = world.question(&phone)["id"].as_u64().unwrap();
    let wish = json!({"address": address, "chain_id": 20});
    let (status, view) = world.call("POST", "/link", Some(wish)).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.posted(1108, 3).await;
    let link = world.question(&phone);
    world.restart().await;
    world.break_the_line();
    world.says(&phone, &phone.answer(words, json!(signature)));
    let proof = link["params"]["request"]["params"][0].as_str().unwrap();
    let proof = String::from_utf8(hex::decode(&proof[2..]).unwrap()).unwrap();
    let proof = json!(evm_sign_message(&key, &proof));
    world.says(&phone, &phone.answer(link["id"].as_u64().unwrap(), proof));
    world
        .until_as(&other, "both answers wait", |view| {
            let asked = view["asked"].as_array().unwrap();
            asked.len() == 2 && asked.iter().all(|one| one["state"] == "answered")
        })
        .await;
    assert_eq!(world.record("later").await["status"], "approved");
    let both = |view: &Value| {
        told_of(view, "later", "signed") && news(view).iter().any(|one| one["what"] == "linked")
    };
    world.until_as(&first, "both answers count", both).await;
    assert_eq!(world.record("later").await["status"], "completed");

    // The window signs out. Its signature is nothing any more; a no is still a no.
    let mut asked = Vec::new();
    for (count, id) in [(4, "unused"), (5, "no")] {
        world.words(id).await;
        assert_eq!(world.yes_to(id).await.0, StatusCode::OK);
        world.posted(1108, count).await;
        asked.push(world.question(&phone)["id"].as_u64().unwrap());
    }
    let session = world.session(&first);
    crate::auth::revoke_session_grant(world.f.data.path(), &session, now_ts()).unwrap();
    gateway_walletconnect::cancel_session_sockets(&world.f.state, &world.principal, &session)
        .await
        .unwrap();
    world.says(&phone, &phone.answer(asked[0], json!(signature)));
    world.says(&phone, &phone.error(asked[1], 5000));
    let both = |view: &Value| {
        told_of(view, "unused", "signature_unused") && told_of(view, "no", "declined")
    };
    world.until_as(&other, "both are told", both).await;
    assert_eq!(world.record("unused").await["status"], "approved");
    assert_eq!(world.record("no").await["wallet_outcome"], "declined");
}

#[tokio::test]
async fn phone_wallet_forgets_the_window_that_looked_longest_ago() {
    let world = World::new().await;
    world.f.allow().await;
    let phone = world.pair().await;
    let mut windows = vec![world.f.connector.clone()];
    for _ in 0..8 {
        windows.push(second_session_connector(&world.f).await.1);
    }
    let asks = (windows.iter())
        .min_by_key(|token| world.session(token))
        .unwrap()
        .clone();
    // One more than Home remembers. It comes right after the one that asks.
    let last = windows.iter().rfind(|token| **token != asks).unwrap();
    for token in &windows {
        if ![&asks, last].contains(&token) {
            world.look_as(token).await;
        }
    }
    let session = world.session(&asks);
    world
        .payment("words", |request| {
            request["intent"] = json!("browser_personal_sign");
            request["payload"] = json!({"message": "Sign in to the shop"});
            request["session_id"] = json!(session);
        })
        .await;
    let body = json!({"payload_hash": SHOWN});
    let (status, view) = world
        .call_as(&asks, "POST", "/requests/words", Some(body))
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.posted(1108, 1).await;
    world.look_as(last).await;
    let id = world.question(&phone)["id"].as_u64().unwrap();
    let signature = json!(format!("0x{}", "5a".repeat(65)));
    world.says(&phone, &phone.answer(id, signature));
    let signed = |view: &Value| told_of(view, "words", "signed");
    world.until_as(last, "the signature counts", signed).await;
    assert_eq!(world.record("words").await["status"], "completed");
}

#[tokio::test]
async fn phone_wallet_with_a_full_list_refuses_before_a_yes_is_used_up() {
    let world = World::new().await;
    world.f.allow().await;
    let phone = world.pair().await;
    // Wallet takes no answer, so each of them waits.
    *world.wallet.does.lock().unwrap() = Wallet::RefusesTheNo;
    let ids: Vec<_> = (0..32).map(|number| format!("no-{number}")).collect();
    for (place, id) in ids.iter().enumerate() {
        world.payment(id, |_| {}).await;
        let (status, view) = world.yes_to(id).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        world.posted(1108, place + 1).await;
        let question = world.question(&phone)["id"].as_u64().unwrap();
        world.says(&phone, &phone.error(question, 5000));
        let answered = |view: &Value| view["asked"][place]["state"] == "answered";
        world.until("the answer waits", answered).await;
    }
    world.payment("more", |_| {}).await;
    let (status, refused) = world.yes_to("more").await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "phone_too_many_open");
    assert_eq!(world.record("more").await["status"], "pending");
    assert_eq!(world.look().await["asked"].as_array().unwrap().len(), 32);

    // Wallet works again: no answer was lost, and the way is free.
    *world.wallet.does.lock().unwrap() = Wallet::Works;
    let free = |view: &Value| view["asked"] == json!([]);
    world.until("all are written down", free).await;
    for id in &ids {
        assert_eq!(world.record(id).await["wallet_outcome"], "declined", "{id}");
    }
    assert_eq!(world.yes_to("more").await.0, StatusCode::OK);
    world.posted(1108, 33).await;
}

#[tokio::test]
async fn phone_wallet_does_what_it_can_while_no_line_is_free() {
    let world = World::new().await;
    world.f.allow().await;
    let state = &world.f.state;
    let both = (world.f.ready().await, world.f.ready().await);
    let (status, refused) = world.call("POST", "", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "phone_no_line_free");
    // No code that nobody has seen stays behind.
    assert_eq!(world.look().await["stage"], "none");
    assert!(!world.file().exists());
    let free = || gateway_walletconnect::cancel_principal_sockets(state, &world.principal);
    free().await.unwrap();
    drop(both);

    world.pair().await;
    free().await.unwrap();
    let _both = (world.f.ready().await, world.f.ready().await);
    let view = world.look().await;
    assert_eq!(view["stage"], "connected");
    assert_eq!(view["line"], "closed");
    // The end counts at once. The phone hears it with the next line.
    let (status, view) = world.call("DELETE", "", None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["stage"], "none");
    assert_eq!(world.count(1112), 0);
    free().await.unwrap();
    world.look().await;
    world.posted(1112, 1).await;
}

#[tokio::test]
async fn phone_wallet_ends_when_its_last_address_leaves_wallet() {
    let world = World::new().await;
    world.f.allow().await;
    world.pair().await;
    let id = |chain: u64| format!("wallet:eip155:{chain}:{ADDRESS}");
    for chain in [20, 8453] {
        let account = json!({"account_id": id(chain), "principal_id": world.principal,
            "chain_namespace": format!("eip155:{chain}"), "address": ADDRESS, "proof_type": "siwe",
            "connector_id": WALLET_WALLETCONNECT_CAPSULE_ID});
        let accounts = &world.wallet.inner.provider.accounts;
        accounts.lock().await.push(account);
    }
    let owner = runtime_wallet_authority_for_app_token(
        world.f.data.path(),
        WALLET_WALLETCONNECT_CAPSULE_ID,
        &world.f.connector,
    );
    let remove = |chain| {
        let account_id = id(chain);
        let operation =
            elastos_wallet_contract::WalletProviderOperationV2::RevokeAccount { account_id };
        runtime_wallet_data(&world.f.state, &owner, operation)
    };
    remove(20).await.unwrap();
    assert_eq!(world.look().await["stage"], "connected");
    remove(8453).await.unwrap();
    let view = world.look().await;
    assert_eq!(view["stage"], "none");
    assert_eq!(news(&view).last().unwrap()["what"], "disconnected");
    world.posted(1112, 1).await;

    // A new code is a newer wish.
    world.call("POST", "", None).await;
    remove(8453).await.unwrap();
    assert_eq!(world.look().await["stage"], "code");
}

#[path = "phone_screen.rs"]
mod phone_screen;

#[path = "phone_signin.rs"]
mod phone_signin;
