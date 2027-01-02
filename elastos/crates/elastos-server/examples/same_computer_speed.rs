//! How long one Home's call to another takes on this computer, through its pipe
//! and through the usual connection.
//!
//! `bash examples/same-computer/speed.sh`, which builds it optimised. It is no
//! release build: an example carries Home's test parts, and those refuse one.
//!
//! Two programs, each with the connection of a Home, a key of its own and a
//! folder of its own. One calls the other as an app's message does, from the
//! moment the message has passed the checks of the sender's Home until the answer
//! is back. The apps, the contacts and the inbox are not in this measurement.
//! They are the same whichever way the call takes.
//!
//! The last row is no way that Home has: the same bytes through a bare pipe,
//! where nobody seals anything and nobody proves who they are.
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use elastos_runtime::provider::{
    Provider, ProviderCarrierRoute, ProviderError, ProviderInvocation, ProviderInvocationTransport,
    ProviderRegistry, ProviderTransfer, ResourceRequest, ResourceResponse,
};
use elastos_server::carrier::{
    start_carrier_node_with_registry_bound, CarrierNode, CarrierProviderInvoker,
};
use futures_util::future::try_join_all;
use serde_json::{json, Value};

const TARGET: &str = "collaboration-direct";
const ROUNDS: usize = 5;
const SHORT: usize = 100;
const LARGEST: usize = 32 * 1024;
const AT_ONCE: usize = 32;

/// How the caller comes to the other Home.
#[derive(Clone, PartialEq)]
enum Way {
    Pipe(PathBuf),
    /// Its address is known.
    Known,
    /// Only its key is known, and the Homes look for each other nearby.
    Found,
}

impl Way {
    fn folder(&self) -> Option<&Path> {
        match self {
            Self::Pipe(folder) => Some(folder),
            _ => None,
        }
    }
}

/// Takes a message and says so.
struct Inbox;

#[async_trait::async_trait]
impl Provider for Inbox {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw calls only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        Vec::new()
    }
    fn name(&self) -> &'static str {
        "speed-inbox"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        Ok(json!({"status": "ok", "bytes": request["body"].as_str().map(str::len)}))
    }
}

struct Home {
    _data: tempfile::TempDir,
    registry: Arc<ProviderRegistry>,
    _node: CarrierNode,
    did: String,
    ticket: String,
}

async fn home(way: &Way) -> Result<Home> {
    let data = tempfile::tempdir()?;
    let pipe = way.folder().map_or("false".into(), |folder| {
        format!("{:?}", folder.display().to_string())
    });
    let line = format!("same_computer_pipe = {pipe}\n");
    std::fs::write(data.path().join("config.toml"), line)?;
    let looks = if *way == Way::Found { "1" } else { "0" };
    std::env::set_var("ELASTOS_CARRIER_MDNS", looks);
    let (key, did) = elastos_identity::derive_did(&rand::random());
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider(TARGET, Arc::new(Inbox))
        .await?;
    let weak = Arc::downgrade(&registry);
    let node = start_carrier_node_with_registry_bound(
        &key,
        &did,
        data.path().into(),
        Some(weak.clone()),
        Some("0.0.0.0:0".parse()?),
        &[],
    )
    .await?;
    let ticket = json!({"topic": null, "endpoints": [node.endpoint.addr()]});
    let invoker = CarrierProviderInvoker::with_carrier_node_and_registry(&node, weak);
    registry.set_carrier_invoker(Arc::new(invoker)).await;
    Ok(Home {
        _data: data,
        registry,
        _node: node,
        did,
        ticket: data_encoding::BASE32_NOPAD
            .encode(&serde_json::to_vec(&ticket)?)
            .to_ascii_lowercase(),
    })
}

async fn call(from: &ProviderRegistry, to: &str, body: &str) -> Result<Duration> {
    let invocation = ProviderInvocation {
        source: TARGET.into(),
        target: TARGET.into(),
        op: "app_deliver".into(),
        request: json!({"op": "app_deliver", "message_id": "speed", "body": body}),
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
            peer_did: to.into(),
            timeout_ms: Some(20_000),
            reply_wait_ms: Some(30_000),
        }),
    };
    let began = Instant::now();
    let answer = from.invoke_provider(invocation).await?;
    let took = began.elapsed();
    anyhow::ensure!(answer["bytes"] == body.len(), "a wrong answer: {answer}");
    Ok(took)
}

/// A pipe and nothing else. One connection for each message, ended by its two
/// sides.
#[cfg(unix)]
mod bare {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::{UnixListener, UnixStream};

    pub fn answer(path: &Path) -> Result<()> {
        let listener = UnixListener::bind(path)?;
        tokio::spawn(async move {
            while let Ok((mut pipe, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut body = Vec::new();
                    pipe.read_to_end(&mut body).await?;
                    pipe.write_u64(body.len() as u64).await
                });
            }
        });
        Ok(())
    }

    pub async fn call(path: &Path, body: &str) -> Result<Duration> {
        let began = Instant::now();
        let mut pipe = UnixStream::connect(path).await?;
        pipe.write_all(body.as_bytes()).await?;
        pipe.shutdown().await?;
        let told = pipe.read_u64().await?;
        let took = began.elapsed();
        anyhow::ensure!(told == body.len() as u64, "a wrong answer: {told}");
        Ok(took)
    }
}

#[cfg(not(unix))]
mod bare {
    use super::*;
    pub fn answer(_: &Path) -> Result<()> {
        Ok(())
    }
    pub async fn call(_: &Path, _: &str) -> Result<Duration> {
        anyhow::bail!("there are no such pipes here")
    }
}

