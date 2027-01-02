//! Two Homes on one computer, each with its owner's switch, called as an app's
//! message calls them.
use super::*;
use crate::collaboration_direct_messages::app_inbox::APP_DELIVER_OP;
use crate::collaboration_direct_messages::DIRECT_MESSAGE_PROVIDER_SCHEME;
use serde_json::{json, Value};

/// Keeps every request as it arrives at the receiving side, with what the
/// connection says about its sender. A request that says so gets no answer.
#[derive(Default)]
struct Inbox(StdMutex<Vec<Value>>);

const NO_ANSWER: &str = "a message that is never answered";

#[async_trait::async_trait]
impl Provider for Inbox {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw calls only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }
    fn name(&self) -> &'static str {
        "same-computer-inbox"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.0.lock().unwrap().push(request.clone());
        if request["body"] == NO_ANSWER {
            std::future::pending::<()>().await;
        }
        Ok(json!({"status": "ok", "body": request["body"]}))
    }
}

struct Home {
    _data: tempfile::TempDir,
    registry: Arc<ProviderRegistry>,
    inbox: Arc<Inbox>,
    did: String,
    node: CarrierNode,
}

/// A Home whose owner named a folder for the pipes, or switched them off.
async fn home(seed: u8, switch: Option<&Path>) -> Home {
    let switch = match switch {
        Some(folder) => format!("{SWITCH} = {:?}\n", folder.display().to_string()),
        None => format!("{SWITCH} = false\n"),
    };
    start(seed, &switch, None).await
}

/// A Home as Home's own start makes it, on a free port, without discovery.
async fn start(seed: u8, config: &str, usual: Option<Place>) -> Home {
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("config.toml"), config).unwrap();
    let (key, did) = elastos_identity::derive_did(&[seed; 32]);
    let registry = Arc::new(ProviderRegistry::new());
    let inbox = Arc::new(Inbox::default());
    registry
        .register_sub_provider(DIRECT_MESSAGE_PROVIDER_SCHEME, inbox.clone())
        .await
        .unwrap();
    let weak = Arc::downgrade(&registry);
    let node = start_carrier_node_with_network(
        &key,
        &did,
        data.path().into(),
        Some(weak.clone()),
        CarrierNetworkPolicy {
            network: CarrierNodeNetwork::Isolated,
            relay: None,
            certificate: None,
            lan_discovery: false,
            module: None,
            same_computer: usual,
        },
        Some("0.0.0.0:0".parse().unwrap()),
        &[],
    )
    .await
    .unwrap();
    let invoker = CarrierProviderInvoker::with_carrier_node_and_registry(&node, weak);
    registry.set_carrier_invoker(Arc::new(invoker)).await;
    Home {
        _data: data,
        registry,
        inbox,
        did,
        node,
    }
}

impl Home {
    /// Now this Home could also find the other one the usual way.
    async fn learns_the_address_of(&self, other: &Home) {
        let ticket = local_carrier_connect_ticket(&other.node.endpoint);
        self.registry
            .remember_carrier_peer_ticket(&other.did, &ticket)
            .await
            .unwrap();
    }

    async fn sends(&self, other: &Home, body: &str) -> Result<Value, ProviderError> {
        let request = json!({"op": APP_DELIVER_OP, "message_id": "m-1", "body": body});
        self.registry
            .invoke_provider(ProviderInvocation {
                source: DIRECT_MESSAGE_PROVIDER_SCHEME.into(),
                target: DIRECT_MESSAGE_PROVIDER_SCHEME.into(),
                op: APP_DELIVER_OP.into(),
                request,
                transfer: ProviderTransfer::Json,
                range: None,
                progress: None,
                transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
                    peer_did: other.did.clone(),
                    timeout_ms: Some(5_000),
                    reply_wait_ms: Some(30_000),
                }),
            })
            .await
    }

    /// Packets that the usual connection sent, whatever the way.
    fn sent_the_usual_way(&self) -> u64 {
        let metrics = self.node.endpoint.metrics();
        let socket = &metrics.socket;
        socket.send_ipv4.get() + socket.send_ipv6.get() + socket.send_relay.get()
    }

    fn received(&self) -> Vec<Value> {
        self.inbox.0.lock().unwrap().clone()
    }

    fn line(&self) -> &Line {
        self.node.same_computer.as_ref().unwrap()
    }

    fn key(&self) -> iroh::PublicKey {
        did_to_public_key(&self.did).unwrap()
    }

    /// The pipes of a Home that is killed: closed, and nobody says goodbye.
    fn loses_its_pipes(&self) {
        self.line().own.lock().unwrap().take();
        self.line().ways.open().clear();
    }

    async fn stop(self) {
        CarrierRuntimeService::new(self.node)
            .shutdown()
            .await
            .unwrap();
    }
}

