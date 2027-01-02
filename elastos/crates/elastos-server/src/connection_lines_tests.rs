//! Two Homes with two connections each: the built-in one, and the example
//! module of `examples/connection-module` with a plug that a test can pull.
use super::connection_module_tests::{approved, example, library};
use super::*;
use crate::carrier::{self, CarrierRuntimeService};
use crate::connection_lines::{
    self as lines, person_key, sending, Became, Lines, Place, Rule, Sending, BUILT_IN,
};
use elastos_runtime::provider::{
    Provider, ProviderCarrierRoute, ProviderError, ProviderInvocation, ProviderInvocationTransport,
    ProviderTransfer, ResourceRequest, ResourceResponse,
};
use iroh::Watcher as _;
use serde_json::{json, Value};

/// The example module. While the file `plug` exists it loses every packet.
fn with_a_plug(plug: &Path) -> Vec<u8> {
    let code = fs::read_to_string(example()).unwrap();
    let start = "    let line = &*handle.cast::<Line>();\n";
    assert_eq!(
        code.matches(start).count(),
        1,
        "the example sends elsewhere"
    );
    let pulled = format!("{start}    if std::path::Path::new({plug:?}).exists() {{ return; }}\n");
    let source = plug.with_extension("rs");
    fs::write(&source, code.replace(start, &pulled)).unwrap();
    library(&source)
}

/// What a Home keeps of the messages it gets: each one once, as the real
/// receiver does.
#[derive(Default)]
struct Inbox(Mutex<Vec<String>>);

impl std::fmt::Debug for Inbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Inbox")
    }
}

#[async_trait::async_trait]
impl Provider for Inbox {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("not a resource".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["collaboration-direct"]
    }
    fn name(&self) -> &'static str {
        "inbox"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let id = request["message_id"].as_str().unwrap().to_string();
        let mut kept = self.0.lock().unwrap();
        if !kept.contains(&id) {
            kept.push(id);
        }
        Ok(json!({"status": "ok"}))
    }
}

struct Place2 {
    home: Home,
    /// Made for this run: the example module takes its port from the Home's key,
    /// and two runs on one computer must not want the same one.
    secret: [u8; 32],
    module: String,
    did: String,
    registry: Arc<ProviderRegistry>,
    inbox: Arc<Inbox>,
    lines: Arc<Lines>,
    node: carrier::CarrierNode,
}

async fn place(seed: u8, module: &[u8]) -> Place2 {
    let (home, cid) = approved(seed, module).await;
    let secret = rand::random();
    let (signing, did) = elastos_identity::derive_did(&secret);
    let registry = Arc::new(ProviderRegistry::new());
    let inbox = Arc::new(Inbox::default());
    let scheme = "collaboration-direct";
    let provider = inbox.clone();
    registry
        .register_sub_provider(scheme, provider)
        .await
        .unwrap();
    let weak = Some(Arc::downgrade(&registry));
    let mut node =
        carrier::start_isolated_carrier_node_with_registry(&signing, &did, home.data(), weak)
            .await
            .unwrap();
    let lines = lines::start(&mut node, &signing, &home.data(), &registry)
        .await
        .unwrap();
    Place2 {
        home,
        secret,
        module: cid,
        did,
        registry,
        inbox,
        lines,
        node,
    }
}

impl Place2 {
    fn knows(&self, other: &Self) {
        let address = other.node.endpoint.watch_addr().get();
        self.node.memory_lookup.add_endpoint_info(address);
    }

    async fn send(&self, to: &Self, id: &str) -> Result<Value, ProviderError> {
        let about = Sending {
            app: "mail".into(),
            from: self.did.clone(),
            to: to.did.clone(),
            message_id: id.into(),
        };
        let call = self.registry.invoke_provider(ProviderInvocation {
            source: "collaboration-direct".into(),
            target: "collaboration-direct".into(),
            op: "app_deliver".into(),
            request: json!({"op": "app_deliver", "message_id": id}),
            transfer: ProviderTransfer::Json,
            range: None,
            progress: None,
            transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                peer_did: to.did.clone(),
                timeout_ms: Some(2_000),
                reply_wait_ms: Some(20_000),
            }),
        });
        sending(about, call).await
    }

    /// The connection of the last message, and the one that did not get it out.
    fn last(&self) -> (Option<String>, Option<String>) {
        let used = self.lines.used_by(&self.did).remove(0);
        assert_eq!(used.became, Became::Arrived);
        (used.connection, used.instead_of)
    }

    fn prefer(&self, connection: &str, only: bool) {
        let connection = connection.to_string();
        let rule = Some(Rule { connection, only });
        self.lines.choose_rule(Place::Everything, rule).unwrap();
    }
}

