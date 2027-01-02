//! The start of a household, and the only part that can have system rights.
//!
//! It makes the places ready, starts the door and one keeper for each place,
//! and gives its own rights up. Only then does it tell the others what to do,
//! so nobody can reach a page while a program here still has system rights.
//! After that it waits, and when it ends, all the others end too.

use crate::account::{has_system_rights, Account};
use crate::closed::random;
use crate::door::{self, DoorOrders, DoorReady};
use crate::folder::{self, Folder};
use crate::home::Homes;
use crate::place::{self, KeeperOrders};
use crate::record::{Record, MAX_PLACES};
use anyhow::{bail, ensure, Context as _, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

/// Longer than a keeper gives a Home to stop.
const ALL_STOP_IN: Duration = Duration::from_secs(40);
const MAX_LINE: usize = 64 * 1024;
const HOMES_FROM: u16 = 20;

/// The addresses of a household: one for the door, and two for each place.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Ports(pub u16);

impl Ports {
    pub fn new(first: u16) -> Result<Self> {
        let last = first.checked_add(HOMES_FROM + u16::from(MAX_PLACES));
        ensure!(
            first >= 1024 && last.is_some(),
            "choose a --port from 1024 to {}",
            u16::MAX - HOMES_FROM - u16::from(MAX_PLACES)
        );
        Ok(Self(first))
    }

    pub fn door(self) -> u16 {
        self.0
    }

    /// The keeper's page.
    pub fn place(self, place: u8) -> u16 {
        self.0 + u16::from(place)
    }

    /// That person's own Home.
    pub fn home(self, place: u8) -> u16 {
        self.0 + HOMES_FROM + u16::from(place)
    }

    pub fn address(self, port: u16) -> String {
        format!("http://localhost:{port}/")
    }
}

pub struct Options {
    pub folder: PathBuf,
    pub places: u8,
    pub ports: Ports,
    pub first_account: u32,
    /// This program and the words before `door` and `keep`.
    pub program: Vec<OsString>,
}

/// One of the programs that the start runs, waiting for its orders.
struct Part {
    name: String,
    child: Child,
    /// The part stops when this pipe closes, also when the start is killed.
    orders: ChildStdin,
    answer: BufReader<ChildStdout>,
}

impl Part {
    fn new(name: String, word: &str, options: &Options, account: Option<Account>) -> Result<Self> {
        let mut command = std::process::Command::new(&options.program[0]);
        command.args(&options.program[1..]).arg(word);
        if let Some(account) = account {
            // Nothing of the system's own surroundings goes along.
            command.env_clear().current_dir("/");
            for name in ["PATH", "LANG", "LC_ALL", "RUST_LOG", "ELASTOS_FIXED_HOST"] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
            account.runs(&mut command);
        }
        let mut child = Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("{name} did not start"))?;
        Ok(Self {
            orders: child.stdin.take().context("no way to give orders")?,
            answer: BufReader::new(child.stdout.take().context("no way to hear an answer")?),
            child,
            name,
        })
    }

    async fn begin<T: DeserializeOwned>(&mut self, orders: &impl Serialize) -> Result<T> {
        let mut line = zeroize::Zeroizing::new(serde_json::to_vec(orders)?);
        line.push(b'\n');
        self.orders.write_all(&line).await?;
        read_json(&mut self.answer)
            .await
            .with_context(|| format!("{} did not get ready", self.name))
    }
}

/// Runs a household until it is told to stop. `tell` says something to the
/// person at the terminal.
pub async fn run(options: Options, homes: &dyn Homes, tell: impl Fn(String)) -> Result<()> {
    let mut options = options;
    let folder = Folder(options.folder.clone());
    let first = has_system_rights().then_some(options.first_account);
    // A later start may name fewer places than there are.
    let record = folder.record().join("household.json");
    if let Some(record) = folder::read::<Record>(&record)? {
        options.places = options.places.max(record.check()?.places());
    }
    ensure!(
        (1..=MAX_PLACES).contains(&options.places),
        "a household has 1 to {MAX_PLACES} places"
    );
    let account = |place: u8| first.map(|first| Account::of_place(first, place));
    if let Some(first) = first {
        Account::of_the_door(first).is_free()?;
        for place in 1..=options.places {
            Account::of_place(first, place).is_free()?;
        }
    }
    folder.prepare(options.places, first)?;
    let _only_one = lock(&folder)?;
    if first.is_some() {
        options.program[0] = homes.share_program(&folder.program())?.into();
    }

    let mut stop = Stop::new()?;
    let door_account = first.map(Account::of_the_door);
    let mut door = Part::new("the door".into(), "door", &options, door_account)?;
    let mut keepers = Vec::new();
    for place in 1..=options.places {
        let name = format!("the keeper of place {place}");
        keepers.push(Part::new(name, "keep", &options, account(place))?);
    }
    // Every program that needs an account of its own is running. From here on
    // nothing asks for the rights of the system, whoever comes later.
    if let Some(account) = door_account {
        account.becomes()?;
        tell("The rights of the system are given up. This start cannot take them back.".into());
    }

    let secrets: Vec<String> = (1..=options.places)
        .map(|_| hex::encode(random::<32>()))
        .collect();
    let orders = DoorOrders {
        folder: options.folder.clone(),
        ports: options.ports,
        places: options.places,
        secrets: secrets.clone(),
        account: door_account,
    };
    let ready = door.begin::<DoorReady>(&orders).await?;
    for ((place, keeper), secret) in (1..=options.places).zip(&mut keepers).zip(secrets) {
        let orders = KeeperOrders {
            folder: options.folder.clone(),
            ports: options.ports,
            place,
            secret,
            account: account(place),
        };
        keeper.begin::<()>(&orders).await?;
    }
    let address = options.ports.address(options.ports.door());
    match ready.setup_code {
        Some(code) => tell(format!(
            "Nobody lives here yet. Open {address} and enter this setup code:\n\n    {code}\n\nThe code invites people. It opens nobody's space, and its power ends with the setup."
        )),
        None => tell(format!("The household is open at {address}")),
    }
    tell("Press Ctrl+C to stop it.".into());

    keepers.push(door);
    wait(&mut keepers, &mut stop).await;
    finish(keepers).await
}