/// A folder that the first Home makes, as in an account.
fn pipes() -> (tempfile::TempDir, PathBuf) {
    let place = tempfile::tempdir().unwrap();
    let folder = place.path().join("p");
    (place, folder)
}

fn own_pipe(folder: &Path, home: &Home) -> PathBuf {
    folder.join(pipe_name(home.key().as_bytes()))
}

/// Takes the name of a pipe and never answers. It gives what it heard from the
/// first caller that sent something, when that caller is gone.
fn listen_at(path: &Path) -> tokio::task::JoinHandle<Vec<u8>> {
    let taken = UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        loop {
            let (mut pipe, _) = taken.accept().await.unwrap();
            let mut heard = Vec::new();
            let _ = pipe.read_to_end(&mut heard).await;
            if !heard.is_empty() {
                return heard;
            }
        }
    })
}

/// Takes the name of a pipe and passes everything on to another one, both ways,
/// from the moment it may.
fn pass_on_at(path: &Path, to: PathBuf, may: tokio::sync::watch::Receiver<bool>) {
    let taken = UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        loop {
            let (mut pipe, _) = taken.accept().await.unwrap();
            let (to, mut may) = (to.clone(), may.clone());
            tokio::spawn(async move {
                may.wait_for(|may| *may).await.unwrap();
                let mut to = UnixStream::connect(to).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut pipe, &mut to).await;
            });
        }
    });
}

/// A packet that opens a connection has 1200 bytes. Nothing in it says who
/// calls or what about. The caller has gone away from that program by now.
async fn learned_nothing(listening: tokio::task::JoinHandle<Vec<u8>>, caller: &Home, secret: &str) {
    let heard = tokio::time::timeout(Duration::from_secs(10), listening).await;
    let heard = heard.expect("the way to that program stays open").unwrap();
    assert!(heard.len() > 1200, "the program heard nothing at all");
    let caller = *caller.key().as_bytes();
    for private in [secret.as_bytes(), &caller, hex::encode(caller).as_bytes()] {
        assert!(!heard.windows(private.len()).any(|part| part == private));
    }
}

fn unreachable(result: &Result<Value, ProviderError>) -> bool {
    matches!(result, Err(ProviderError::Unavailable(_)))
}

/// Falsifiers: drop `dial_here` from `connected_client`, and Alice finds nobody.
/// Give the line's endpoint a socket, and its list of sockets is not empty.
/// Answer the pipe with a handler that does not know Bob's services, and no
/// message arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_on_one_computer_goes_through_the_pipe_and_arrives_as_any_other() {
    let (_place, folder) = pipes();
    let on = Some(folder.as_path());
    let (alice, bob) = (home(0x31, on).await, home(0x32, on).await);
    // Nobody told Alice's Home an address of Bob's.
    let answer = alice.sends(&bob, "hello").await.unwrap();
    assert_eq!(
        (&answer["status"], &answer["body"]),
        (&json!("ok"), &json!("hello"))
    );
    // Bob's answer to a message is a call of its own.
    bob.sends(&alice, "read").await.unwrap();
    // The largest message, and many at once.
    let large = "x".repeat(32 * 1024);
    let calls = (0..20).map(|_| alice.sends(&bob, &large));
    for answer in futures_util::future::join_all(calls).await {
        assert_eq!(answer.unwrap()["body"], large.as_str());
    }
    let through_the_pipe = bob.received();
    assert_eq!(through_the_pipe.len(), 21);
    for home in [&alice, &bob] {
        assert_eq!(home.sent_the_usual_way(), 0, "a packet left another way");
        let line = home.line();
        for endpoint in [&line.calls, &line.answers] {
            assert!(endpoint.bound_sockets().is_empty());
            assert_eq!(endpoint.id(), home.node.endpoint.id());
        }
    }
    alice.stop().await;
    bob.stop().await;

    // The same call between Homes without a pipe. Both owners' Homes keep the
    // same about it: the answer with the record of the call, and the request.
    let (alice, bob) = (home(0x31, None).await, home(0x32, None).await);
    alice.learns_the_address_of(&bob).await;
    assert_eq!(alice.sends(&bob, "hello").await.unwrap(), answer);
    assert!(alice.sent_the_usual_way() > 0);
    assert_eq!(bob.received(), through_the_pipe[..1]);
    let sender = &through_the_pipe[0]["_runtime_invocation"]["carrier"]["source_endpoint_did"];
    assert_eq!(sender, alice.did.as_str());
    alice.stop().await;
    bob.stop().await;
}

