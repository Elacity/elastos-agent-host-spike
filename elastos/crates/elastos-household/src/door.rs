//! The door of the household: the page that shows who lives here, the setup,
//! and the answers to the keepers.
//!
//! The door writes the record. It has no way into a place: it cannot read a
//! place's folder when places have accounts of their own, it holds no key, and
//! nothing on its page asks for a passphrase.

use crate::account::Account;
use crate::ask::{AboutPlace, Answer, Ask, Line, Neighbour};
use crate::code::Code;
use crate::folder::{self, Folder};
use crate::record::{Done, News, Person, Record, Stay};
use crate::start::Ports;
use crate::{now, web};
use anyhow::{ensure, Context as _, Result};
use axum::extract::State;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use subtle::ConstantTimeEq as _;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

/// What the start tells the door, once, over a pipe that nobody else reads.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoorOrders {
    pub folder: PathBuf,
    pub ports: Ports,
    pub places: u8,
    /// The secret of each place, from place 1 on.
    pub secrets: Vec<String>,
    /// The account of the door, when the start had system rights.
    pub account: Option<Account>,
}

/// What the door tells the start when it is ready.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoorReady {
    /// Nobody lives here yet: the code of a new setup, for the terminal.
    pub setup_code: Option<String>,
}

pub struct Door {
    folder: Folder,
    orders: DoorOrders,
    record: Mutex<Record>,
}

impl Door {
    /// Opens the household, or a new one, and answers with the setup code when
    /// nobody lives here.
    pub fn open(orders: DoorOrders) -> Result<(Arc<Self>, Option<Code>)> {
        let folder = Folder(orders.folder.clone());
        let path = folder.record().join("household.json");
        let mut record = match folder::read::<Record>(&path)? {
            Some(record) => record.check()?,
            None => Record::new(orders.places)?,
        };
        record.grow(orders.places)?;
        let code = record.start(now());
        folder::write(&path, &record)?;
        let door = Self {
            folder,
            orders,
            record: Mutex::new(record),
        };
        Ok((Arc::new(door), code))
    }

    fn record(&self) -> MutexGuard<'_, Record> {
        self.record.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the record on the disk first, and only then for everybody. A
    /// refused request changes it too: its number is used.
    fn change<T>(&self, change: impl FnOnce(&mut Record) -> Result<T>) -> Result<T> {
        let mut record = self.record();
        let mut next = record.clone();
        let result = change(&mut next);
        if next != *record {
            folder::write(&self.folder.record().join("household.json"), &next)?;
            *record = next;
        }
        result
    }

    // -- the page ---------------------------------------------------------

    fn state(&self) -> Value {
        let (record, now) = (self.record(), now());
        let first = record.first().map(|person| person.place);
        let row = |place: u8, name: &str, stay: Stay| {
            json!({
                "place": place,
                "name": name,
                "guest": stay == Stay::Guest,
                "address": self.orders.ports.address(self.orders.ports.place(place)),
            })
        };
        let people: Vec<Value> = record
            .people()
            .iter()
            .map(|person| {
                let mut shown = row(person.place, &person.name, person.stay);
                shown["first"] = json!(first == Some(person.place));
                shown["ends_at"] = json!(person.ends_at);
                shown
            })
            .collect();
        let invited: Vec<Value> = record
            .invitations(now)
            .map(|one| row(one.place, &one.name, one.stay))
            .collect();
        let news: Vec<Value> = record
            .news()
            .iter()
            .rev()
            .map(|entry| json!({"at": entry.at, "text": sentence(&record, &entry.news)}))
            .collect();
        json!({
            "own_accounts": self.orders.account.is_some(),
            "free": usize::from(record.places()) - people.len() - invited.len(),
            "setup_finished_at": record.setup_finished_at(),
            "waits_for_a_start": record.waits_for_a_start(),
            "people": people,
            "invited": invited,
            "news": news,
        })
    }

