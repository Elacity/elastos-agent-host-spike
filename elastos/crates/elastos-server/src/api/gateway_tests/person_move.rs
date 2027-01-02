//! A person moves between two Homes. Both are real gateways with their own
//! folder, keys and accounts. The link between them runs the same admission as
//! a connection from another computer, and it can break.
use super::*;
use crate::person_move::{self, arriving, leaving, Person};
use elastos_runtime::provider::{ProviderCarrierInvoker, ProviderCarrierRoute, ProviderInvocation};
use std::path::Path as FsPath;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Weak;

const MOVE: &str = "/api/apps/system/move";

struct Side {
    dir: tempfile::TempDir,
    did: String,
    app: axum::Router,
    registry: Arc<ProviderRegistry>,
    wallet: Arc<RecordingWalletProvider>,
}

/// One direction of the connection. It gives as many answers as it has left.
struct Link {
    from: String,
    to: (String, std::path::PathBuf, Weak<ProviderRegistry>),
    answers: Arc<AtomicUsize>,
}

const WHOLE: usize = usize::MAX / 2;

#[async_trait::async_trait]
impl ProviderCarrierInvoker for Link {
    async fn invoke_carrier_provider(
        &self,
        route: &ProviderCarrierRoute,
        invocation: &ProviderInvocation,
        request: Value,
    ) -> Result<Value, ProviderError> {
        let ProviderCarrierRoute::PeerDid { peer_did, .. } = route else {
            panic!("a Home is asked by its name");
        };
        let (did, data_dir, registry) = &self.to;
        let left = self
            .answers
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            });
        let Some(registry) = registry
            .upgrade()
            .filter(|_| left.is_ok() && peer_did == did)
        else {
            return Err(ProviderError::Unavailable("the connection broke".into()));
        };
        let message = json!({
            "source": invocation.source, "target": invocation.target,
            "operation": invocation.op, "transfer": "json", "request": request,
        });
        let answer = crate::carrier::carrier_provider_invoke_registry(
            &registry,
            &message,
            &crate::carrier::CarrierTransportObservation::of_home_for_test(&self.from),
            crate::carrier::CarrierProviderCaller::Peer {
                data_dir,
                network: None,
            },
            None,
        )
        .await
        .unwrap();
        if answer["ok"] != true {
            return Err(ProviderError::Provider(answer["code"].to_string()));
        }
        Ok(answer["result"].clone())
    }
}