/// Both owners have to want it. Falsifier: open a pipe without the switch, and
/// Bob's Home has one that he never asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_whose_owner_did_not_switch_it_on_is_called_the_usual_way() {
    let (_place, folder) = pipes();
    for (seed, hers, his) in [(0x33, true, false), (0x35, false, true)] {
        let alice = home(seed, hers.then_some(folder.as_path())).await;
        let bob = home(seed + 1, his.then_some(folder.as_path())).await;
        assert_eq!(alice.node.same_computer.is_some(), hers);
        assert_eq!(bob.node.same_computer.is_some(), his);
        assert!(unreachable(&alice.sends(&bob, "no way").await));
        alice.learns_the_address_of(&bob).await;
        alice.sends(&bob, "the usual way").await.unwrap();
        assert!(alice.sent_the_usual_way() > 0);
        alice.stop().await;
        bob.stop().await;
    }
}

/// An installed Home has a second process, which runs the apps from a folder of
/// its own. The owner sets the switch in the first one's. Falsifier: read the
/// switch in the folder that `Line::open` is given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owners_switch_also_counts_for_the_process_that_runs_apps() {
    let (_place, folder) = pipes();
    let on = Some(folder.as_path());
    let owners = tempfile::tempdir().unwrap();
    let started_by_home = crate::api::gateway::set_test_home_launch_auth_data_dir(owners.path());
    let off = home(0x41, on).await;
    assert!(off.node.same_computer.is_none(), "the owner set no switch");
    off.stop().await;
    let line = format!("{SWITCH} = {:?}\n", folder.display().to_string());
    std::fs::write(owners.path().join("config.toml"), line).unwrap();
    let apps = home(0x41, None).await;
    drop(started_by_home);

    let bob = home(0x42, on).await;
    apps.learns_the_address_of(&bob).await;
    apps.sends(&bob, "from the process that runs apps")
        .await
        .unwrap();
    assert_eq!(apps.sent_the_usual_way(), 0, "the call left another way");
    assert_eq!(bob.received().len(), 1);
    apps.stop().await;
    bob.stop().await;
}

/// A program that has the name of Bob's pipe gets sealed packets, and Alice's
/// Home does not try another way. Falsifiers: let `dial` answer None when the
/// peer does not answer, and the message leaves the usual way. Write the own key
/// at the start of a pipe, and the program knows who calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_with_the_name_of_a_pipe_learns_nothing_and_answers_nobody() {
    let (_place, folder) = pipes();
    let on = Some(folder.as_path());
    let (alice, bob) = (home(0x37, on).await, home(0x38, None).await);
    alice.learns_the_address_of(&bob).await;
    let secret = "a message that only Bob may read";

    let listening = listen_at(&own_pipe(&folder, &bob));
    assert!(unreachable(&alice.sends(&bob, secret).await));
    assert_eq!(
        alice.sent_the_usual_way(),
        0,
        "the message left another way"
    );

    // Another real Home behind that name does not become Bob either.
    std::fs::remove_file(own_pipe(&folder, &bob)).unwrap();
    let carol = home(0x39, on).await;
    std::fs::rename(own_pipe(&folder, &carol), own_pipe(&folder, &bob)).unwrap();
    alice.learns_the_address_of(&bob).await;
    assert!(unreachable(&alice.sends(&bob, secret).await));
    assert!(carol.received().is_empty() && bob.received().is_empty());
    assert_eq!(alice.sent_the_usual_way(), 0);

    learned_nothing(listening, &alice, secret).await;
    alice.stop().await;
    carol.stop().await;
    bob.stop().await;
}

