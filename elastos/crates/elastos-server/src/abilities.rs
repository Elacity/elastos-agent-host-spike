//! Parts that describe themselves, joined to this Home (`elastos-abilities`).
//!
//! The owner's switch is `abilities` in `config.toml`. While it is off, no
//! command takes a part, Home answers no other Home about parts, and the local
//! route is not there. The switch is read for each question, also by a page or
//! a helper that is already open.
//!
//! This module brings what the crate leaves to its caller: whose signature
//! this Home accepts, and the way to another Home.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use elastos_abilities::{Abilities, Far, Part, Trust};
use elastos_runtime::provider::{
    ProviderCarrierRoute, ProviderInvocation, ProviderInvocationTransport, ProviderRegistry,
    ProviderTransfer,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The switch, in `config.toml`. Absent means off.
pub const ENABLED_CONFIG_KEY: &str = "abilities";
pub const HOW_TO_TURN_ON: &str = say!("server.parts_that_explain_themselves_are_off_the");
/// The name under which one Home asks another one.
pub(crate) const TARGET: &str = "abilities";
const LOCAL_ROUTE: &str = "/api/abilities/elsewhere";
/// Uses of other Homes that run at one time. One more is told to come again.
const MOST_FROM_ELSEWHERE: usize = 4;
static FROM_ELSEWHERE: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(MOST_FROM_ELSEWHERE)));
const FIND_A_HOME: Duration = Duration::from_secs(10);
/// A row of programs on the other Home may take this long.
const WAIT_FOR_A_HOME: Duration = Duration::from_secs(60);

pub fn enabled(data_dir: &Path) -> bool {
    let config = crate::config_file::read(data_dir).ok();
    let value = config.and_then(|config| config.get(ENABLED_CONFIG_KEY)?.as_bool());
    cfg!(unix) && value.unwrap_or(false)
}

/// The publisher has to be accepted at this moment, and the part not withdrawn.
#[cfg(unix)]
fn trust(data_dir: &Path) -> Trust {
    let home = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    Box::new(move |id, signer| {
        let verifier = crate::runtime::home_verifier(&home).map_err(|error| error.to_string())?;
        if !crate::runtime::accepts_signer(&verifier, signer) {
            return Err("this Home does not accept the publisher of this part now".into());
        }
        let withdrawn = crate::bundle_admission::store_revocations(&home);
        let withdrawn = withdrawn.map_err(|error| error.to_string())?;
        crate::bundle_admission::check_bundle_not_revoked(&withdrawn, id, signer)
            .map_err(|_| "the publisher has withdrawn this part".to_string())
    })
}

#[cfg(not(unix))]
fn trust(_: &Path) -> Trust {
    Box::new(|_, _| Err("this system cannot check the publisher of a part".into()))
}

/// The closed processes that the parts of this Home run in.
#[cfg(unix)]
fn boxes(data_dir: &Path) -> Box<dyn elastos_abilities::Boxes> {
    Box::new(crate::ability_boxes::PartBoxes::new(data_dir))
}

#[cfg(not(unix))]
fn boxes(_: &Path) -> Box<dyn elastos_abilities::Boxes> {
    Box::new(NoBoxes)
}

/// This system has no closed process, so no part runs here.
#[cfg(any(test, not(unix)))]
pub(crate) struct NoBoxes;

#[cfg(any(test, not(unix)))]
impl elastos_abilities::Boxes for NoBoxes {
    fn run(
        &self,
        _: &[u8],
        _: elastos_abilities::sandbox::Work,
        _: &mut dyn FnMut(
            elastos_abilities::sandbox::Ask,
        ) -> Option<elastos_abilities::sandbox::Answer>,
    ) -> Result<elastos_abilities::sandbox::Done, String> {
        Err("this system cannot run a part".into())
    }
}