    pub fn pages(self: &Arc<Self>) -> Router {
        Router::new()
            .route(
                "/",
                get(|| async { web::page_file(web::HTML, include_str!("pages/door.html")) }),
            )
            .route(
                "/door.js",
                get(|| async { web::page_file(web::SCRIPT, include_str!("pages/door.js")) }),
            )
            .route(
                "/shared.js",
                get(|| async { web::page_file(web::SCRIPT, web::SHARED) }),
            )
            .route(
                "/household.css",
                get(|| async { web::page_file(web::STYLE, web::SHEET) }),
            )
            .route(
                "/api/state",
                get(|State(door): State<Arc<Self>>| async move { Json(door.state()) }),
            )
            .route("/api/setup/check", post(setup_check))
            .route("/api/setup/invite", post(setup_invite))
            .route("/api/setup/withdraw", post(setup_withdraw))
            .route("/api/setup/finish", post(setup_finish))
            .with_state(self.clone())
    }

    // -- the keepers ------------------------------------------------------

    /// The place whose keeper has this secret.
    fn place_of(&self, secret: &str) -> Option<u8> {
        let fits = |own: &String| bool::from(own.as_bytes().ct_eq(secret.as_bytes()));
        let at = self.orders.secrets.iter().position(fits)?;
        u8::try_from(at + 1).ok()
    }

    fn about(&self, place: u8) -> AboutPlace {
        let (record, now) = (self.record(), now());
        let person = record.person_at(place);
        let first = record.first().is_some_and(|first| first.place == place);
        // Only who may decide something about the others gets the list.
        let mut others = Vec::new();
        if first {
            let row = |person: &Person| Neighbour {
                place: person.place,
                name: person.name.clone(),
                stay: person.stay,
                ends_at: person.ends_at,
                invited: false,
            };
            others.extend(record.people().iter().filter(|p| p.place != place).map(row));
            others.extend(record.invitations(now).map(|one| Neighbour {
                place: one.place,
                name: one.name.clone(),
                stay: one.stay,
                ends_at: None,
                invited: true,
            }));
        }
        AboutPlace {
            person_id: person.map(|p| p.person_id.clone()),
            stay: person.map(|p| p.stay),
            ends_at: person.and_then(|p| p.ends_at),
            next_request: record.next_request(place),
            first,
            others,
        }
    }

    fn answer(&self, line: Line) -> Result<Answer> {
        let place = self
            .place_of(&line.secret)
            .context("somebody asked the door without a place")?;
        match line.ask {
            Ask::Place => Ok(Answer::Place(self.about(place))),
            Ask::Invitation { code } => {
                let record = self.record();
                let one = record.invitation(place, &Code::read(&code)?, now())?;
                Ok(Answer::Invitation {
                    name: one.name.clone(),
                    stay: one.stay,
                })
            }
            Ask::MoveIn {
                code,
                person_id,
                name,
                public_key,
            } => {
                let code = Code::read(&code)?;
                self.change(|record| {
                    record.move_in(place, &code, &person_id, &name, &public_key, now())
                })?;
                Ok(Answer::Done)
            }
            Ask::Request { signed } => Ok(
                match self.change(|record| record.ask(place, &signed, now()))? {
                    Done::Invited(place, code) => Answer::Invited {
                        place,
                        code: code.shown().to_string(),
                    },
                    Done::Settled => Answer::Done,
                },
            ),
        }
    }

    async fn meet(self: Arc<Self>, mut stream: UnixStream) -> Result<()> {
        let line: Line = crate::ask::read_line(&mut stream).await?;
        let answer = self.answer(line).unwrap_or_else(|error| {
            if let Some(said) = error.downcast_ref::<crate::Said>() {
                return Answer::Refused(said.0.clone());
            }
            eprintln!("household: {error:#}");
            Answer::Failed
        });
        crate::ask::write_line(&mut stream, &answer).await
    }