/// Falsifier: read one pipe after the other in `accept`, and a writer that stops
/// in the middle of a packet holds up everybody behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rubbish_in_a_pipe_disturbs_nobody_else() {
    let (_place, folder) = pipes();
    let on = Some(folder.as_path());
    let (alice, bob) = (home(0x3e, on).await, home(0x3f, on).await);
    let mut open = Vec::new();
    for arrived in [1, 2] {
        let mut pipe = UnixStream::connect(own_pipe(&folder, &bob)).await.unwrap();
        for packet in [&[][..], &[1, 2, 3], &[0xff; 1200], &[0; 65_535]] {
            let length = u16::try_from(packet.len()).unwrap();
            pipe.write_u16(length).await.unwrap();
            pipe.write_all(packet).await.unwrap();
        }
        // It stays open in the middle of a packet.
        pipe.write_all(&[9, 9, 9]).await.unwrap();
        open.push(pipe);
        alice.sends(&bob, "still here").await.unwrap();
        assert_eq!(bob.received().len(), arrived);
    }
    alice.stop().await;
    bob.stop().await;
}

/// Falsifiers: leave the file of a pipe behind in `close`; do not ask whether
/// somebody answers, and the second program takes the pipe of the first; keep a stale file, and a Home that
/// crashed has no pipe any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pipe_lives_as_long_as_its_home_and_has_one_owner() {
    let (_place, folder) = pipes();
    let on = Some(folder.as_path());
    let (alice, bob) = (home(0x3a, on).await, home(0x3b, on).await);
    let pipe = own_pipe(&folder, &bob);
    alice.sends(&bob, "one").await.unwrap();

    // Another program with Bob's key runs without a pipe, and Bob keeps his.
    let twin = home(0x3b, on).await;
    assert!(twin.node.same_computer.is_none());
    twin.stop().await;
    alice.sends(&bob, "two").await.unwrap();
    assert_eq!(bob.received().len(), 2);

    bob.stop().await;
    assert!(!pipe.exists(), "the pipe outlives its Home");
    // A Home that crashed leaves its file. Nobody answers there, so it is as if
    // there were none, and the next start with the switch has its pipe again.
    drop(UnixListener::bind(&pipe).unwrap());
    assert!(pipe.exists());
    let bob = home(0x3b, None).await;
    alice.learns_the_address_of(&bob).await;
    alice.sends(&bob, "the usual way").await.unwrap();
    assert!(alice.sent_the_usual_way() > 0);
    bob.stop().await;
    let bob = home(0x3b, on).await;
    alice.sends(&bob, "after his Home came back").await.unwrap();
    assert_eq!(bob.received().len(), 1);
    alice.stop().await;
    bob.stop().await;
    let left: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
    assert!(left.is_empty(), "Homes that ended leave files: {left:?}");
}

/// Bob's Home is killed while Alice waits for its answer. Falsifiers: end no
/// connection in `ask` when its pipe ends, and Alice waits half a minute; answer
/// calls with the endpoint that also makes them, and her Home sends every later
/// call to the pipe by which Bob's Home called before it was killed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_that_ends_in_the_middle_of_a_call_is_known_to_be_gone_at_once() {
    let (_place, folder) = pipes();
    let on = Some(folder.as_path());
    let (alice, bob) = (home(0x43, on).await, home(0x44, on).await);
    bob.sends(&alice, "before").await.unwrap();
    let waited = async {
        let began = std::time::Instant::now();
        let ended = alice.sends(&bob, NO_ANSWER).await;
        (ended, began.elapsed())
    };
    let killed = async {
        let arrives = async {
            while bob.received().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let arrived = tokio::time::timeout(Duration::from_secs(10), arrives).await;
        bob.loses_its_pipes();
        arrived
    };
    let ((ended, waited), arrived) = tokio::join!(waited, killed);
    assert!(arrived.is_ok(), "Bob's Home got no message: {ended:?}");
    // Bob's Home had the message, so nobody says that it did not arrive.
    assert!(ended.is_err() && !unreachable(&ended), "{ended:?}");
    assert!(waited < Duration::from_secs(10), "known after {waited:?}");
    assert!(unreachable(&alice.sends(&bob, "is he there?").await));
    bob.stop().await;

    let bob = home(0x44, on).await;
    bob.sends(&alice, "I am back").await.unwrap();
    alice.sends(&bob, "he is back").await.unwrap();
    assert_eq!(bob.received().len(), 1);
    assert_eq!(alice.sent_the_usual_way(), 0);
    alice.stop().await;
    bob.stop().await;
}