/// Call it inside the async runtime. What it opens is used on other threads.
pub fn open(data_dir: &Path, far: Box<dyn Far>) -> anyhow::Result<Arc<Abilities>> {
    let home = data_dir.to_path_buf();
    let on = move || match enabled(&home) {
        true => Ok(()),
        false => Err(HOW_TO_TURN_ON.to_string()),
    };
    on().map_err(anyhow::Error::msg)?;
    let (folder, trust) = (data_dir.join("abilities"), trust(data_dir));
    Ok(Arc::new(Abilities::open(
        &folder,
        Box::new(on),
        trust,
        far,
        boxes(data_dir),
    )?))
}

/// Takes in the signed folder of a part. One walk names the files, and the
/// signature, the program and the description are those of that walk.
#[cfg(unix)]
pub async fn add(
    data_dir: &Path,
    parts: &Arc<Abilities>,
    folder: &Path,
    signature: Option<PathBuf>,
    reads: Option<PathBuf>,
) -> anyhow::Result<Part> {
    use crate::bundle_admission::{
        ordinary_manifest, signed_bundle, store_revocations, BundleRefusal,
    };
    let signature = match signature {
        Some(file) => file,
        None => crate::publisher_key::default_signature_path(folder)?,
    };
    let bundle = crate::stage_cmd::staged_bundle(folder)?;
    // For every other start of Home a part is only data, so nothing else runs
    // it. That it is a part, the program itself has to say.
    let manifest = ordinary_manifest(bundle.entry("capsule.json").unwrap_or_default())?;
    anyhow::ensure!(
        manifest.capsule_type == elastos_common::CapsuleType::Data,
        "this folder holds an app or a program of Home. A part that describes itself has the type data"
    );
    let home = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    let verifier = crate::runtime::home_verifier(&home)?;
    let withdrawn = store_revocations(&home)?;
    let signed = match signed_bundle(&signature, &bundle, (&verifier, &withdrawn)) {
        Ok(signed) => signed,
        Err(refusal @ (BundleRefusal::SignatureNotAccepted | BundleRefusal::TrustSetEmpty)) => {
            let signer = crate::bundle_admission::verified_bundle_signer(&signature, &bundle.cid());
            let signer = signer.map_err(|_| refusal)?;
            // The owner approves a publisher in Home, as for any app.
            return Err(
                crate::ask_publisher::ask_for(&home, &signer, bundle.manifest_name()).await,
            );
        }
        Err(refusal) => return Err(refusal.into()),
    };
    let program = bundle.entry(&manifest.entrypoint);
    let program = program.ok_or_else(|| anyhow::anyhow!("the program of this part is missing"))?;
    let (id, signer) = (
        bundle.cid().to_string(),
        signed.accepted().signer_did.clone(),
    );
    let (parts, program) = (parts.clone(), program.to_vec());
    let added = tokio::task::spawn_blocking(move || parts.add(&id, &program, &signer, reads));
    added.await?.map_err(anyhow::Error::msg)
}

#[cfg(not(unix))]
pub async fn add(
    _: &Path,
    _: &Arc<Abilities>,
    _: &Path,
    _: Option<PathBuf>,
    _: Option<PathBuf>,
) -> anyhow::Result<Part> {
    anyhow::bail!(HOW_TO_TURN_ON)
}

/// Asks another Home through this one's connection. That connection proves to
/// the other Home who is asking.
async fn ask_home(
    registry: &ProviderRegistry,
    home: &str,
    address: Option<&str>,
    question: Value,
) -> Result<Value, String> {
    if let Some(address) = address {
        // Home forgets an address after some time, so it is told each time.
        let known = registry.remember_carrier_peer_ticket(home, address).await;
        known.map_err(|_| "that is no address of that Home".to_string())?;
    }
    let answer = registry.invoke_provider(ProviderInvocation {
        source: "runtime".into(),
        target: TARGET.into(),
        op: question["op"].as_str().unwrap_or_default().into(),
        request: question,
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
            peer_did: home.into(),
            timeout_ms: Some(FIND_A_HOME.as_millis() as u64),
            reply_wait_ms: Some(WAIT_FOR_A_HOME.as_millis() as u64),
        }),
    });
    answer.await.map_err(|error| {
        tracing::info!(%error, "another Home gave no answer about its parts");
        "the other Home cannot be reached, or it does not share parts".to_string()
    })
}