    async fn meet_keepers(
        self: Arc<Self>,
        listener: UnixListener,
        mut stop: watch::Receiver<bool>,
    ) -> Result<()> {
        loop {
            let stream = tokio::select! {
                _ = stop.wait_for(|stop| *stop) => return Ok(()),
                met = listener.accept() => met?.0,
            };
            let door = self.clone();
            tokio::spawn(async move {
                if let Err(error) = door.meet(stream).await {
                    eprintln!("household: a question at the door failed: {error:#}");
                }
            });
        }
    }

    fn meeting_point(&self) -> Result<UnixListener> {
        let path = self.folder.meeting_point();
        // The start holds the lock of this folder, so the old one is dead.
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        // The keepers have other accounts. Their secret says who they are.
        let mode = if self.orders.account.is_some() {
            0o666
        } else {
            0o600
        };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))?;
        Ok(listener)
    }
}

/// The door as a program of its own, until the start ends or says stop.
pub async fn run(
    orders: DoorOrders,
    ready: impl FnOnce(DoorReady) -> Result<()>,
    stop: watch::Receiver<bool>,
) -> Result<()> {
    if let Some(account) = orders.account {
        account.confirm()?;
    }
    ensure!(
        orders.secrets.len() == usize::from(orders.places),
        "each place needs its own secret"
    );
    let port = orders.ports.door();
    let listeners = web::listen(port).await?;
    let (door, code) = Door::open(orders)?;
    let keepers = door
        .clone()
        .meet_keepers(door.meeting_point()?, stop.clone());
    ready(DoorReady {
        setup_code: code.map(|code| code.shown().to_string()),
    })?;
    tokio::try_join!(web::serve(listeners, port, door.pages(), stop), keepers)?;
    Ok(())
}

/// News as everybody reads it. Somebody who left is only a place.
fn sentence(record: &Record, news: &News) -> String {
    let who = |place: u8| match record.person_at(place) {
        Some(person) => person.name.clone(),
        None => format!("Somebody at place {place}"),
    };
    match *news {
        News::SetupFinished => "The setup is finished. Its code has no power any more.".into(),
        News::Invited { place } => format!("Somebody new was invited to place {place}."),
        News::InvitationWithdrawn { place } => {
            format!("The invitation to place {place} was taken back.")
        }
        News::MovedIn { place } => format!("{} moved in.", who(place)),
        News::StayEnded { place } => format!("The stay of {} will end.", who(place)),
        News::StayGoesOn { place } => format!("The stay of {} goes on after all.", who(place)),
        News::Left { place } => format!("The person at place {place} left."),
    }
}

// -- the setup page -------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupCode {
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupInvite {
    code: String,
    name: String,
    stay: Stay,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupWithdraw {
    code: String,
    place: u8,
}

type DoorState = State<Arc<Door>>;

async fn setup_check(State(door): DoorState, Json(body): Json<SetupCode>) -> Response {
    web::answer(Code::read(&body.code).and_then(|code| door.record().is_setup_code(&code)))
}

async fn setup_invite(State(door): DoorState, Json(body): Json<SetupInvite>) -> Response {
    web::answer(Code::read(&body.code).and_then(|code| {
        let (place, invitation) =
            door.change(|record| record.setup_invite(&code, &body.name, body.stay, now()))?;
        Ok(json!({
            "address": door.orders.ports.address(door.orders.ports.place(place)),
            "code": invitation.shown().to_string(),
        }))
    }))
}

async fn setup_withdraw(State(door): DoorState, Json(body): Json<SetupWithdraw>) -> Response {
    web::answer(
        Code::read(&body.code)
            .and_then(|code| door.change(|record| record.setup_withdraw(&code, body.place, now()))),
    )
}

async fn setup_finish(State(door): DoorState, Json(body): Json<SetupCode>) -> Response {
    web::answer(
        Code::read(&body.code)
            .and_then(|code| door.change(|record| record.setup_finish(&code, now()))),
    )
}