/// Until the person says stop. A part that ends by itself is only told: the
/// Homes of the others go on.
async fn wait(parts: &mut Vec<Part>, stop: &mut Stop) {
    while !parts.is_empty() {
        let ends = parts.iter_mut().map(|part| Box::pin(part.child.wait()));
        let ended = tokio::select! {
            () = stop.asked() => return,
            (status, at, _) = futures_util::future::select_all(ends) => (status, at),
        };
        let part = parts.remove(ended.1);
        eprintln!(
            "household: {} stopped ({:?}). Stop the household and start it again.",
            part.name, ended.0
        );
    }
}

async fn finish(parts: Vec<Part>) -> Result<()> {
    let mut left = Vec::new();
    // Closing the pipes says stop to all of them at the same time.
    let ending: Vec<_> = parts
        .into_iter()
        .map(
            |Part {
                 name,
                 child,
                 orders,
                 answer,
             }| {
                drop(orders);
                (name, child, answer)
            },
        )
        .collect();
    let limit = tokio::time::Instant::now() + ALL_STOP_IN;
    for (name, mut child, _answer) in ending {
        if tokio::time::timeout_at(limit, child.wait()).await.is_err() {
            left.push(name);
        }
    }
    ensure!(left.is_empty(), "still running: {}", left.join(", "));
    Ok(())
}

/// Ctrl+C, or the system's own request to stop.
struct Stop {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

impl Stop {
    fn new() -> Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn asked(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}

/// One start for each household.
fn lock(folder: &Folder) -> Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(false).write(true);
    let file = options.open(folder.0.join("start.lock"))?;
    if let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
        bail!("this household is running already");
    }
    Ok(file)
}

// -- the programs that the start runs -------------------------------------

/// `door`: the program behind the household's page.
pub async fn door_program() -> Result<()> {
    let (orders, stop) = orders::<DoorOrders>().await?;
    door::run(orders, tell_start, stop).await
}

/// `keep`: the program that looks after one place.
pub async fn keeper_program(homes: Arc<dyn Homes>) -> Result<()> {
    let (orders, stop) = orders::<KeeperOrders>().await?;
    place::run(orders, homes, tell_start, stop).await
}

fn tell_start(ready: impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(&ready)?;
    line.push(b'\n');
    let mut out = std::io::stdout().lock();
    out.write_all(&line)?;
    out.flush()?;
    Ok(())
}

/// Reads the orders, and turns the end of the start into a stop.
async fn orders<T: DeserializeOwned>() -> Result<(T, watch::Receiver<bool>)> {
    let pipe = std::io::stdin().as_fd().try_clone_to_owned()?;
    let pipe = tokio::net::unix::pipe::Receiver::from_owned_fd(pipe)
        .context("only `household start` starts this program")?;
    let mut pipe = BufReader::new(pipe);
    let orders = read_json(&mut pipe).await?;
    let mut asked = Stop::new()?;
    let (stop, stopped) = watch::channel(false);
    tokio::spawn(async move {
        let mut rest = Vec::new();
        tokio::select! {
            // Nothing more is said, so this ends with the start.
            _ = pipe.read_until(b'\n', &mut rest) => {}
            () = asked.asked() => {}
        }
        let _ = stop.send(true);
    });
    Ok((orders, stopped))
}

/// The first line that is what we wait for. Another part of the program may
/// have said something before.
async fn read_json<T: DeserializeOwned>(from: &mut BufReader<impl AsyncRead + Unpin>) -> Result<T> {
    let mut read = 0;
    loop {
        let mut line = zeroize::Zeroizing::new(Vec::new());
        let length = from.read_until(b'\n', &mut line).await?;
        read += length;
        ensure!(length > 0 && read <= MAX_LINE, "it ended without a word");
        if let Ok(value) = serde_json::from_slice(&line) {
            return Ok(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_parts_have_the_same_address() {
        let ports = Ports::new(8100).unwrap();
        let mut all = vec![ports.door()];
        all.extend((1..=MAX_PLACES).flat_map(|place| [ports.place(place), ports.home(place)]));
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), count);
        assert!(Ports::new(80).is_err());
        assert!(Ports::new(65530).is_err());
        assert_eq!(ports.address(ports.place(2)), "http://localhost:8102/");
    }

    #[tokio::test]
    async fn orders_are_found_after_other_words_and_a_silent_end_is_told() {
        let mut said = BufReader::new(&b"ElastOS 3\n{\"setup_code\":null}\n"[..]);
        let ready: DoorReady = read_json(&mut said).await.unwrap();
        assert!(ready.setup_code.is_none());
        let mut silent = BufReader::new(&b"thread panicked\n"[..]);
        let error = read_json::<DoorReady>(&mut silent).await.err().unwrap();
        assert!(error.to_string().contains("without a word"), "{error}");
    }

    #[test]
    fn a_household_starts_once_at_a_time() {
        let base = tempfile::tempdir().unwrap();
        let folder = Folder(base.path().to_owned());
        let first = lock(&folder).unwrap();
        assert!(lock(&folder).is_err());
        drop(first);
        lock(&folder).unwrap();
    }
}