/// The way to another Home from inside this one.
struct ThisHome {
    registry: std::sync::Weak<ProviderRegistry>,
    runtime: tokio::runtime::Handle,
}

impl Far for ThisHome {
    fn ask(&self, home: &str, address: Option<&str>, question: &Value) -> Result<Value, String> {
        let registry = self.registry.upgrade().ok_or("Home is stopping")?;
        let question = question.clone();
        self.runtime
            .block_on(ask_home(&registry, home, address, question))
    }
}

/// The answer to a question of another Home. `home` is the identity that the
/// connection has proved. The caller has read the switch.
pub(crate) async fn answer_home(
    registry: &Arc<ProviderRegistry>,
    data_dir: &Path,
    home: &str,
    question: Value,
) -> Value {
    let no_answer = json!({"trouble": "no-answer"});
    #[cfg(unix)]
    if crate::home_key_custody::apps_locked(data_dir) {
        return no_answer;
    }
    let Ok(place) = FROM_ELSEWHERE.clone().try_acquire_owned() else {
        return no_answer;
    };
    let far = ThisHome {
        registry: Arc::downgrade(registry),
        runtime: tokio::runtime::Handle::current(),
    };
    let (data_dir, home) = (data_dir.to_path_buf(), home.to_string());
    let answer = tokio::task::spawn_blocking(move || {
        let _place = place;
        open(&data_dir, Box::new(far)).map(|parts| parts.answer_home(&home, &question))
    });
    match answer.await {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => {
            tracing::warn!(%error, "Home could not open its parts for another Home");
            no_answer
        }
        Err(_) => no_answer,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Elsewhere {
    home: String,
    question: Value,
    #[serde(default)]
    address: Option<String>,
}

/// The owner's commands run beside Home and have no connection of their own.
/// This route, for the owner's own session only, passes their question on.
pub(crate) fn local_route(data_dir: PathBuf, registry: Arc<ProviderRegistry>) -> Router {
    Router::new()
        .route(LOCAL_ROUTE, post(elsewhere))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .with_state((data_dir, registry))
}

async fn elsewhere(
    State((data_dir, registry)): State<(PathBuf, Arc<ProviderRegistry>)>,
    Json(asked): Json<Elsewhere>,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !enabled(&data_dir) {
        return Err((StatusCode::NOT_FOUND, HOW_TO_TURN_ON.into()));
    }
    let address = asked.address.as_deref();
    let answer = ask_home(&registry, &asked.home, address, asked.question).await;
    answer
        .map(Json)
        .map_err(|why| (StatusCode::BAD_GATEWAY, why))
}

/// What the owner of another Home needs from this one: its identity, and where
/// it is, for a Home that does not find it by itself.
pub async fn this_home(data_dir: &Path) -> anyhow::Result<(String, String)> {
    use crate::runtime_control::{running_home, AttachableRuntimeKind};
    let home = running_home(data_dir).await.ok_or_else(|| {
        anyhow::anyhow!(say!("server.start_home_first_only_a_running_home_knows"))
    })?;
    let kind = match home.is_operator_runtime() {
        true => AttachableRuntimeKind::Operator,
        false => AttachableRuntimeKind::Gateway,
    };
    let told = crate::operator_control::fetch_local_carrier_bootstrap(data_dir, kind).await;
    let (address, key) = told.map_err(|error| {
        tracing::info!(%error, "Home gave no address");
        anyhow::anyhow!(say!("server.home_cannot_be_reached_from_outside_now_try"))
    })?;
    let key = key.parse::<iroh::PublicKey>()?;
    Ok((crate::carrier::public_key_to_did(&key)?, address))
}

/// The way to another Home for a command: through the Home that runs on this
/// data folder.
pub struct RunningHome {
    data_dir: PathBuf,
    runtime: tokio::runtime::Handle,
}

impl RunningHome {
    /// Call it inside the async runtime. The questions come from other threads.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.into(),
            runtime: tokio::runtime::Handle::current(),
        }
    }

    async fn pass_on(&self, asked: Elsewhere) -> anyhow::Result<Value> {
        use crate::runtime_control as control;
        let coords = control::running_home(&self.data_dir).await.ok_or_else(|| {
            anyhow::anyhow!(say!("server.start_home_first_only_a_running_home_reaches"))
        })?;
        let token = control::attach_shell_to_runtime(&coords).await?;
        let client = crate::tls_provider::reqwest_loopback_client_builder()
            .timeout(FIND_A_HOME + WAIT_FOR_A_HOME)
            .build()?;
        let url = control::require_attach_target(&coords)?.join(LOCAL_ROUTE)?;
        let answer = client
            .post(url)
            .bearer_auth(token)
            .json(&asked)
            .send()
            .await?;
        if !answer.status().is_success() {
            anyhow::bail!(answer.text().await?);
        }
        Ok(answer.json().await?)
    }
}