/// The module carries the messages, loses them when its plug is pulled, and
/// the built-in connection takes over; then the owner changes back and forth
/// with messages on their way. Falsifier: give no message to the other
/// connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_homes_reach_each_other_by_either_of_two_connections() {
    let work = tempfile::tempdir().unwrap();
    let plug = work.path().join("plug-is-out");
    let bytes = with_a_plug(&plug);
    let (alice, bob) = (place(221, &bytes).await, place(222, &bytes).await);
    alice.knows(&bob);
    bob.knows(&alice);
    let module = alice.module.clone();
    for place in [&alice, &bob] {
        let opened = place.lines.choose_second(Some(&place.module), || true);
        opened.await.unwrap();
        let now = place.lines.now();
        assert_eq!(now.second_in_use.as_ref(), Some(&place.module));
        assert_eq!(now.settings.unfinished_starts, 1);
    }
    alice.send(&bob, "by the first").await.unwrap();
    assert_eq!(alice.last(), (Some(BUILT_IN.into()), None));
    alice.prefer(&module, true);
    alice.send(&bob, "by the module").await.unwrap();
    assert_eq!(alice.last(), (Some(module.clone()), None));
    // Bob's Home knows Alice's on the second connection as on the first.
    bob.prefer(&bob.module, true);
    bob.send(&alice, "back by the module").await.unwrap();
    assert_eq!(bob.last(), (Some(bob.module.clone()), None));

    fs::write(&plug, "").unwrap();
    alice.prefer(&module, false);
    alice.send(&bob, "with the plug out").await.unwrap();
    let helped = (Some(BUILT_IN.into()), Some(module.clone()));
    assert_eq!(alice.last(), helped);
    fs::remove_file(&plug).unwrap();

    // The owner goes to one connection and back to two, with messages on
    // their way all the time. Only the module may carry those, so none of them
    // can hide behind the other connection when its own one closes too early.
    alice.prefer(&module, true);
    let mut names = Vec::new();
    for round in 0..3 {
        let batch: Vec<String> = (0..12).map(|n| format!("{round}-{n}")).collect();
        let on_their_way = futures_util::future::join_all(batch.iter().map(|id| {
            // Each message starts by itself, so the change meets some of them.
            alice.send(&bob, id)
        }));
        let second = (round % 2 == 1).then_some(module.as_str());
        let (sent, changed) =
            tokio::join!(on_their_way, alice.lines.choose_second(second, || true));
        changed.unwrap();
        for (id, sent) in batch.iter().zip(sent) {
            assert_eq!(sent.unwrap()["status"], "ok", "{id}");
        }
        names.extend(batch);
        if second.is_some() {
            alice.prefer(&module, true);
        }
    }
    let kept = bob.inbox.0.lock().unwrap().clone();
    for id in &names {
        let times = kept.iter().filter(|known| *known == id).count();
        assert_eq!(times, 1, "{id}");
    }
    assert_eq!(
        kept.len(),
        names.len() + 3,
        "a message nobody sent: {kept:?}"
    );

    // Home stops in order, and the next start opens the same two.
    alice
        .lines
        .choose_second(Some(&module), || true)
        .await
        .unwrap();
    let data = alice.home.data();
    let bobs_home = person_key(&alice.did, &bob.did);
    let only = Some(Rule {
        connection: module.clone(),
        only: true,
    });
    alice
        .lines
        .choose_rule(Place::Person(bobs_home), only)
        .unwrap();
    CarrierRuntimeService::new(alice.node)
        .shutdown()
        .await
        .unwrap();
    assert!(lines::running(&data).is_none());
    let saved = lines::read_settings(&data).unwrap();
    assert_eq!(
        (saved.second, saved.unfinished_starts),
        (Some(module.clone()), 0)
    );
    let (signing, did) = elastos_identity::derive_did(&alice.secret);
    let weak = Some(Arc::downgrade(&alice.registry));
    let mut node =
        carrier::start_isolated_carrier_node_with_registry(&signing, &did, data.clone(), weak)
            .await
            .unwrap();
    let again = lines::start(&mut node, &signing, &data, &alice.registry)
        .await
        .unwrap();
    while again.now().second_in_use.is_none() {
        assert_eq!(again.now().problem, None);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let alice = Place2 {
        lines: again,
        node,
        ..alice
    };
    alice.send(&bob, "after a restart").await.unwrap();
    assert_eq!(alice.last(), (Some(module.clone()), None));

    // The owner takes the module away. What only it may carry has no place
    // to wait for, so the first connection carries it.
    crate::provider_install::uninstall_provider_bundle(&data, &module)
        .await
        .unwrap();
    let now = alice.lines.now();
    assert_eq!((now.second_in_use, now.settings.second), (None, None));
    assert!(now.settings.people.is_empty() && now.problem.is_some());
    alice.knows(&bob);
    alice.send(&bob, "with one again").await.unwrap();
    assert_eq!(alice.last(), (Some(BUILT_IN.into()), None));
    for place in [alice, bob] {
        CarrierRuntimeService::new(place.node)
            .shutdown()
            .await
            .unwrap();
    }
}

/// A Home that uses a module opens the built-in connection as its second one,
/// and a publisher who calls the module back does not change the choice.
/// Falsifier: drop `stop_if_revoked`, and the module goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_that_is_called_back_stops_as_the_second_connection_too() {
    let (home, cid) = approved(223, &library(&example())).await;
    let data = home.data();
    let (signing, did) = elastos_identity::derive_did(&rand::random());
    let registry = Arc::new(ProviderRegistry::new());
    let weak = Some(Arc::downgrade(&registry));
    let mut node =
        carrier::start_isolated_carrier_node_with_registry(&signing, &did, data.clone(), weak)
            .await
            .unwrap();
    let open = lines::start(&mut node, &signing, &data, &registry)
        .await
        .unwrap();
    open.choose_second(Some(&cid), || true).await.unwrap();
    assert_eq!(open.now().second_in_use, Some(cid.clone()));
    let called_back = [withdrawal(&key(223), &cid)];
    crate::api::gateway::record_home_revocations(&data, &called_back)
        .await
        .unwrap();
    let now = open.now();
    assert_eq!(
        (now.second_in_use, now.settings.second),
        (None, Some(cid.clone()))
    );
    assert!(now.problem.is_some());
    let refused = open.choose_second(Some(&cid), || true).await.unwrap_err();
    assert!(refused.to_string().ends_with("Nothing was changed."));
    CarrierRuntimeService::new(node).shutdown().await.unwrap();
}