/// A call can be given up while it waits, for example because the second
/// connection was quicker. Falsifier: close what never proved a key only after an
/// answer, and the way to that program stays open as long as Alice's Home runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_is_given_up_leaves_no_way_open() {
    let (_place, folder) = pipes();
    let (alice, bob) = (home(0x47, Some(&folder)).await, home(0x48, None).await);
    let listening = listen_at(&own_pipe(&folder, &bob));
    let line = alice.line();
    let called = tokio::time::timeout(Duration::from_secs(1), line.dial(bob.key(), 60));
    assert!(called.await.is_err(), "somebody answered");
    assert_eq!(line.ways.open().len(), 0, "the way stays open");
    learned_nothing(listening, &alice, "no secret was sent").await;
    alice.stop().await;
    bob.stop().await;
}

/// Falsifier: let the first of two calls that ends close the way that both ask,
/// and the other one never hears Bob's Home.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_ends_early_does_not_take_the_way_from_another_one() {
    let ((_hers, hers), (_his, his)) = (pipes(), pipes());
    let (alice, bob) = (home(0x49, Some(&hers)).await, home(0x4a, Some(&his)).await);
    // Bob's Home is slow: it hears nothing until the first call is over.
    let (may, wait) = tokio::sync::watch::channel(false);
    pass_on_at(&own_pipe(&hers, &bob), own_pipe(&his, &bob), wait);
    let line = alice.line();
    let short = async {
        let ended = line.dial(bob.key(), 1).await;
        may.send(true).unwrap();
        ended
    };
    let (short, long) = tokio::join!(short, line.dial(bob.key(), 20));
    assert!(short.unwrap().is_err(), "nobody could answer it");
    let client = long.unwrap().expect("the other call lost its way");
    assert_eq!(client.conn.remote_id(), bob.key());
    assert_eq!(line.ways.open().len(), 1);
    alice.stop().await;
    bob.stop().await;
}

/// Another account can use Bob's name in a folder of its own. Falsifiers: ask
/// only the first pipe with the name, and that program keeps Alice from Bob; let
/// `dial_others` give an error in place of None, or wait as long as the call may
/// take, and it keeps her from him when he is elsewhere; do not ask the system in
/// `way_to` whose program it is, and a pipe counts in a folder of another account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn among_the_pipes_of_other_accounts_only_the_one_that_proves_the_key_counts() {
    // The usual folder for such files on a Mac has too long a name for a pipe
    // that is so far down in it.
    let place = tempfile::tempdir_in("/tmp").unwrap();
    // Two places, so that Alice does not find Bob's pipe in her own folder.
    let at = |name: &str| {
        let place = place.path().join(name);
        std::fs::create_dir(&place).unwrap();
        Place::Common(place)
    };
    let (hers, his) = (at("a"), at("b"));
    let alice = start(0x45, "", Some(hers.clone())).await;
    let bob = start(0x46, "", Some(his.clone())).await;
    let account = geteuid().as_raw();
    let folder = his.own_folder();
    let bobs = own_pipe(&folder, &bob);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().mode() & 0o777;
    assert_eq!((mode(&folder), mode(&bobs)), (0o711, 0o666));

    let taken = place.path().join("taken");
    let listening = listen_at(&taken);
    let pipes = vec![(taken.clone(), account), (bobs.clone(), account)];
    let line = alice.line();
    let client = line.dial_others(bob.key(), pipes, 5).await.unwrap();
    assert_eq!(client.conn.remote_id(), bob.key());
    assert_eq!(line.ways.open().len(), 1, "the wrong way stays open");
    learned_nothing(listening, &alice, "no secret was sent").await;
    drop(client);

    // That way to Bob is still open. He answers there, and it proves nothing about
    // the program that was asked.
    std::fs::remove_file(&taken).unwrap();
    let _listening = listen_at(&taken);
    let asked = || vec![(taken.clone(), account)];
    let client = line.dial_others(bob.key(), asked(), 5).await.unwrap();
    assert_eq!(client.conn.remote_id(), bob.key());
    assert_eq!(line.ways.open().len(), 1, "the wrong way stays open");
    drop(client);

    // Only the program that is not Bob is there, and it says nothing. It has two
    // seconds, and then the usual way is taken.
    line.ways.open().clear();
    std::fs::remove_file(&taken).unwrap();
    let listening = listen_at(&taken);
    let began = std::time::Instant::now();
    let nobody = line.dial_others(bob.key(), asked(), 60);
    assert!(nobody.await.is_none());
    let waited = began.elapsed().as_secs();
    assert!((OTHERS_WAIT_SECS..10).contains(&waited), "{waited} seconds");
    learned_nothing(listening, &alice, "no secret was sent").await;

    // Bob's own pipe does not count where the folder is another account's.
    let other = line.dial_others(bob.key(), vec![(bobs, account + 1)], 5);
    assert!(other.await.is_none() && line.dial(bob.key(), 5).await.is_none());
    alice.learns_the_address_of(&bob).await;
    alice.sends(&bob, "the usual way").await.unwrap();
    assert!(alice.sent_the_usual_way() > 0);
    alice.stop().await;
    bob.stop().await;
}

