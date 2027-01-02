//! The keeper of one place. The person moves in here, types their passphrase
//! only here, and leaves here. With accounts of their own, no other program of
//! the household can read what this one reads.

use crate::account::Account;
use crate::ask::{ask, AboutPlace, Answer, Ask};
use crate::card::{Card, Open, Step};
use crate::code::Code;
use crate::folder::{self, Folder};
use crate::home::Homes;
use crate::record::{Request, Stay, Want};
use crate::start::Ports;
use crate::{need, now, say, space_file, web};
use anyhow::{bail, ensure, Context as _, Result};
use axum::extract::{Path as UrlPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq as _;
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex};
use zeroize::Zeroizing;

/// How long a Home gets to finish what it does when it is told to stop.
const HOME_STOPS_IN: Duration = Duration::from_secs(20);
const WRONG_TRIES: u32 = 5;
const WAIT_AFTER_WRONG: Duration = Duration::from_secs(30);
const MAX_LOG: u64 = 4 * 1024 * 1024;
const NOBODY: &str = "Nobody lives here yet.";

/// What the start tells a keeper, once, over a pipe that nobody else reads.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeeperOrders {
    pub folder: PathBuf,
    pub ports: Ports,
    pub place: u8,
    /// How the door knows this keeper.
    pub secret: String,
    /// The account of this place, when the start had system rights.
    pub account: Option<Account>,
}

/// Counts wrong passphrases, so that nobody can try many of them here.
#[derive(Default)]
struct Tries {
    wrong: u32,
    wait_until: Option<Instant>,
}

impl Tries {
    fn may_try(&mut self, now: Instant) -> Result<()> {
        if let Some(until) = self.wait_until {
            let left = until.saturating_duration_since(now).as_secs_f64().ceil();
            need(
                left <= 0.0,
                format!("Too many wrong passphrases. Try again in {left} seconds."),
            )?;
            *self = Self::default();
        }
        Ok(())
    }

    fn was_wrong(&mut self, now: Instant) {
        self.wrong += 1;
        if self.wrong >= WRONG_TRIES {
            self.wait_until = Some(now + WAIT_AFTER_WRONG);
        }
    }
}

#[derive(Default)]
struct Inside {
    card: Option<Card>,
    /// A paper code that the person has not confirmed yet.
    paper: Option<Code>,
    home: Option<Child>,
    /// The Home ended without being told to.
    home_ended: bool,
    /// Wrong passphrases from any program of this computer.
    tries: Tries,
    /// Wrong passphrases from a browser in which the person was here before.
    /// Nobody else can use these up.
    own_tries: Tries,
    /// The closed file is being written. Nothing else happens until then.
    packing: bool,
    packed: Option<Packed>,
}

/// The finished file that the person can take along.
struct Packed {
    /// The secret part of its address.
    name: String,
    size: u64,
    /// The whole file went out to a browser. Whether that browser kept it,
    /// this place cannot know.
    sent: Arc<AtomicBool>,
}

impl Packed {
    fn address(&self) -> String {
        format!("/api/away/{}", self.name)
    }
}

impl Inside {
    fn card(&self) -> Result<&Card> {
        match &self.card {
            Some(card) => Ok(card),
            None => say(NOBODY),
        }
    }

    fn at_rest(&self) -> Result<()> {
        need(
            !self.packing,
            "This place is packing your space. Wait until the file is ready.",
        )
    }

    /// Opens the card with what the person typed in this browser.
    fn open(&mut self, browser: &HeaderMap, passphrase: &str) -> Result<Open> {
        self.at_rest()?;
        let card = self.card()?.clone();
        let mark = card.browser_mark()?;
        let own = browser
            .get(web::OWN_PAGE)
            .is_some_and(|shown| shown.as_bytes().ct_eq(mark.as_bytes()).into());
        let tries = if own {
            &mut self.own_tries
        } else {
            &mut self.tries
        };
        if let Err(wait) = tries.may_try(Instant::now()) {
            if own || card.step != Step::Living {
                return Err(wait);
            }
            return say(format!("{wait} Or enter the code from your paper under \"I forgot my passphrase\". This browser then does not have to wait."));
        }
        match slow(|| card.open(passphrase)) {
            Ok(open) => {
                *tries = Tries::default();
                Ok(open)
            }
            Err(error) => {
                if error.is::<crate::Said>() {
                    tries.was_wrong(Instant::now());
                }
                Err(error)
            }
        }
    }
}