impl Far for RunningHome {
    fn ask(&self, home: &str, address: Option<&str>, question: &Value) -> Result<Value, String> {
        let answer = self.runtime.block_on(self.pass_on(Elsewhere {
            home: home.into(),
            question: question.clone(),
            address: address.map(Into::into),
        }));
        answer.map_err(|error| error.to_string())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::bundle_admission::tests::{did, key, signed};
    use crate::carrier::{carrier_provider_invoke_registry, CarrierProviderCaller};
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    /// The room for other Homes is one for the whole program, so the tests that
    /// need it or fill it take turns.
    static ROOM: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn switch(home: &Path, on: bool) {
        std::fs::write(home.join("config.toml"), format!("abilities = {on}\n")).unwrap();
    }

    fn question(target: &str) -> Value {
        json!({
            "source": "runtime", "target": target, "operation": "describe", "transfer": "json",
            "request": {"op": "describe", "_runtime_invocation": {
                "schema": "elastos.provider.invocation/v1", "source": "runtime", "target": target,
                "op": "describe", "capability": format!("provider:runtime->{target}:describe"),
                "transport": "carrier-provider-plane", "carrier": null, "transfer": "json",
            }},
        })
    }

    #[tokio::test]
    async fn another_home_gets_an_answer_only_while_the_owner_has_parts_on() {
        let _turn = ROOM.lock().await;
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let there = iroh::SecretKey::from_bytes(&[42; 32]).public();
        let there = crate::carrier::iroh_transport_observation(&there).unwrap();
        let peer = CarrierProviderCaller::Peer {
            data_dir: home.path(),
            network: None,
        };
        let ask = |caller, target| {
            let (registry, there) = (registry.clone(), there.clone());
            async move {
                let question = question(target);
                carrier_provider_invoke_registry(&registry, &question, &there, caller, None)
                    .await
                    .unwrap()
            }
        };
        // Without a word of the owner it is as if Home had never heard of it.
        let off = ask(peer, TARGET).await;
        assert_eq!(off, ask(peer, "nothing-of-this-name").await);
        assert_eq!(off["code"], "unauthorized_provider_target");
        assert!(!home.path().join("abilities").exists());
        for no in [
            "abilities = \"true\"\n",
            "abilities = 1\n",
            "abilities = \n",
        ] {
            std::fs::write(home.path().join("config.toml"), no).unwrap();
            assert_eq!(ask(peer, TARGET).await, off, "{no}");
        }

        switch(home.path(), true);
        let on = ask(peer, TARGET).await;
        assert_eq!(on, json!({"ok": true, "result": {"offers": []}}));
        // A program of this Home does not come in by the way for other Homes.
        let own = ask(CarrierProviderCaller::Loopback, TARGET).await;
        assert_eq!(own, off);
        switch(home.path(), false);
        assert_eq!(ask(peer, TARGET).await, off);
    }

    #[cfg(feature = "passphrase-unlock")]
    #[tokio::test]
    async fn a_locked_home_tells_another_one_nothing() {
        let _turn = ROOM.lock().await;
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        switch(home.path(), true);
        let registry = Arc::new(ProviderRegistry::new());
        let who = did(&key(9).verifying_key());
        let ask = || answer_home(&registry, home.path(), &who, json!({"op": "describe"}));
        let (keys, _) =
            crate::api::gateway_local_control::home_key_router(home.path().into(), None, false);
        for (action, answer) in [
            ("wrap-keys", json!({"offers": []})),
            ("lock", json!({"trouble": "no-answer"})),
            ("unlock", json!({"offers": []})),
        ] {
            let phrase = if action == "lock" { "" } else { "twelve chars" };
            let request = Request::post(format!("/api/security/{action}"));
            let request = request.body(Body::from(phrase)).unwrap();
            let done = keys.clone().oneshot(request).await.unwrap();
            assert_eq!(done.status(), StatusCode::OK, "{action}");
            assert_eq!(ask().await, answer, "{action}");
        }
        crate::HomeKeyVault::lock(home.path());
    }

    #[tokio::test]
    async fn no_more_homes_are_answered_at_one_time_than_there_is_room() {
        let _turn = ROOM.lock().await;
        let home = tempfile::tempdir().unwrap();
        switch(home.path(), true);
        let registry = Arc::new(ProviderRegistry::new());
        let who = did(&key(9).verifying_key());
        let ask = || answer_home(&registry, home.path(), &who, json!({"op": "describe"}));
        let all = FROM_ELSEWHERE.acquire_many(MOST_FROM_ELSEWHERE as u32);
        let all = all.await.unwrap();
        assert_eq!(ask().await, json!({"trouble": "no-answer"}));
        drop(all);
        assert_eq!(ask().await, json!({"offers": []}));
    }

    #[tokio::test]
    async fn the_way_out_is_there_only_while_parts_are_on() {
        let home = tempfile::tempdir().unwrap();
        let route = local_route(home.path().into(), Arc::new(ProviderRegistry::new()));
        let ask = |body: Value| {
            let request = Request::post(LOCAL_ROUTE).header("content-type", "application/json");
            let request = request.body(Body::from(body.to_string())).unwrap();
            let answer = route.clone().oneshot(request);
            async move {
                let answer = answer.await.unwrap();
                let status = answer.status();
                let body = to_bytes(answer.into_body(), 1 << 16).await.unwrap();
                (status, String::from_utf8(body.to_vec()).unwrap())
            }
        };
        let who = did(&key(9).verifying_key());
        let asked = json!({"home": who, "question": {"op": "describe"}});
        let off = ask(asked.clone()).await;
        assert_eq!(off, (StatusCode::NOT_FOUND, HOW_TO_TURN_ON.into()));
        switch(home.path(), true);
        // This Home has no connection, so nobody can be reached.
        let (status, why) = ask(asked).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(why.contains("cannot be reached"), "{why}");
        let wrong = json!({"home": who, "question": {}, "address": "nowhere"});
        let (status, why) = ask(wrong).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(why, "that is no address of that Home");
        let more = json!({"home": who, "question": {}, "as": "somebody else"});
        assert_eq!(ask(more).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }

    /// The signed folder of a part whose program is not worth running: what the
    /// sandbox says about it shows that the signature was accepted.
    fn part(at: &Path) -> (PathBuf, PathBuf, String) {
        let folder = at.join("part");
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = json!({
            "schema": "elastos.capsule/v1", "name": "part", "version": "0.1.0", "role": "content",
            "type": "data", "projections": ["content"], "entrypoint": "part.wasm",
        });
        std::fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
        std::fs::write(folder.join("part.wasm"), "no program").unwrap();
        let cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
        let signature = at.join("part.sig.json");
        std::fs::write(&signature, signed(&cid, &key(7))).unwrap();
        (folder, signature, cid)
    }

    #[tokio::test]
    async fn a_part_comes_in_and_runs_only_with_a_publisher_that_the_owner_accepts() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        crate::worker_load_installed_tests::install_worker_program(home.path());
        switch(home.path(), true);
        let parts = open(home.path(), Box::new(elastos_abilities::NoWay)).unwrap();
        let (folder, signature, cid) = part(work.path());
        let come_in = |signature: Option<&Path>| {
            let signature = signature.map(Into::into);
            let (home, parts, folder) = (home.path(), parts.clone(), folder.clone());
            async move {
                let added = add(home, &parts, &folder, signature, None).await;
                added.unwrap_err().to_string()
            }
        };
        let runs = || trust(home.path())(&cid, &did(&key(7).verifying_key()));

        // Nobody has approved this publisher, so the owner has to see it first.
        assert_eq!(come_in(Some(&signature)).await, "Start Home first.");
        assert!(runs()
            .unwrap_err()
            .contains("does not accept the publisher"));
        let approve = |seed| {
            let publisher = key(seed);
            crate::bundle_start_tests::write_approved_publishers_config(home.path(), &[&publisher]);
            // That wrote the whole file. The owner still has parts on.
            let config = home.path().join("config.toml");
            let approved = std::fs::read_to_string(&config).unwrap();
            std::fs::write(config, format!("abilities = true\n{approved}")).unwrap();
        };
        approve(8);
        assert_eq!(come_in(Some(&signature)).await, "Start Home first.");
        assert!(runs()
            .unwrap_err()
            .contains("does not accept the publisher"));
        approve(7);
        runs().unwrap();
        let accepted = come_in(Some(&signature)).await;
        assert!(
            accepted.contains("no program that Home can run"),
            "{accepted}"
        );
        // The default place of the signature is beside the folder.
        assert_eq!(come_in(None).await, accepted);

        let unsigned = come_in(Some(&work.path().join("none.json"))).await;
        assert!(unsigned.contains("no signature file"), "{unsigned}");
        std::fs::write(folder.join("part.wasm"), "another program").unwrap();
        let changed = come_in(Some(&signature)).await;
        assert!(changed.contains(&cid), "{changed}");
        let (_, _, same) = part(work.path());
        assert_eq!(same, cid);

        let withdrawal = crate::bundle_start_tests::withdrawal(&key(7), &cid);
        crate::bundle_revocation::record_revocations(home.path(), &[withdrawal]).unwrap();
        assert_eq!(runs().unwrap_err(), "the publisher has withdrawn this part");
        let withdrawn = come_in(Some(&signature)).await;
        assert!(withdrawn.contains("Withdrawn"), "{withdrawn}");
        assert!(parts.book().unwrap().parts.is_empty());

        // An app is not taken for a part.
        let app = crate::bundle_start_tests::v2_manifest("part", Value::Null);
        std::fs::write(folder.join("capsule.json"), app).unwrap();
        let other = come_in(None).await;
        assert!(other.contains("holds an app"), "{other}");
        switch(home.path(), false);
        let off = open(home.path(), Box::new(elastos_abilities::NoWay));
        assert_eq!(off.err().unwrap().to_string(), HOW_TO_TURN_ON);
        // The page and the helper hold what was opened before.
        let still_open = parts.answer_owner("view", &Value::Null);
        assert_eq!(still_open.unwrap_err(), HOW_TO_TURN_ON);
    }
}