impl Side {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (state, wallet) = wallet_chain_test_state_with_observer(dir.path()).await;
        let registry = state.provider_registry.clone().unwrap();
        crate::auth::archive_custody::unlock_fixture(dir.path());
        person_move::wire_up(dir.path(), &registry).await.unwrap();
        Self {
            did: elastos_identity::load_or_create_did(dir.path()).unwrap().1,
            app: gateway_router(state),
            registry,
            wallet,
            dir,
        }
    }

    fn path(&self) -> &FsPath {
        self.dir.path()
    }

    async fn link_to(&self, other: &Side) -> Arc<AtomicUsize> {
        let answers = Arc::new(AtomicUsize::new(WHOLE));
        self.registry
            .set_carrier_invoker(Arc::new(Link {
                from: self.did.clone(),
                to: (
                    other.did.clone(),
                    other.path().to_path_buf(),
                    Arc::downgrade(&other.registry),
                ),
                answers: answers.clone(),
            }))
            .await;
        answers
    }

    /// As System asks, in its frame.
    async fn ask(&self, method: &str, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.ask_from("null", method, path, token, body).await
    }

    async fn ask_from(
        &self,
        origin: &'static str,
        method: &str,
        path: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = self
            .app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", origin)
                    .method(method)
                    .uri(path)
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(if method == "GET" {
                        String::new()
                    } else {
                        body.to_string()
                    }))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn step(&self, step: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.ask("POST", &format!("{MOVE}/{step}"), token, body)
            .await
    }

    fn approval(&self, token: &str, operation: &str, intent: &Value) -> String {
        step_up_token_for_app_context(self.path(), SYSTEM_CAPSULE_ID, token, operation, intent)
    }

    async fn wallet_was_asked(&self, what: &str) -> bool {
        let asked = self.wallet.requests.lock().await;
        asked
            .iter()
            .any(|request| request.to_string().contains(what))
    }

    fn person(&self, authority: &TestPasskeyAuthority) -> Person {
        Person::of(
            &crate::auth::load_principal_for_proof_binding(
                self.path(),
                &authority.proof_binding_id,
            )
            .unwrap(),
        )
    }

    /// Asks as the page does, until the answer is `done`.
    async fn until(&self, token: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        let asked = async {
            loop {
                let (status, view) = self.ask("GET", MOVE, token, Value::Null).await;
                assert_eq!(status, StatusCode::OK, "{view}");
                if done(&view) {
                    return view;
                }
                last = view;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        match tokio::time::timeout(std::time::Duration::from_secs(60), asked).await {
            Ok(view) => view,
            Err(_) => panic!("{what}: {last:#}"),
        }
    }

    async fn ready(&self, authority: &TestPasskeyAuthority) -> String {
        let intent = json!({"principal_id": self.person(authority).id});
        let approval = self.approval(&authority.system_token, "person.move.ready", &intent);
        let body = json!({"step_up_token": approval});
        let (status, view) = self.step("ready", &authority.system_token, body).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        let view = self
            .until(&authority.system_token, "ready", |view| {
                view["leaving"]["stage"] == "ready" && view["now"].is_null()
            })
            .await;
        view["leaving"]["code"].as_str().unwrap().to_string()
    }

    async fn finish(&self, authority: &TestPasskeyAuthority) -> (StatusCode, Value) {
        let person = self.person(authority);
        let intent = json!({
            "principal_id": person.id, "localhost_root": person.root,
            "label": "Move to another Home", "download_password": null,
        });
        let operation = "auth.full-recovery-bundle.export";
        let approval = self.approval(&authority.system_token, operation, &intent);
        let body = json!({"step_up_token": approval});
        self.step("finish", &authority.system_token, body).await
    }

    fn write(&self, person: &Person, path: &str, bytes: &[u8]) {
        let uri = format!("{}/{path}", person.root);
        let file = self.file(person, path);
        crate::auth::create_owner_only_dir_all(self.path(), file.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            self.path(),
            &person.id,
            &person.root,
            &uri,
            &file,
            bytes,
        )
        .unwrap();
    }

    fn read(&self, person: &Person, path: &str) -> Vec<u8> {
        let uri = format!("{}/{path}", person.root);
        let file = self.file(person, path);
        crate::auth::read_principal_root_object(self.path(), &person.id, &person.root, &uri, &file)
            .unwrap()
    }

    fn file(&self, person: &Person, path: &str) -> std::path::PathBuf {
        person.folder(self.path()).unwrap().join(path)
    }

    fn profile(
        &self,
        person: &Person,
    ) -> crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument {
        crate::collaboration_profile_authority::load_profile_authority(
            self.path(),
            &person.id,
            &person.root,
        )
        .unwrap()
        .expect("a Profile")
    }

    fn contacts(
        &self,
        person: &Person,
    ) -> crate::collaboration_contact_store::CollaborationContactStore {
        let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
        crate::collaboration_contact_store::CollaborationContactStore::new(
            self.path(),
            &person.id,
            &person.root,
            super::home_system::configured_discovery_network_profile_for_test(
                &trusted_key,
                super::remote_model::NETWORK,
            ),
            &self.profile(person),
            &self.did,
        )
        .unwrap()
    }

    /// The people this person can write to, by their Profiles.
    fn known_people(&self, person: &Person) -> Vec<String> {
        let contacts = self.contacts(person).snapshot().unwrap();
        let contacts = contacts.contacts().iter();
        contacts
            .map(|one| one.remote_profile_did().to_string())
            .collect()
    }

    /// A question as the sealed Assistant sends it. No model is there.
    async fn asks_a_model(
        &self,
        authority: &TestPasskeyAuthority,
    ) -> Result<Value, elastos_compute::providers::screen::words::Refused> {
        let context = HomeLaunchTokenContext::for_test(
            authority.principal_id.clone(),
            authority.session_id.clone(),
            Some(authority.proof_binding_id.clone()),
            authority.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        let asked =
            json!({"request": "a", "model": "m", "messages": [{"who": "person", "text": "?"}]});
        let state = test_state(self.path());
        super::super::gateway_assistant_service::answer(&state, &context, "begin", asked).await
    }

    async fn name_themselves(
        &self,
        authority: &TestPasskeyAuthority,
        name: &str,
    ) -> (StatusCode, Value) {
        let body = json!({"display_name": name});
        self.ask(
            "POST",
            "/api/apps/people/profile",
            &authority.people_token,
            body,
        )
        .await
    }
}

/// Somebody who has been on `old` for a while: a Profile, a contact, a Wallet
/// address, files and app data. `new` is empty but for its own owner.
struct Homes {
    old: Side,
    new: Side,
    link: Arc<AtomicUsize>,
    leaves: TestPasskeyAuthority,
    comes: TestPasskeyAuthority,
    person: Person,
}

const LETTER: &str = "Documents/letter.md";
const SAVED: &str = ".AppData/notes/saved.json";
const DISK: &str = "BrowserProfiles/default/profile.ext4";

fn disk() -> Vec<u8> {
    let bytes = 2 * elastos_person_parcel::PIECE_BYTES + 7;
    (0..bytes).map(|at| (at / 7 + at / 5000) as u8).collect()
}

async fn homes(role: crate::auth::RuntimePrincipalRole) -> Homes {
    let (old, new) = (Side::new().await, Side::new().await);
    if role == crate::auth::RuntimePrincipalRole::Guest {
        passkey_authority_with_name(old.path(), Some("owner of the old Home"));
    }
    let leaves = passkey_authority_with_name_role(old.path(), Some("alma"), role);
    // The test passkeys give the account its name, so each Home has its own.
    let account = |name, role, passkey| {
        passkey_authority_with_name_role_credential(new.path(), Some(name), role, passkey)
    };
    account("owner of the new Home", admin(), "owner-of-the-new-home");
    let guest = crate::auth::RuntimePrincipalRole::Guest;
    let comes = account("alma, new here", guest, "passkey-of-the-new-home");
    let (status, answer) = old.name_themselves(&leaves, "Alma").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let wallet = app_token_for_authority(old.path(), WALLET_CAPSULE_ID, &leaves);
    let address = json!({"chain_namespace": "eip155:20", "label": "Mine", "create_new": true});
    let (status, answer) = old
        .ask("POST", "/api/apps/wallet/wallet/managed", &wallet, address)
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let person = old.person(&leaves);
    old.write(&person, LETTER, b"Dear Maya");
    old.write(&person, SAVED, b"{\"page\":3}");
    old.wallet.provider.approvals.lock().await.push(json!({
        "request_id": "request:dinner", "principal_id": person.id, "status": "completed",
        "reason": "Dinner with Sam",
    }));
    let friend = tempfile::tempdir().unwrap();
    let key = |home| elastos_identity::load_or_create_did(home).unwrap();
    let (friends_key, friends_home) = key(friend.path());
    super::remote_model::accept_seed_contact(
        &old.contacts(&person),
        &key(old.path()).0,
        &old.profile(&person),
        &friends_key,
        &friends_home,
    );
    let disk_file = old.file(&person, DISK);
    std::fs::create_dir_all(disk_file.parent().unwrap()).unwrap();
    std::fs::write(&disk_file, disk()).unwrap();
    let link = new.link_to(&old).await;
    Homes {
        old,
        new,
        link,
        leaves,
        comes,
        person,
    }
}

impl Homes {
    fn turn_on(&self) {
        person_move::turn_on_for_test(self.old.path());
        person_move::turn_on_for_test(self.new.path());
    }

    async fn bring(&self, code: &str) {
        let body = json!({ "code": code });
        let (status, view) = self.new.step("bring", &self.comes.system_token, body).await;
        assert_eq!(status, StatusCode::OK, "{view}");
    }

    /// The new Home has everything that the old one gives before the last step.
    async fn first_copy(&self) {
        let code = self.old.ready(&self.leaves).await;
        self.bring(&code).await;
        self.new
            .until(&self.comes.system_token, "the first copy", |view| {
                let arriving = &view["arriving"];
                arriving["all"].is_u64() && arriving["here"] == arriving["all"]
            })
            .await;
    }

    async fn last_copy(&self) {
        let (status, view) = self.old.finish(&self.leaves).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        self.old
            .until(&self.leaves.system_token, "finished", |view| {
                view["leaving"]["stage"] != "ready" && view["now"].is_null()
            })
            .await;
        self.new
            .until(&self.comes.system_token, "the last copy", |view| {
                view["arriving"]["stage"] == "complete"
            })
            .await;
    }

    /// The person opens their things. What is given back is their session there.
    async fn open(&self) -> String {
        let (status, answer) = self
            .new
            .step("open", &self.comes.system_token, json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["status"], "reassigned", "{answer}");
        assert_eq!(answer["wallet_restore"]["status"], "complete", "{answer}");
        assert_eq!(answer["people_identity_restore"]["status"], "restored");
        answer["system_token"].as_str().unwrap().to_string()
    }

    async fn move_everything(&self) -> String {
        self.turn_on();
        self.first_copy().await;
        self.last_copy().await;
        let there = self.open().await;
        self.old
            .until(&self.leaves.system_token, "arrived", |view| {
                view["leaving"]["stage"] == "arrived"
            })
            .await;
        there
    }

    async fn clear(&self, changed: Value) -> (StatusCode, Value) {
        let leaving = leaving::of(self.old.path(), &self.person.id)
            .unwrap()
            .unwrap();
        let intent = json!({"move": leaving.parcel, "changed": changed});
        let token = &self.leaves.system_token;
        let approval = self.old.approval(token, "person.move.clear", &intent);
        let body = json!({"step_up_token": approval, "changed": changed});
        self.old.step("clear", token, body).await
    }
}

fn admin() -> crate::auth::RuntimePrincipalRole {
    crate::auth::RuntimePrincipalRole::Admin
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_takes_everything_to_another_home_and_nothing_is_left_behind() {
    let homes = homes(crate::auth::RuntimePrincipalRole::Guest).await;
    let Homes { old, new, .. } = &homes;
    let (here, there) = (&homes.leaves.system_token, &homes.comes.system_token);
    let person = &homes.person;
    homes.turn_on();

    // Step 1 and 2, with a connection that breaks after a few answers.
    homes.link.store(3, Ordering::SeqCst);
    let code = old.ready(&homes.leaves).await;
    homes.bring(&code).await;
    let broken = new
        .until(there, "the break", |view| {
            !view["arriving"]["problem"].is_null()
        })
        .await;
    let problem = broken["arriving"]["problem"].as_str().unwrap();
    assert!(problem.contains("does not answer"), "{problem}");
    homes.link.store(WHOLE, Ordering::SeqCst);
    let copied = new
        .until(there, "the first copy", |view| {
            let arriving = &view["arriving"];
            arriving["all"].is_u64() && arriving["here"] == arriving["all"]
        })
        .await;
    assert_eq!(copied["arriving"]["stage"], "copying");
    assert_eq!(copied["arriving"]["last"], false);

    // The person goes on writing at the old Home before the last step.
    old.write(person, LETTER, b"Dear Maya, it works");
    old.write(person, "Documents/second.md", b"another");
    // Somebody whom they do not want to hear from.
    let (_, unwanted) = elastos_identity::derive_did(&[0x77; 32]);
    let blocked = old
        .contacts(person)
        .block_person(&unwanted, "Noise", None, 7);
    blocked.unwrap();
    homes.last_copy().await;

    // From the last step on, the old Home takes nothing more for them.
    let (status, refused) = old.name_themselves(&homes.leaves, "Alma there").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refused["code"], "moved_away");
    let receives = || {
        crate::auth::ensure_person_still_receives(
            old.path(),
            &person.id,
            &homes.leaves.proof_binding_id,
        )
    };
    assert!(receives().is_err());

    let profile = old.profile(person);
    let friends = old.known_people(person);
    assert_eq!(friends.len(), 1);
    let mine = homes.open().await;
    assert_eq!(new.read(person, LETTER), b"Dear Maya, it works");
    assert_eq!(new.read(person, "Documents/second.md"), b"another");
    assert_eq!(new.read(person, SAVED), b"{\"page\":3}");
    assert_eq!(std::fs::read(new.file(person, DISK)).unwrap(), disk());
    // The same Profile, one version further, reaches them at the new Home only.
    let profile_there = new.profile(person);
    assert_eq!(
        profile_there.document().profile_did,
        profile.document().profile_did
    );
    assert_eq!(
        profile_there.document().revision,
        profile.document().revision + 1
    );
    assert_eq!(profile_there.sole_endpoint_did().unwrap(), new.did);
    assert_eq!(new.known_people(person), friends);
    let there = new.contacts(person);
    assert!(
        there.read_only_snapshot().unwrap().is_blocked(&unwanted),
        "the move let somebody in again"
    );
    // What the old Home and its Wallet noted came too, and only they can read it.
    let leaving = leaving::of(old.path(), &person.id).unwrap().unwrap();
    let history = |name: &str| -> Value {
        let folder = format!(".AppData/ElastOS/History/{}", leaving.parcel.as_str());
        serde_json::from_slice(&new.read(person, &format!("{folder}/{name}"))).unwrap()
    };
    let record = history("home-record.json");
    assert_eq!(record["home"], old.did.as_str());
    assert!(!record["rows"].as_array().unwrap().is_empty());
    assert_eq!(history("payments.json")[0]["reason"], "Dinner with Sam");
    let keys = new
        .path()
        .join("ElastOS/System/Moves/arriving")
        .join(leaving.parcel.as_str());
    assert!(!keys.join("keys.json").exists() && !keys.join("record").exists());

    // The old Home has the receipt, and clears only with a passkey.
    old.until(here, "arrived", |view| {
        view["leaving"]["stage"] == "arrived"
    })
    .await;
    let (status, _) = old.step("clear", here, json!({"changed": []})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(old.file(person, LETTER).exists());
    let (status, cleared) = homes.clear(json!([])).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["whole"], true, "{cleared:#}");
    assert_eq!(cleared["home_stays_yours"], false);
    assert!(!person.folder(old.path()).unwrap().exists());
    let state = crate::auth::load_auth_state(old.path()).unwrap();
    assert!(state
        .principals
        .iter()
        .all(|one| one.principal_id != person.id));
    assert!(state
        .sessions
        .iter()
        .all(|one| one.grant.principal_id != person.id));
    assert!(state
        .principal_root_protections
        .iter()
        .all(|one| one.principal_id != person.id));
    assert!(old.wallet_was_asked("revoke_account").await);
    assert!(new.wallet_was_asked("import_managed_recovery_set").await);

    // The new Home hears of it, and the person has everything there.
    let over = new
        .until(&mine, "the end", |view| view["arriving"]["stage"] == "over")
        .await;
    assert_eq!(over["arriving"]["cleared"]["from"], old.did.as_str());
    assert_eq!(new.read(person, LETTER), b"Dear Maya, it works");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_switch_there_is_no_move_and_no_answer() {
    let homes = homes(admin()).await;
    let token = &homes.leaves.system_token;
    let (_, view) = homes.old.ask("GET", MOVE, token, Value::Null).await;
    assert_eq!(view, json!({"on": false}));
    for step in [
        "ready", "finish", "stay", "clear", "bring", "open", "forget",
    ] {
        let (status, _) = homes.old.step(step, token, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{step}");
    }
    // A code from before the owner turned it off is worth nothing.
    homes.turn_on();
    let code = homes.old.ready(&homes.leaves).await;
    crate::config_file::update(homes.old.path(), |config| {
        config.remove(person_move::SWITCH);
        Ok(())
    })
    .unwrap();
    let person = homes.new.person(&homes.comes);
    let arriving = arriving::bring(homes.new.path(), &person, &code).unwrap();
    let asked = arriving::step(homes.new.path(), &homes.new.registry, &arriving.parcel).await;
    assert!(asked.is_err());
    let leaving = leaving::view(homes.old.path(), &homes.person.id).unwrap();
    assert!(leaving["asked_at"].is_null(), "{leaving}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_serves_the_first_home_that_has_it_and_no_other() {
    let homes = homes(admin()).await;
    homes.turn_on();
    let code = homes.old.ready(&homes.leaves).await;
    let other = Side::new().await;
    person_move::turn_on_for_test(other.path());
    other.link_to(&homes.old).await;
    let somebody = passkey_authority_with_name(other.path(), Some("somebody"));
    let somebody = other.person(&somebody);

    // One wrong secret in a code that is whole otherwise.
    let real = elastos_person_parcel::MoveCode::parse(&code).unwrap();
    let guessed = elastos_person_parcel::MoveCode {
        secret: elastos_person_parcel::Secret::fresh(),
        ..real.clone()
    };
    let wrong = arriving::bring(other.path(), &somebody, &guessed.to_text().unwrap()).unwrap();
    let asked = arriving::step(other.path(), &other.registry, &wrong.parcel).await;
    assert!(asked
        .unwrap_err()
        .to_string()
        .contains("does not know this move code"));
    let view = leaving::view(homes.old.path(), &homes.person.id).unwrap();
    assert!(
        view["asked_at"].is_null(),
        "a guess keeps the real one out: {view}"
    );
    arriving::forget(other.path(), &somebody.id).unwrap();

    homes.bring(&code).await;
    homes
        .new
        .until(&homes.comes.system_token, "the first answer", |view| {
            view["arriving"]["all"].is_u64()
        })
        .await;
    // The whole code in other hands comes too late.
    let late = arriving::bring(other.path(), &somebody, &code).unwrap();
    let asked = arriving::step(other.path(), &other.registry, &late.parcel).await;
    assert!(asked
        .unwrap_err()
        .to_string()
        .contains("does not know this move code"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_who_stays_is_open_again_and_the_code_is_over() {
    let homes = homes(admin()).await;
    homes.turn_on();
    let token = &homes.leaves.system_token;
    // Nobody can finish before the new Home asked.
    homes.old.ready(&homes.leaves).await;
    let (status, refused) = homes.old.finish(&homes.leaves).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let (status, _) = homes.old.name_themselves(&homes.leaves, "Alma still").await;
    assert_eq!(status, StatusCode::OK);

    homes.first_copy().await;
    homes.link.store(0, Ordering::SeqCst);
    let (status, view) = homes.old.finish(&homes.leaves).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    homes
        .old
        .until(token, "finished", |view| {
            view["leaving"]["stage"] == "finished" && view["now"].is_null()
        })
        .await;
    assert!(person_move::closed(homes.old.path(), &homes.person.id));
    // The sealed Assistant asks past the routes, and meets the same rule.
    let asks = || homes.old.asks_a_model(&homes.leaves);
    let refused = asks().await.unwrap_err();
    assert_eq!(refused.said, person_move::CLOSED);
    let (status, view) = homes.old.step("stay", token, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert!(view["leaving"].is_null());
    assert!(!person_move::closed(homes.old.path(), &homes.person.id));
    assert_ne!(asks().await.unwrap_err().said, person_move::CLOSED);
    let (status, _) = homes.old.name_themselves(&homes.leaves, "Alma again").await;
    assert_eq!(status, StatusCode::OK);
    homes.link.store(WHOLE, Ordering::SeqCst);
    let late = homes
        .new
        .until(&homes.comes.system_token, "the end of the code", |view| {
            let problem = view["arriving"]["problem"].as_str().unwrap_or_default();
            problem.contains("does not know this move code")
        })
        .await;
    assert_eq!(late["arriving"]["stage"], "copying");
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_keys_left_staying_needs_a_second_word() {
    let homes = homes(admin()).await;
    homes.turn_on();
    homes.first_copy().await;
    homes.last_copy().await;
    let token = &homes.leaves.system_token;
    let (status, refused) = homes.old.step("stay", token, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], leaving::KEYS_ARE_THERE);
    assert!(person_move::closed(homes.old.path(), &homes.person.id));
    let (status, view) = homes.old.step("stay", token, json!({"anyway": true})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert!(!person_move::closed(homes.old.path(), &homes.person.id));
    assert_eq!(homes.old.read(&homes.person, LETTER), b"Dear Maya");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_last_step_leaves_the_person_open() {
    let homes = homes(admin()).await;
    homes.turn_on();
    homes.first_copy().await;
    // No passkey: the keys do not leave.
    let token = &homes.leaves.system_token;
    let (status, _) = homes
        .old
        .step("finish", token, json!({"step_up_token": "made up"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!person_move::closed(homes.old.path(), &homes.person.id));
    let view = leaving::view(homes.old.path(), &homes.person.id).unwrap();
    assert_eq!(view["stage"], "ready");
    let (status, _) = homes.old.name_themselves(&homes.leaves, "Alma still").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_only_the_old_home_has_stops_the_clearing() {
    let homes = homes(admin()).await;
    homes.move_everything().await;
    let (old, person) = (&homes.old, &homes.person);
    // Home's own pages may note things. A file of the person may not be lost.
    std::fs::create_dir_all(old.file(person, ".AppData/ElastOS/Home")).unwrap();
    std::fs::write(
        old.file(person, ".AppData/ElastOS/Home/browser-state.json"),
        "{}",
    )
    .unwrap();
    std::fs::write(
        old.file(person, "Documents/late.md"),
        "written by a program",
    )
    .unwrap();
    let (status, refused) = homes.clear(json!([])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "changed");
    assert_eq!(refused["changed"], json!(["Documents/late.md"]));
    assert!(old.file(person, "Documents/late.md").exists());
    assert!(old.file(person, LETTER).exists());

    // The person saw the name and says so. This owner's Home stays theirs.
    let (status, cleared) = homes.clear(json!(["Documents/late.md"])).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["home_stays_yours"], true);
    assert_eq!(cleared["whole"], true, "{cleared:#}");
    let after = old.person(&homes.leaves);
    assert_ne!(after.id, person.id);
    let record =
        crate::auth::load_principal_for_proof_binding(old.path(), &homes.leaves.proof_binding_id)
            .unwrap();
    assert!(crate::auth::is_admin(&record));
    assert!(!after.folder(old.path()).unwrap().exists());
}

/// Home stopped in the middle of the clearing. Nobody can sign in for the person
/// any more, so the next question of the new Home ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_clearing_that_was_stopped_ends_without_the_person() {
    let homes = homes(crate::auth::RuntimePrincipalRole::Guest).await;
    let mine = homes.move_everything().await;
    let (old, new, person) = (&homes.old, &homes.new, &homes.person);
    let leaving = leaving::may_clear(old.path(), &person.id).unwrap();
    leaving::clear_on(old.path(), &leaving, leaving::Stage::Clearing).unwrap();
    leaving::remove_things(old.path(), &leaving).unwrap();
    assert!(leaving::end_clear(old.path(), &leaving.parcel).is_err());
    leaving::clear_on(old.path(), &leaving, leaving::Stage::Unattended).unwrap();

    let over = new
        .until(&mine, "the end", |view| view["arriving"]["stage"] == "over")
        .await;
    assert_eq!(over["arriving"]["cleared"]["from"], old.did.as_str());
    let state = crate::auth::load_auth_state(old.path()).unwrap();
    assert!(state
        .principals
        .iter()
        .all(|one| one.principal_id != person.id));
    // Asked again, it gives the same note and removes nothing more.
    let note = leaving::end_clear(old.path(), &leaving.parcel).unwrap();
    assert!(note.left.iter().all(person_move::traces::is_known));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_with_agents_is_not_cleared() {
    let homes = homes(admin()).await;
    homes.move_everything().await;
    let records = homes
        .old
        .path()
        .join("ElastOS/System/Auth/agent-records.json");
    std::fs::write(&records, "this file cannot be read").unwrap();
    let (status, refused) = homes.clear(json!([])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["error"].as_str().unwrap().contains("agents"),
        "{refused}"
    );
    assert!(homes.old.file(&homes.person, LETTER).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_goes_there_and_back_and_loses_nothing() {
    let mut homes = homes(admin()).await;
    let there = homes.move_everything().await;
    let (old, new) = (&homes.old, &homes.new);
    let person = homes.person.clone();
    new.write(&person, LETTER, b"written at the other Home");

    // Back to the Home that was never cleared, with the passkey it still knows.
    old.link_to(new).await;
    let intent = json!({"principal_id": person.id});
    let approval = new.approval(&there, "person.move.ready", &intent);
    let (status, view) = new
        .step("ready", &there, json!({"step_up_token": approval}))
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let view = new
        .until(&there, "ready to go back", |view| {
            view["leaving"]["stage"] == "ready" && view["now"].is_null()
        })
        .await;
    let code = view["leaving"]["code"].as_str().unwrap();
    let here = homes.leaves.system_token.clone();
    let (status, view) = old.step("bring", &here, json!({"code": code})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    old.until(&here, "the first copy back", |view| {
        let arriving = &view["arriving"];
        arriving["all"].is_u64() && arriving["here"] == arriving["all"]
    })
    .await;
    let intent = json!({
        "principal_id": person.id, "localhost_root": person.root,
        "label": "Move to another Home", "download_password": null,
    });
    let approval = new.approval(&there, "auth.full-recovery-bundle.export", &intent);
    let (status, view) = new
        .step("finish", &there, json!({"step_up_token": approval}))
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    old.until(&here, "everything back", |view| {
        view["arriving"]["stage"] == "complete"
    })
    .await;
    let (status, answer) = old.step("open", &here, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["people_identity_restore"]["status"], "restored",
        "{answer}"
    );

    assert_eq!(old.read(&person, LETTER), b"written at the other Home");
    assert!(!person_move::closed(old.path(), &person.id));
    assert!(leaving::of(old.path(), &person.id).unwrap().is_none());
    assert_eq!(old.profile(&person).sole_endpoint_did().unwrap(), old.did);
    // What lay here from before was set aside, whole.
    let (_, view) = old.ask("GET", MOVE, &here, Value::Null).await;
    assert_eq!(view["arriving"]["before"], true, "{view}");
    let arriving = arriving::of(old.path(), &person.id).unwrap().unwrap();
    let before = old
        .path()
        .join("ElastOS/System/Moves/arriving")
        .join(arriving.parcel.as_str())
        .join("before/folder");
    assert_eq!(std::fs::read(before.join(DISK)).unwrap(), disk());
    homes.person = person;
}

/// Home says what is true about apps: what was saved in them comes, and the
/// owner of the new Home, where this person is a guest, installs each one again.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_is_named_as_one_to_install_again_and_its_data_comes() {
    let homes = homes(admin()).await;
    let (old, person) = (&homes.old, &homes.person);
    let cid = "bafybeifllkuxa5geksqggicx44ccedm2mz4px53tucsya36atoaxhmdtbe";
    let ledger = json!({
        "schema": "elastos.apps.installed-ledger/v1",
        "apps": [{
            "publisher_did": old.did, "app_name": "sketches", "active_cid": cid,
            "active_version": "1.2.0", "approved_asks": [], "previous_cid": null,
            "pending_update": null, "updated_at": 1,
        }],
    });
    let auth = old.path().join("ElastOS/System/Auth");
    std::fs::write(auth.join("installed-apps.json"), ledger.to_string()).unwrap();
    let slot = crate::bundle_admission::bundle_slot(old.path(), &cid.parse().unwrap());
    std::fs::create_dir_all(&slot).unwrap();
    std::fs::write(slot.join("capsule.json"), b"{}").unwrap();
    let data = crate::app_data::AppData::new(&old.did, "sketches");
    let drawing = format!(".AppData/{}/drawing", data.folder());
    old.write(person, &drawing, b"a boat");

    let there = homes.move_everything().await;
    let (_, here) = old
        .ask("GET", MOVE, &homes.leaves.system_token, Value::Null)
        .await;
    let (_, arrived) = homes.new.ask("GET", MOVE, &there, Value::Null).await;
    for view in [&here["leaving"], &arrived["arriving"]] {
        assert_eq!(view["apps"][0]["name"], "sketches", "{view:#}");
        let stays = view["stays"].as_array().unwrap();
        let app = stays
            .iter()
            .find(|one| one["what"].as_str().unwrap().contains("sketches"))
            .unwrap_or_else(|| panic!("the app is not named: {view:#}"));
        let why = app["why"].as_str().unwrap();
        let who = "The owner of your new Home installs them again, and is asked what they may do.";
        assert!(why.starts_with(who), "{why}");
        assert!(why.contains("What you saved in them travels"), "{why}");
    }
    let binding = &homes.comes.proof_binding_id;
    let moved = crate::auth::load_principal_for_proof_binding(homes.new.path(), binding).unwrap();
    assert_eq!(moved.principal_id, person.id);
    assert!(
        !crate::auth::is_admin(&moved),
        "a guest there installs nothing"
    );
    let installed = crate::app_install::list_installed_apps(homes.new.path()).unwrap();
    assert!(installed.is_empty());
    assert_eq!(homes.new.read(person, &drawing), b"a boat");
}

/// An old Home that lies names an account of the new Home, with keys of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_cannot_take_over_an_account_that_is_there() {
    let homes = homes(admin()).await;
    homes.turn_on();
    // At the new Home somebody has the same account name, with their own key.
    let there = passkey_authority_with_name(homes.new.path(), Some("somebody else"));
    assert_eq!(
        there.principal_id, homes.person.id,
        "the test names one account twice"
    );
    let (status, _) = homes.new.name_themselves(&there, "Somebody else").await;
    assert_eq!(status, StatusCode::OK);
    homes.new.write(&homes.person, LETTER, b"theirs");

    homes.first_copy().await;
    homes.last_copy().await;
    let token = &homes.comes.system_token;
    let (status, refused) = homes.new.step("open", token, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(homes.new.read(&homes.person, LETTER), b"theirs");
    assert_eq!(
        homes.new.profile(&homes.person).document().display_name,
        "Somebody else"
    );
    let arriving = arriving::of(homes.new.path(), &homes.new.person(&homes.comes).id);
    assert_eq!(arriving.unwrap().unwrap().stage, arriving::Stage::Complete);
}

/// The passkey leaves the account that it opens at the new Home. When that one
/// holds something, its Recovery Kit comes first, and Home says so early.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_in_use_at_the_new_home_is_saved_first() {
    let homes = homes(admin()).await;
    homes.turn_on();
    let (new, token) = (&homes.new, &homes.comes.system_token);
    let (status, _) = new.name_themselves(&homes.comes, "Alma, for now").await;
    assert_eq!(status, StatusCode::OK);
    homes.first_copy().await;
    homes.last_copy().await;
    let (_, view) = new.ask("GET", MOVE, token, Value::Null).await;
    assert_eq!(view["save_first"], true, "{view}");
    let (status, refused) = new.step("open", token, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let words = refused["error"].as_str().unwrap();
    assert!(words.contains("Recovery Kit first"), "{words}");
    // Nothing got its place yet.
    assert!(!new.file(&homes.person, LETTER).exists());

    let here =
        crate::auth::load_principal_for_proof_binding(new.path(), &homes.comes.proof_binding_id)
            .unwrap();
    let saved = super::recovery::save_full_recovery_bundle_response(
        &new.app,
        new.path(),
        &homes.comes,
        &here,
    );
    assert_eq!(saved.await.status(), StatusCode::OK);
    let (_, view) = new.ask("GET", MOVE, token, Value::Null).await;
    assert_eq!(view["save_first"], false, "{view}");
    homes.open().await;
    assert_eq!(new.read(&homes.person, LETTER), b"Dear Maya");
}

/// Somebody presses Open in two windows, or once more while Home still works.
#[tokio::test(flavor = "multi_thread")]
async fn opening_twice_moves_nothing_a_second_time() {
    let homes = homes(admin()).await;
    homes.turn_on();
    homes.first_copy().await;
    homes.last_copy().await;
    let (new, token) = (&homes.new, &homes.comes.system_token);
    let by = new.person(&homes.comes);
    let arriving = arriving::of(new.path(), &by.id).unwrap().unwrap();
    let letter = new.file(&homes.person, LETTER);
    for _ in 0..2 {
        arriving::put_into_place(new.path(), &arriving.parcel).unwrap();
        assert!(letter.exists());
    }
    let (one, two) = tokio::join!(
        new.step("open", token, json!({})),
        new.step("open", token, json!({}))
    );
    assert_eq!(
        (one.0, two.0),
        (StatusCode::OK, StatusCode::OK),
        "{one:?} {two:?}"
    );
    let arriving = arriving::view(new.path(), &homes.person.id).unwrap();
    assert_eq!(arriving["before"], false, "{arriving}");
    assert_eq!(new.read(&homes.person, LETTER), b"Dear Maya");
    assert_eq!(new.known_people(&homes.person).len(), 1);
}

/// After a stop everything can look done and not be on the disk yet. A folder
/// that Home cannot open stands for a disk that does not confirm it.
#[tokio::test(flavor = "multi_thread")]
async fn no_step_is_noted_before_its_files_are_on_the_disk() {
    use std::os::unix::fs::PermissionsExt;
    let rights = |folder: &FsPath, mode| {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    let homes = homes(admin()).await;
    let note = "ElastOS/Documents/did:key:zNote";
    let note_there = homes.old.path().join(note);
    crate::auth::create_owner_only_dir_all(homes.old.path(), &note_there).unwrap();
    let words = json!({
        "schema": "elastos.document/v1", "doc_did": "did:key:zNote",
        "principal_id": homes.person.id, "owner_did": homes.old.did,
        "title": "Letter", "file_name": "letter.md",
        "working_copy_uri": format!("{}/{LETTER}", homes.person.root),
        "created_at": 1, "updated_at": 1,
    });
    std::fs::write(note_there.join("document.json"), words.to_string()).unwrap();
    homes.turn_on();
    homes.first_copy().await;
    homes.last_copy().await;
    let new = &homes.new;
    let by = new.person(&homes.comes);
    let now = || arriving::of(new.path(), &by.id).unwrap().unwrap();
    let parcel = now().parcel;
    let dir = new
        .path()
        .join("ElastOS/System/Moves/arriving")
        .join(parcel.as_str());

    // The copy was stopped after its last file got its name.
    let record = dir.join("record.json");
    let mut noted: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    noted["stage"] = json!("copying");
    std::fs::write(&record, noted.to_string()).unwrap();
    rights(&dir.join("files"), 0o300);
    let step = arriving::step(new.path(), &new.registry, &parcel).await;
    rights(&dir.join("files"), 0o700);
    assert!(step.is_err(), "{step:?}");
    assert_eq!(now().stage, arriving::Stage::Copying);
    arriving::step(new.path(), &new.registry, &parcel)
        .await
        .unwrap();
    assert_eq!(now().stage, arriving::Stage::Complete);

    // A folder from an earlier stay is set aside. The second run finds it moved.
    let own = homes.person.folder(new.path()).unwrap();
    crate::auth::create_owner_only_dir_all(new.path(), &own).unwrap();
    std::fs::write(own.join("earlier"), b"earlier").unwrap();
    let users = new.path().join("Users");
    rights(&users, 0o300);
    let runs = [(); 2].map(|()| arriving::put_into_place(new.path(), &parcel).is_err());
    let stage = now().stage;
    rights(&users, 0o700);
    assert_eq!((runs, stage), ([true; 2], arriving::Stage::Complete));
    let earlier = std::fs::read(dir.join("before/folder/earlier")).unwrap();
    assert_eq!(earlier, b"earlier");

    // The files are in their places, and a folder above them is not confirmed.
    // The power cut takes what is in it. Each file is still in the store.
    let mut noted: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    noted["stage"] = json!("opening");
    std::fs::write(&record, noted.to_string()).unwrap();
    let documents = new.path().join("ElastOS/Documents");
    let note = new.path().join(note);
    let made = dir.join("record");
    let stored = || std::fs::read_dir(dir.join("files")).unwrap().count();
    let all = stored();
    for (above, lost) in [(&users, &own), (&documents, &note), (&dir, &made)] {
        rights(above, 0o300);
        let opened = arriving::put_into_place(new.path(), &parcel);
        rights(above, 0o700);
        assert!(opened.is_err(), "{}", above.display());
        let noted: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!(noted["placed"], false);
        assert_eq!(stored(), all, "{}", above.display());
        std::fs::remove_dir_all(lost).unwrap();
    }
    arriving::put_into_place(new.path(), &parcel).unwrap();
    assert_eq!(stored(), 0);
    assert!(note.join("document.json").is_file());

    // What the old Home wrote down stays until its new place is confirmed.
    let keys = arriving::keys(new.path(), &now()).unwrap();
    let wrote = std::fs::read(made.join("home-record.json")).unwrap();
    let placed = std::fs::read(&record).unwrap();
    homes.link.store(0, Ordering::SeqCst);
    homes.open().await;
    assert_eq!(new.read(&homes.person, LETTER), b"Dear Maya");
    assert!(!made.exists());
    // The new Home goes on by itself and clears away what it needs no more. That
    // has to be over before something is put back.
    arriving::end_work_for_test(new.path(), &new.registry, &parcel).await;
    crate::auth::create_owner_only_dir_all(new.path(), &made).unwrap();
    std::fs::write(made.join("home-record.json"), wrote).unwrap();
    std::fs::write(&record, placed).unwrap();
    let histories = own.join(".AppData/ElastOS/History");
    rights(&histories, 0o300);
    let there = arriving::is_there(new.path(), &now(), &keys);
    rights(&histories, 0o700);
    assert!(there.is_err());
    assert_eq!(now().stage, arriving::Stage::Opening);
    assert!(made.join("home-record.json").is_file());
    arriving::is_there(new.path(), &now(), &keys).unwrap();
    assert_eq!(now().stage, arriving::Stage::There);
}

/// The receipt of the new Home counts only for exactly what was given.
#[tokio::test(flavor = "multi_thread")]
async fn no_word_of_another_home_opens_the_clearing() {
    let homes = homes(admin()).await;
    homes.turn_on();
    homes.first_copy().await;
    homes.last_copy().await;
    let (status, refused) = homes.clear(json!([])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(refused["error"]
        .as_str()
        .unwrap()
        .contains("has not said yet"));
    assert!(homes.old.file(&homes.person, LETTER).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_person_can_still_decide_and_sign_out_but_not_open_apps() {
    let homes = homes(admin()).await;
    homes.turn_on();
    homes.first_copy().await;
    homes.last_copy().await;
    // As Home's own page asks.
    let ask = |method, path, body| {
        let (old, token) = (&homes.old, &homes.leaves.home_token);
        old.ask_from("http://localhost:61180", method, path, token, body)
    };
    let launch = "/api/apps/home/launch";
    let (status, answer) = ask("POST", launch, json!({"target": "library"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["code"], "moved_away");
    let (status, answer) = ask("POST", launch, json!({"target": SYSTEM_CAPSULE_ID})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Reading goes on.
    let (status, _) = ask("GET", "/api/apps/home/summary", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    // The phone of a sign-in answers for itself.
    let phone = "/api/auth/wallet/signin/phone";
    let look = json!({"attempt_token": "", "instance_id": "", "operation": "look"});
    let (status, answer) = ask("POST", phone, look).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["error"], "wallet_signin_refused", "{answer}");
    let (status, answer) = ask("POST", "/api/auth/sessions/sign-out", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}