/// Work that keeps a processor or the disk busy, away from the other tasks.
fn slow<T>(work: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(work)
}

pub struct Keeper {
    homes: Arc<dyn Homes>,
    orders: KeeperOrders,
    folder: Folder,
    here: PathBuf,
    inside: Mutex<Inside>,
}

impl Keeper {
    pub fn new(orders: KeeperOrders, homes: Arc<dyn Homes>) -> Result<Self> {
        let folder = Folder(orders.folder.clone());
        let here = folder.place(orders.place);
        let card = folder::read::<Card>(&here.join("card.json"))?
            .map(Card::check)
            .transpose()?;
        let inside = Inside {
            card,
            ..Inside::default()
        };
        Ok(Self {
            homes,
            orders,
            folder,
            here,
            inside: Mutex::new(inside),
        })
    }

    fn home_folder(&self) -> PathBuf {
        self.here.join("home")
    }

    fn away_file(&self) -> PathBuf {
        self.here.join("away.elastos-space")
    }

    fn save(&self, card: &Card) -> Result<()> {
        folder::write(&self.here.join("card.json"), card)
    }

    async fn ask(&self, question: Ask) -> Result<Answer> {
        ask(&self.folder, &self.orders.secret, question).await
    }

    async fn about(&self) -> Result<AboutPlace> {
        match self.ask(Ask::Place).await? {
            Answer::Place(about) => Ok(about),
            other => bail!("the door answered something else: {other:?}"),
        }
    }

    // -- the page ---------------------------------------------------------

    async fn state(&self) -> Result<Value> {
        let mut inside = self.inside.lock().await;
        self.settle(&mut inside).await?;
        let about = self.about().await?;
        let ports = self.orders.ports;
        let home_port = self.home_port();
        let running = self.home_runs(&mut inside);
        let step = match &inside.card {
            None => json!("empty"),
            Some(card) => serde_json::to_value(card.step)?,
        };
        Ok(json!({
            "place": self.orders.place,
            "door": ports.address(ports.door()),
            "own_accounts": self.orders.account.is_some(),
            "step": step,
            "name": inside.card.as_ref().map(|card| &card.name),
            "guest": about.stay == Some(Stay::Guest),
            "ends_at": about.ends_at,
            "ended": has_ended(&about),
            "first": about.first,
            "others": about.others,
            "home": {
                "address": ports.address(home_port) + self.homes.page(),
                "recovery_kit": self.homes.has_recovery_kit(),
                "new": inside.card.is_some() && self.home_is_new(),
                "running": running,
                "ready": running && web::answers(home_port).await,
                "ended": inside.home_ended,
            },
            "packing": inside.packing,
            "packed": inside.packed.as_ref().map(|packed| json!({
                "address": packed.address(),
                "size": packed.size,
            })),
        }))
    }