/// The other Home, in a program of its own that ends with its input.
struct Other(Child, Value);

impl Other {
    fn start(way: &Way) -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(match way {
                Way::Found => "--other-home-nearby",
                _ => "--other-home",
            })
            .args(way.folder())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        let out = child.stdout.take().context("no output")?;
        BufReader::new(out).read_line(&mut line)?;
        let told = serde_json::from_str(&line).context("the other Home did not start")?;
        Ok(Self(child, told))
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

async fn other_home(way: Way) -> Result<()> {
    let home = home(&way).await?;
    if let Some(folder) = way.folder() {
        let _ = std::fs::remove_file(folder.join("bare"));
        bare::answer(&folder.join("bare"))?;
    }
    println!("{}", json!({"did": home.did, "ticket": home.ticket}));
    std::io::stdout().flush()?;
    tokio::task::spawn_blocking(|| std::io::copy(&mut std::io::stdin(), &mut std::io::sink()))
        .await??;
    Ok(())
}

#[derive(Default)]
struct Times {
    /// The first call, which also makes the connection.
    first: Vec<Duration>,
    short: Vec<Duration>,
    largest: Vec<Duration>,
    /// Some of the largest messages at once, as megabytes in a second.
    at_once: Vec<f64>,
}

impl Times {
    async fn add<F>(&mut self, call: impl Fn(String) -> F) -> Result<()>
    where
        F: std::future::Future<Output = Result<Duration>>,
    {
        let (short, largest) = ("x".repeat(SHORT), "x".repeat(LARGEST));
        for _ in 0..1000 {
            self.short.push(call(short.clone()).await?);
        }
        for _ in 0..300 {
            self.largest.push(call(largest.clone()).await?);
        }
        for _ in 0..10 {
            let bodies = vec![largest.clone(); AT_ONCE];
            let began = Instant::now();
            try_join_all(bodies.into_iter().map(&call)).await?;
            let megabytes = (AT_ONCE * LARGEST) as f64 / 1e6;
            self.at_once.push(megabytes / began.elapsed().as_secs_f64());
        }
        Ok(())
    }

    fn row(mut self, name: &str) {
        // The middle value, and the one that 95 of 100 stay under.
        let middle = |times: &mut Vec<Duration>| {
            times.sort();
            let last = times.len().checked_sub(1)?;
            let micros = |part: usize| times[last * part / 100].as_micros();
            Some(format!("{} ({})", micros(50), micros(95)))
        };
        let none = || "-".to_string();
        let first = middle(&mut self.first).unwrap_or_else(none);
        let short = middle(&mut self.short).unwrap_or_else(none);
        let largest = middle(&mut self.largest).unwrap_or_else(none);
        self.at_once.sort_by(f64::total_cmp);
        let at_once = self.at_once.get(self.at_once.len() / 2);
        let at_once = at_once.map_or_else(none, |speed| format!("{speed:.0}"));
        println!("| {name} | {first} | {short} | {largest} | {at_once} |");
    }
}

async fn measure(way: &Way, times: &mut Times, bare: &mut Times) -> Result<()> {
    let (own, other) = (home(way).await?, Other::start(way)?);
    let did = other.1["did"].as_str().context("no name")?;
    if *way == Way::Known {
        let ticket = other.1["ticket"].as_str().context("no address")?;
        own.registry
            .remember_carrier_peer_ticket(did, ticket)
            .await?;
    }
    let first = call(&own.registry, did, "x").await;
    if *way == Way::Found {
        match first {
            Ok(took) => times.first.push(took),
            Err(error) => eprintln!("the other Home was not found nearby: {error}"),
        }
        return Ok(());
    }
    times.first.push(first?);
    let registry = &own.registry;
    times
        .add(|body| async move { call(registry, did, &body).await })
        .await?;
    if let (Some(folder), true) = (way.folder(), cfg!(unix)) {
        let path = &folder.join("bare");
        bare.add(|body| async move { bare::call(path, &body).await })
            .await?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    elastos_server::tls_provider::install_process_provider()?;
    let words: Vec<String> = std::env::args().skip(1).collect();
    match words.first().map(String::as_str) {
        None => {}
        Some("--other-home-nearby") => return other_home(Way::Found).await,
        Some("--other-home") => {
            let folder = words.get(1).map(|folder| Way::Pipe(folder.into()));
            return other_home(folder.unwrap_or(Way::Known)).await;
        }
        Some(_) => anyhow::bail!("this program takes no words"),
    }
    let place = tempfile::tempdir()?;
    let pipe = Way::Pipe(place.path().join("p"));
    let mut times: [Times; 4] = Default::default();
    // In turns, so that a busy moment of this computer meets every way.
    for _ in 0..ROUNDS {
        let [through, known, found, bare] = &mut times;
        measure(&pipe, through, bare).await?;
        measure(&Way::Known, known, bare).await?;
        measure(&Way::Found, found, bare).await?;
    }
    let [through, known, found, bare] = times;
    println!("Microseconds: the middle value, and in brackets what 95 of 100 calls stay under.\n");
    println!(
        "| Way | first call | {SHORT} bytes | 32 KiB | {AT_ONCE} x 32 KiB at once, MB/s |\n|---|---|---|---|---|"
    );
    through.row("the pipe on this computer");
    known.row("the usual connection on this computer");
    found.row("the same, when the other Home must be found first");
    bare.row("a bare pipe, for comparison only");
    Ok(())
}