/// Falsifiers: believe the number in the name of a folder, or take a folder that
/// others can write into.
#[test]
fn a_folder_belongs_to_the_account_in_its_name() {
    let place = tempfile::tempdir().unwrap();
    let account = geteuid().as_raw();
    let named = |name: String| place.path().join(name);
    let common = Place::Common(place.path().into());
    let own = make_folder(&common).unwrap();
    assert_eq!(own, named(folder_of(account)));
    assert_eq!(account_of(&own), Some(account));
    let found = |own| pipes_of_others(place.path(), "x", own).unwrap();
    assert_eq!(found(account), []);
    assert_eq!(found(account + 1), [(own.join("x"), account)]);
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o733)).unwrap();
    assert_eq!(account_of(&own), None);
    make_folder(&common).unwrap();
    assert_eq!(std::fs::metadata(&own).unwrap().mode() & 0o777, 0o711);

    for wrong in [
        folder_of(account + 1),
        format!("{FOLDER}0{account}"),
        format!("{FOLDER}+{account}"),
        FOLDER.into(),
    ] {
        std::fs::create_dir(named(wrong.clone())).unwrap();
        assert_eq!(account_of(&named(wrong.clone())), None, "{wrong}");
    }
    std::fs::rename(&own, named("moved".into())).unwrap();
    std::os::unix::fs::symlink(named("moved".into()), &own).unwrap();
    assert_eq!(account_of(&own), None);
    assert!(make_folder(&common).is_err());
}

/// Falsifier: accept a folder that others can use, and another account can
/// put its own pipe there.
#[tokio::test]
async fn the_pipe_is_on_until_the_owner_switches_it_off_and_the_folder_is_private() {
    let data = tempfile::tempdir().unwrap();
    let chosen = |text: &str| {
        std::fs::write(data.path().join("config.toml"), text).unwrap();
        chosen_place(data.path(), Some(Place::usual()))
    };
    let usual = Some(Place::Common("/tmp".into()));
    assert_eq!(chosen_place(data.path(), usual.clone()).unwrap(), usual);
    assert_eq!(chosen("dev_mode = true").unwrap(), usual);
    assert_eq!(chosen("same_computer_pipe = false").unwrap(), None);
    assert_eq!(chosen("same_computer_pipe = true").unwrap(), usual);
    let named = chosen("same_computer_pipe = '/some/where'").unwrap();
    assert_eq!(named, Some(Place::Named("/some/where".into())));
    for wrong in ["'yes'", "1", "''", "['/some/where']"] {
        assert!(chosen(&format!("same_computer_pipe = {wrong}")).is_err());
    }

    let folder = data.path().join("a/b");
    make_folder(&Place::Named(folder.clone())).unwrap();
    make_folder(&Place::Named(folder.clone())).unwrap();
    for (mode, good) in [
        (0o700, true),
        (0o750, false),
        (0o701, false),
        (0o777, false),
    ] {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(
            make_folder(&Place::Named(folder.clone())).is_ok(),
            good,
            "{mode:o}"
        );
    }
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = data.path().join("link");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    assert!(make_folder(&Place::Named(link)).is_err());

    // A Home whose pipe cannot be opened runs, and has none.
    let file = data.path().join("file");
    std::fs::write(&file, "").unwrap();
    let home = home(0x3d, Some(&file)).await;
    assert!(home.node.same_computer.is_none());
    home.stop().await;
}