    fn pages(self: &Arc<Self>) -> Router {
        Router::new()
            .route(
                "/",
                get(|| async { web::page_file(web::HTML, include_str!("pages/place.html")) }),
            )
            .route(
                "/place.js",
                get(|| async { web::page_file(web::SCRIPT, include_str!("pages/place.js")) }),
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
                get(|State(place): Here| async move { web::answer(place.state().await) }),
            )
            .route(
                "/api/invitation",
                post(|State(place): Here, Json(body): Json<Typed>| async move {
                    web::answer(place.invitation(&body.text).await)
                }),
            )
            .route(
                "/api/move-in",
                post(|State(place): Here, Json(body): Json<MoveIn>| async move {
                    place.proven(web::answer(place.move_in(body).await)).await
                }),
            )
            .route(
                "/api/paper/written",
                post(|State(place): Here, Json(body): Json<Typed>| async move {
                    with_cookie(place.paper_written(&body.text).await)
                }),
            )
            .route(
                "/api/paper/new",
                post(
                    |State(place): Here, browser: HeaderMap, Json(body): Json<Typed>| async move {
                        place
                            .proven(web::answer(place.new_paper(&browser, &body.text).await))
                            .await
                    },
                ),
            )
            .route(
                "/api/forgot",
                post(|State(place): Here, Json(body): Json<Typed>| async move {
                    place
                        .proven(web::answer(place.forgot(&body.text).await))
                        .await
                }),
            )
            .route(
                "/api/home/first",
                post(
                    |State(place): Here, browser: HeaderMap, Json(body): Json<Typed>| async move {
                        place
                            .proven(with_cookie(place.first_key(&browser, &body.text).await))
                            .await
                    },
                ),
            )
            .route(
                "/api/home/start",
                post(|State(place): Here| async move { web::answer(place.start_home().await) }),
            )
            .route(
                "/api/home/stop",
                post(
                    |State(place): Here, browser: HeaderMap, Json(body): Json<Typed>| async move {
                        place
                            .proven(web::answer(place.stop_home(&browser, &body.text).await))
                            .await
                    },
                ),
            )
            .route(
                "/api/decide",
                post(
                    |State(place): Here, browser: HeaderMap, Json(body): Json<Decide>| async move {
                        place
                            .proven(web::answer(place.decide(&browser, body).await))
                            .await
                    },
                ),
            )
            .route(
                "/api/pack",
                post(
                    |State(place): Here, browser: HeaderMap, Json(body): Json<Typed>| async move {
                        place
                            .proven(web::answer(place.pack(&browser, &body.text).await))
                            .await
                    },
                ),
            )
            .route(
                "/api/away/:name",
                get(
                    |State(place): Here, UrlPath(name): UrlPath<String>| async move {
                        place.away(&name).await
                    },
                ),
            )
            .route(
                "/api/leave",
                post(
                    |State(place): Here, browser: HeaderMap, Json(body): Json<Leave>| async move {
                        web::answer(place.leave(&browser, body).await)
                    },
                ),
            )
            .with_state(self.clone())
    }

    /// An answer that only the person of this place gets. The browser keeps the
    /// mark that comes with it and shows it from then on.
    async fn proven(&self, mut answer: Response) -> Response {
        if answer.status().is_success() {
            let inside = self.inside.lock().await;
            let mark = inside.card.as_ref().map(Card::browser_mark);
            if let Some(Ok(mark)) = mark {
                let mark = HeaderValue::from_str(&mark).expect("letters and digits");
                answer.headers_mut().insert(web::OWN_PAGE, mark);
            }
        }
        answer
    }

    // -- moving in --------------------------------------------------------

    async fn invitation(&self, code: &str) -> Result<Value> {
        let code = Code::read(code)?.shown().to_string();
        match self.ask(Ask::Invitation { code }).await? {
            Answer::Invitation { name, stay } => {
                Ok(json!({"name": name, "guest": stay == Stay::Guest}))
            }
            other => bail!("the door answered something else: {other:?}"),
        }
    }

    async fn move_in(&self, body: MoveIn) -> Result<Value> {
        let mut inside = self.inside.lock().await;
        self.settle(&mut inside).await?;
        need(inside.card.is_none(), "Somebody lives here already.")?;
        need(
            self.orders.account.is_some() || body.accepted,
            "Read first what others who use this computer can see, and say that you accept it.",
        )?;
        self.invitation(&body.code).await?;
        let code = Code::read(&body.code)?;
        let (mut card, paper) = slow(|| Card::new(&body.name, &body.passphrase, now()))?;
        // From here on a stop is settled at the next start: the door says
        // whether this person lives here.
        self.save(&card)?;
        inside.card = Some(card.clone());
        let shared = self.orders.account.map(|_| self.folder.program());
        let made = slow(|| {
            erase(&self.home_folder())?;
            self.homes
                .make(&self.home_folder(), shared.as_deref(), &body.passphrase)
        });
        let let_in = match made {
            Ok(()) => {
                let question = Ask::MoveIn {
                    code: code.shown().to_string(),
                    person_id: card.person_id.clone(),
                    name: card.name.clone(),
                    public_key: card.public_key.clone(),
                };
                self.ask(question).await.map(|_| ())
            }
            Err(error) => {
                self.clear(&mut inside)?;
                return Err(error.context("a new Home could not be made"));
            }
        };
        if let Err(error) = let_in {
            // A refusal is certain. Without an answer the next look settles it.
            if error.is::<crate::Said>() {
                self.clear(&mut inside)?;
            }
            return Err(error);
        }
        card.step = Step::Paper;
        self.save(&card)?;
        inside.card = Some(card);
        let shown = paper.shown().to_string();
        inside.paper = Some(paper);
        Ok(json!({"paper": shown}))
    }

    /// The Home of somebody who lives here starts with the household. It starts
    /// closed, so nobody has to be there.
    async fn begin(&self) -> Result<()> {
        let lives_here = {
            let mut inside = self.inside.lock().await;
            self.settle(&mut inside).await?;
            inside
                .card
                .as_ref()
                .is_some_and(|card| card.step == Step::Living)
        };
        if lives_here {
            self.start_home().await?;
        }
        Ok(())
    }

    /// Finishes or takes back what a stop left half done.
    async fn settle(&self, inside: &mut Inside) -> Result<()> {
        let Some(mut card) = inside.card.clone() else {
            return Ok(());
        };
        match card.step {
            Step::Paper | Step::Living => Ok(()),
            Step::Leaving => self.finish_leaving(inside).await,
            Step::MovingIn => {
                if self.about().await?.person_id.as_ref() != Some(&card.person_id) {
                    return self.clear(inside);
                }
                card.step = Step::Paper;
                self.save(&card)?;
                inside.card = Some(card);
                Ok(())
            }
        }
    }

    /// Makes the place empty. Only for a person whom the door never let in, or
    /// who said yes to leaving.
    fn clear(&self, inside: &mut Inside) -> Result<()> {
        slow(|| {
            erase(&self.home_folder())?;
            erase(&self.away_file())?;
            erase(&self.here.join("home.log"))?;
            erase(&self.here.join("card.json"))
        })?;
        *inside = Inside::default();
        Ok(())
    }

    // -- the paper --------------------------------------------------------

    /// The answer is the cookie for the first opening of a new Home. Only the
    /// person who moved in sees the code, so this is their browser.
    async fn paper_written(&self, end: &str) -> Result<Option<String>> {
        let mut inside = self.inside.lock().await;
        inside.at_rest()?;
        let mut card = inside.card()?.clone();
        let Some(paper) = &inside.paper else {
            return say("Make a new code for your paper first.");
        };
        need(
            paper.ends_with(end),
            "These are not the last five letters of the code. Look at your paper again.",
        )?;
        let mut cookie = None;
        if card.step == Step::Paper {
            card.step = Step::Living;
            self.save(&card)?;
            inside.card = Some(card);
            cookie = self
                .homes
                .first_key(&self.home_folder(), self.home_port())?;
            self.run_home(&mut inside).await?;
        }
        inside.paper = None;
        Ok(cookie)
    }

    async fn new_paper(&self, browser: &HeaderMap, passphrase: &str) -> Result<Value> {
        let mut inside = self.inside.lock().await;
        let open = inside.open(browser, passphrase)?;
        let mut card = inside.card()?.clone();
        let paper = card.new_paper(&open)?;
        self.save(&card)?;
        inside.card = Some(card);
        let shown = paper.shown().to_string();
        inside.paper = Some(paper);
        Ok(json!({"paper": shown}))
    }

    /// The code on the paper opens the note with the passphrase in it.
    async fn forgot(&self, code: &str) -> Result<Value> {
        let inside = self.inside.lock().await;
        let open = inside.card()?.open_with_paper(&Code::read(code)?)?;
        Ok(json!({"passphrase": open.passphrase()}))
    }

    // -- the person's Home ------------------------------------------------

    fn home_port(&self) -> u16 {
        self.orders.ports.home(self.orders.place)
    }

    /// Damage in the Home is no reason to keep its person from this page.
    fn home_is_new(&self) -> bool {
        self.homes
            .is_new(&self.home_folder())
            .unwrap_or_else(|error| {
                eprintln!("household: place {}: {error:#}", self.orders.place);
                false
            })
    }

    /// For the browser of the person, when nobody has opened the Home yet.
    async fn first_key(&self, browser: &HeaderMap, passphrase: &str) -> Result<Option<String>> {
        let mut inside = self.inside.lock().await;
        inside.open(browser, passphrase)?;
        need(
            inside.card()?.step == Step::Living,
            "Write your code down first.",
        )?;
        self.homes.first_key(&self.home_folder(), self.home_port())
    }

    fn home_runs(&self, inside: &mut Inside) -> bool {
        let Some(home) = &mut inside.home else {
            return false;
        };
        match home.try_wait() {
            Ok(None) => true,
            ended => {
                eprintln!(
                    "household: the Home of place {} ended: {ended:?}",
                    self.orders.place
                );
                inside.home = None;
                inside.home_ended = true;
                false
            }
        }
    }

    async fn start_home(&self) -> Result<()> {
        let mut inside = self.inside.lock().await;
        inside.at_rest()?;
        need(
            inside.card()?.step == Step::Living,
            "Write your code down first.",
        )?;
        need(
            !has_ended(&self.about().await?),
            "Your stay here has ended. Your space is still here, closed. Take it along.",
        )?;
        self.run_home(&mut inside).await
    }

    async fn run_home(&self, inside: &mut Inside) -> Result<()> {
        if self.home_runs(inside) {
            return Ok(());
        }
        // What the Home writes from now on is not in that file.
        erase(&self.away_file())?;
        inside.packed = None;
        let port = self.home_port();
        let log = self.here.join("home.log");
        let long = std::fs::metadata(&log).is_ok_and(|log| log.len() > MAX_LOG);
        let mut options = std::fs::OpenOptions::new();
        options.create(true).mode(0o600);
        if long {
            options.write(true).truncate(true);
        } else {
            options.append(true);
        }
        let log = options.open(log)?;
        let program = slow(|| self.homes.program(&self.home_folder(), port))?;
        let mut command = Command::from(program.command);
        command
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true);
        inside.home = Some(command.spawn().context("your Home did not start")?);
        drop(program.held);
        inside.home_ended = false;
        Ok(())
    }

    async fn stop_home(&self, browser: &HeaderMap, passphrase: &str) -> Result<()> {
        let mut inside = self.inside.lock().await;
        inside.open(browser, passphrase)?;
        self.end_home(&mut inside).await
    }

    async fn end_home(&self, inside: &mut Inside) -> Result<()> {
        let Some(mut home) = inside.home.take() else {
            return Ok(());
        };
        // `id` is None once the program ended, so no other program is meant.
        if let Some(id) = home.id() {
            let id = nix::unistd::Pid::from_raw(i32::try_from(id)?);
            nix::sys::signal::kill(id, nix::sys::signal::Signal::SIGTERM)?;
            if tokio::time::timeout(HOME_STOPS_IN, home.wait())
                .await
                .is_err()
            {
                eprintln!(
                    "household: the Home of place {} did not stop by itself",
                    self.orders.place
                );
                home.kill().await?;
            }
        }
        inside.home_ended = false;
        Ok(())
    }

    // -- what the first person may ask for --------------------------------

    async fn decide(&self, browser: &HeaderMap, body: Decide) -> Result<Value> {
        let mut inside = self.inside.lock().await;
        need(body.want != Want::Leave, "Use the page for leaving.")?;
        let signed = self
            .signed(&mut inside, browser, &body.passphrase, body.want)
            .await?;
        match self.ask(Ask::Request { signed }).await? {
            Answer::Invited { place, code } => Ok(json!({
                "address": self.orders.ports.address(self.orders.ports.place(place)),
                "code": code,
            })),
            _ => Ok(Value::Null),
        }
    }

    async fn signed(
        &self,
        inside: &mut Inside,
        browser: &HeaderMap,
        passphrase: &str,
        want: Want,
    ) -> Result<crate::card::Signed> {
        let open = inside.open(browser, passphrase)?;
        open.sign(&Request {
            schema: Request::SCHEMA.into(),
            person_id: inside.card()?.person_id.clone(),
            number: self.about().await?.next_request,
            want,
        })
    }

    // -- leaving ----------------------------------------------------------

    /// Stops the Home and writes everything into one closed file.
    async fn pack(&self, browser: &HeaderMap, passphrase: &str) -> Result<Value> {
        let mut inside = self.inside.lock().await;
        let open = inside.open(browser, passphrase)?;
        let card = inside.card()?.clone();
        need(card.step == Step::Living, "Write your code down first.")?;
        self.end_home(&mut inside).await?;
        inside.packing = true;
        inside.packed = None;
        drop(inside);
        let (home, away) = (self.home_folder(), self.away_file());
        let parts = self.homes.program_parts();
        let written = tokio::task::spawn_blocking(move || {
            erase(&away)?;
            space_file::close(&card, &open, &home, &parts, &away)
        })
        .await;
        let mut inside = self.inside.lock().await;
        inside.packing = false;
        let size = written??;
        inside.packed = Some(Packed {
            name: Code::random().shown().to_string(),
            size,
            sent: Arc::default(),
        });
        Ok(json!({"size": size}))
    }

    /// The closed file itself, for the person's browser to save.
    async fn away(&self, name: &str) -> Response {
        let inside = self.inside.lock().await;
        let known = inside.packed.as_ref().filter(|packed| packed.name == name);
        let Some(packed) = known else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let (size, sent) = (packed.size, packed.sent.clone());
        let file = match tokio::fs::File::open(self.away_file()).await {
            Ok(file) => file,
            Err(error) => return web::answer::<()>(Err(error.into())),
        };
        let parts = futures_util::stream::try_unfold(
            (file, 0, sent),
            move |(mut file, mut out, sent)| async move {
                let mut part = vec![0; 64 * 1024];
                let length = file.read(&mut part).await?;
                part.truncate(length);
                out += length as u64;
                // The answer ends at its length, so the last part counts.
                if length > 0 && out == size {
                    sent.store(true, Ordering::SeqCst);
                }
                Ok::<_, std::io::Error>((length > 0).then_some((part, (file, out, sent))))
            },
        );
        let headers = [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, size.to_string()),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"my-space.elastos-space\"".to_owned(),
            ),
        ];
        (headers, axum::body::Body::from_stream(parts)).into_response()
    }

    async fn leave(&self, browser: &HeaderMap, body: Leave) -> Result<()> {
        let mut inside = self.inside.lock().await;
        inside.at_rest()?;
        match &inside.packed {
            None => need(
                body.without_file && body.saved_file.is_none(),
                "Take your space along first, or say that you want to leave without it.",
            )?,
            Some(packed) => {
                need(
                    !body.without_file && body.saved_file == Some(packed.address()),
                    "Save the file first, and say so.",
                )?;
                let kept = std::fs::symlink_metadata(self.away_file());
                need(
                    kept.is_ok_and(|kept| kept.is_file() && kept.len() == packed.size),
                    "The file of your space is not whole here any more. Make the file again.",
                )?;
                need(
                    packed.sent.load(Ordering::SeqCst),
                    "The whole file has not been sent to your browser yet. Save the file first.",
                )?;
            }
        }
        let signed = self
            .signed(&mut inside, browser, &body.passphrase, Want::Leave)
            .await?;
        let mut card = inside.card()?.clone();
        card.step = Step::Leaving;
        card.leaving = Some(signed);
        self.save(&card)?;
        inside.card = Some(card);
        self.finish_leaving(&mut inside).await
    }

    /// Erases first and tells the door after that, so nobody else is invited
    /// to a place that still holds something.
    async fn finish_leaving(&self, inside: &mut Inside) -> Result<()> {
        let card = inside.card()?.clone();
        self.end_home(inside).await?;
        slow(|| {
            erase(&self.home_folder())?;
            erase(&self.away_file())
        })?;
        if self.about().await?.person_id.as_ref() == Some(&card.person_id) {
            let signed = card.leaving.context("the request to leave is missing")?;
            self.ask(Ask::Request { signed }).await?;
        }
        self.clear(inside)
    }
}

/// The answer to a page that may open the new Home from now on.
fn with_cookie(cookie: Result<Option<String>>) -> Response {
    let cookie = cookie.and_then(|cookie| {
        let value = cookie.as_deref().map(HeaderValue::from_str);
        Ok(value.transpose()?)
    });
    match cookie {
        Ok(cookie) => (
            cookie.map(|cookie| [(header::SET_COOKIE, cookie)]),
            Json(()),
        )
            .into_response(),
        Err(error) => web::answer::<()>(Err(error)),
    }
}

fn has_ended(about: &AboutPlace) -> bool {
    about.ends_at.is_some_and(|ends_at| ends_at <= now())
}

/// The keeper as a program of its own, until the start ends or says stop.
pub async fn run(
    orders: KeeperOrders,
    homes: Arc<dyn Homes>,
    ready: impl FnOnce(()) -> Result<()>,
    stop: watch::Receiver<bool>,
) -> Result<()> {
    if let Some(account) = orders.account {
        account.confirm()?;
    }
    let port = orders.ports.place(orders.place);
    let listeners = web::listen(port).await?;
    let place = Arc::new(Keeper::new(orders, homes)?);
    ready(())?;
    if let Err(error) = place.begin().await {
        eprintln!("household: place {}: {error:#}", place.orders.place);
    }
    let served = web::serve(listeners, port, place.pages(), stop).await;
    let mut inside = place.inside.lock().await;
    place.end_home(&mut inside).await?;
    served
}

/// Removes a file or a folder that belongs to this place, also folders that
/// were closed against writing. It does not follow links.
fn erase(path: &Path) -> Result<()> {
    let found = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        found => found?,
    };
    let erased = if found.is_dir() {
        open_folders(path).and_then(|()| std::fs::remove_dir_all(path))
    } else {
        std::fs::remove_file(path)
    };
    erased.with_context(|| format!("cannot remove {}", path.display()))?;
    ensure!(
        std::fs::symlink_metadata(path).is_err(),
        "{} is still there",
        path.display()
    );
    Ok(())
}

fn open_folders(folder: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))?;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            open_folders(&entry.path())?;
        }
    }
    Ok(())
}

// -- what the page sends --------------------------------------------------

type Here = State<Arc<Keeper>>;

/// A text that is wiped from memory after use.
#[derive(Deserialize)]
#[serde(from = "String")]
struct Secret(Zeroizing<String>);

impl From<String> for Secret {
    fn from(text: String) -> Self {
        Self(Zeroizing::new(text))
    }
}

impl std::ops::Deref for Secret {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

/// One passphrase or one code.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Typed {
    text: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveIn {
    code: Secret,
    name: String,
    passphrase: Secret,
    /// The person read what others with the same account can see.
    #[serde(default)]
    accepted: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decide {
    passphrase: Secret,
    want: Want,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Leave {
    passphrase: Secret,
    #[serde(default)]
    without_file: bool,
    /// The address of the file that the person says they saved.
    #[serde(default)]
    saved_file: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_five_wrong_passphrases_nobody_can_try_for_a_while() {
        let mut tries = Tries::default();
        let start = Instant::now();
        for _ in 0..WRONG_TRIES {
            tries.may_try(start).unwrap();
            tries.was_wrong(start);
        }
        let refused = tries.may_try(start).unwrap_err().to_string();
        assert_eq!(
            refused,
            "Too many wrong passphrases. Try again in 30 seconds."
        );
        let almost = start + WAIT_AFTER_WRONG - Duration::from_millis(1);
        assert!(tries.may_try(almost).is_err());
        tries.may_try(start + WAIT_AFTER_WRONG).unwrap();
        tries.was_wrong(start);
        tries.may_try(start).unwrap();
    }

    struct NoHomes;

    impl Homes for NoHomes {
        fn share_program(&self, _: &Path) -> Result<PathBuf> {
            unreachable!()
        }
        fn make(&self, _: &Path, _: Option<&Path>, _: &str) -> Result<()> {
            unreachable!()
        }
        fn is_new(&self, _: &Path) -> Result<bool> {
            unreachable!()
        }
        fn first_key(&self, _: &Path, _: u16) -> Result<Option<String>> {
            unreachable!()
        }
        fn program(&self, _: &Path, _: u16) -> Result<crate::home::Program> {
            unreachable!()
        }
        fn page(&self) -> &'static str {
            unreachable!()
        }
        fn has_recovery_kit(&self) -> bool {
            unreachable!()
        }
        fn program_parts(&self) -> Vec<PathBuf> {
            unreachable!()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_place_is_empty_before_the_door_hears_that_it_is_free() {
        let base = tempfile::tempdir().unwrap();
        let folder = Folder(base.path().join("house"));
        folder.prepare(1, None).unwrap();
        let (mut card, _) = Card::new("Ben", "the passphrase of Ben", 0).unwrap();
        card.step = Step::Leaving;
        let here = folder.place(1);
        folder::write(&here.join("card.json"), &card).unwrap();
        std::fs::create_dir(here.join("home")).unwrap();
        std::fs::write(here.join("home/letter"), "Dear Anna").unwrap();
        let orders = KeeperOrders {
            folder: folder.0.clone(),
            ports: Ports(8100),
            place: 1,
            secret: String::new(),
            account: None,
        };
        let place = Keeper::new(orders, Arc::new(NoHomes)).unwrap();
        // No door runs here, so nobody can have heard anything.
        place.state().await.unwrap_err();
        assert!(!here.join("home").exists());
        assert!(here.join("card.json").exists(), "the door is told later");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_went_out_in_part_keeps_its_person_here() {
        use futures_util::StreamExt as _;
        let base = tempfile::tempdir().unwrap();
        let folder = Folder(base.path().join("house"));
        folder.prepare(1, None).unwrap();
        let orders = KeeperOrders {
            folder: folder.0.clone(),
            ports: Ports(8100),
            place: 1,
            secret: String::new(),
            account: None,
        };
        let place = Keeper::new(orders, Arc::new(NoHomes)).unwrap();
        let file = vec![7; 3 * 64 * 1024];
        std::fs::write(place.away_file(), &file).unwrap();
        let sent = Arc::new(AtomicBool::new(false));
        let packed = Packed {
            name: "ABCDE".into(),
            size: file.len() as u64,
            sent: sent.clone(),
        };
        let address = packed.address();
        place.inside.lock().await.packed = Some(packed);
        let leave = || Leave {
            passphrase: String::new().into(),
            without_file: false,
            saved_file: Some(address.clone()),
        };
        let browser = HeaderMap::new();

        // The browser takes the first part and stops.
        let mut parts = place.away("ABCDE").await.into_body().into_data_stream();
        let first = parts.next().await.unwrap().unwrap();
        assert!(!first.is_empty() && first.len() < file.len());
        drop(parts);
        assert!(!sent.load(Ordering::SeqCst));
        let refused = place.leave(&browser, leave()).await.unwrap_err();
        assert!(
            refused.to_string().contains("has not been sent"),
            "{refused}"
        );

        // A file that ends early on the disk is not whole either.
        std::fs::write(place.away_file(), &file[..file.len() - 1]).unwrap();
        let body = place.away("ABCDE").await.into_body();
        axum::body::to_bytes(body, file.len()).await.unwrap();
        std::fs::write(place.away_file(), &file).unwrap();
        assert!(!sent.load(Ordering::SeqCst));
        let refused = place.leave(&browser, leave()).await.unwrap_err();
        assert!(
            refused.to_string().contains("has not been sent"),
            "{refused}"
        );

        let body = place.away("ABCDE").await.into_body();
        let whole = axum::body::to_bytes(body, file.len()).await.unwrap();
        assert_eq!(whole.len(), file.len());
        assert!(sent.load(Ordering::SeqCst));
    }

    #[test]
    fn erasing_takes_closed_folders_and_leaves_what_a_link_points_to() {
        let base = tempfile::tempdir().unwrap();
        let (home, other) = (base.path().join("home"), base.path().join("other"));
        std::fs::create_dir_all(home.join("closed/inner")).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("letter"), "Dear Ben").unwrap();
        std::fs::write(home.join("closed/inner/file"), "x").unwrap();
        std::os::unix::fs::symlink(&other, home.join("link")).unwrap();
        let closed = std::fs::Permissions::from_mode(0o500);
        std::fs::set_permissions(home.join("closed/inner"), closed.clone()).unwrap();
        std::fs::set_permissions(home.join("closed"), closed).unwrap();
        erase(&home).unwrap();
        erase(&home).unwrap();
        assert!(!home.exists());
        assert_eq!(
            std::fs::read_to_string(other.join("letter")).unwrap(),
            "Dear Ben"
        );
    }
}
