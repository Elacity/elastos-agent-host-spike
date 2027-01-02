//! Plays one good on the engine that runs apps in this version.
//!
//! The app runs as in its own process of Home: compiled by the same call, with
//! the same limits, behind the same port. Only the other end of the port is not
//! a Home but this player, which says what the tape says.

use std::collections::BTreeMap;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

use elastos_common::worker_load::app::{pack, unpack, Context, FromHome, FromWorker, Program};
use elastos_common::worker_load::Outcome;
use elastos_compute::providers::bus2_ui::{present_blocks, wall_ms, Block, GrantBook};
use elastos_compute::providers::{
    compile_app, pack_source, run_v2_app, AppCode, AppPort, WorkerStop,
};
use serde::{Deserialize, Serialize};

use crate::shelf::Good;
use crate::tape::{Answer, App, Ending, Event, Home, Line};
use crate::wire;

/// An app that says nothing for this long hangs. Every wait ends with the
/// app's own next word, so a slow machine only makes the play slower.
const HANGS: Duration = Duration::from_secs(60);

/// What Home does, without what the app says to it: enough to make a tape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Step {
    Start {
        person: Option<String>,
        app: String,
        session: String,
        device: Option<String>,
    },
    Event(Event),
    /// The app shows a screen and Home takes it.
    Screen,
    /// The app calls, and the next step is Home's answer.
    Call,
    /// Home answers the app's last call.
    Answer(Answer),
    /// The app ends by itself.
    End,
}

enum Heard {
    Message(Vec<u8>),
    Ended(std::io::Result<Outcome>),
}

/// A running app and the one end of its port.
struct Stage {
    port: Arc<AppPort>,
    stop: Arc<WorkerStop>,
    heard: mpsc::Receiver<Heard>,
    runs: Option<JoinHandle<()>>,
    /// The interface calls so far, and the number each has on the pipe.
    calls: Vec<u64>,
    /// The screens Home has not answered yet, by the number of the call.
    screens: BTreeMap<u64, Vec<Block>>,
    /// The calls that brought a right or bytes, by their number.
    asked: BTreeMap<u64, App>,
    book: GrantBook,
    said: Option<String>,
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = self.stop.request_stop();
        if let Some(runs) = self.runs.take() {
            let _ = runs.join();
        }
    }
}

fn words(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Stage {
    fn open(good: &Good, start: &Home) -> Result<Self, String> {
        let Home::Start {
            person,
            app,
            session,
            device,
        } = start
        else {
            return Err("a tape begins with who starts the app".into());
        };
        let program = good.program()?;
        let parts = good.parts();
        let source = pack_source(program, parts.iter().copied()).map_err(words)?;
        let program = compile_app(source, true)
            .map_err(words)?
            .ok_or("no compiler of this version takes this app")?;
        let (made, _): (Program, _) = unpack(program.clone()).map_err(words)?;
        for (name, part) in &made.parts {
            if let Err(why) = part {
                return Err(format!(
                    "no compiler of this version takes its part {name}: {why}"
                ));
            }
        }
        let code = AppCode::Compiled(program, made.made);
        let pins = good.manifest.wit_interfaces.keys().cloned().collect();
        let start = FromHome::Start(Context {
            principal: person.clone(),
            capsule: app.clone(),
            session: session.clone(),
            device: device.clone(),
            cid: Some(good.bundle.cid().to_string()),
            pins,
            creators: vec![good.signer_did.clone()],
            ..Context::default()
        });
        let (tell, heard) = mpsc::channel();
        let ended = tell.clone();
        let port = AppPort::new(pack(&start, &[]).map_err(words)?, move |message| {
            let _ = tell.send(Heard::Message(message));
        })
        .map_err(words)?;
        let stop = Arc::new(WorkerStop::as_released());
        let (its_port, its_stop) = (port.clone(), stop.clone());
        let runs = std::thread::Builder::new()
            .name("lasting-app".into())
            .spawn(move || {
                let outcome = run_v2_app(code, &its_stop, &its_port, || Ok(()));
                let _ = ended.send(Heard::Ended(outcome));
            })
            .map_err(words)?;
        Ok(Self {
            port,
            stop,
            heard,
            runs: Some(runs),
            calls: Vec::new(),
            screens: BTreeMap::new(),
            asked: BTreeMap::new(),
            book: GrantBook::default(),
            said: None,
        })
    }

    /// The next thing the app does that an interface knows.
    fn listen(&mut self) -> Result<App, String> {
        loop {
            let heard = self
                .heard
                .recv_timeout(HANGS)
                .map_err(|_| format!("the app said nothing for {} seconds", HANGS.as_secs()))?;
            let message = match heard {
                Heard::Message(message) => message,
                Heard::Ended(outcome) => {
                    let how = match outcome.map_err(words)? {
                        Outcome::Returned | Outcome::Stopped | Outcome::StopDeadline => {
                            Ending::Returned
                        }
                        Outcome::Trapped => Ending::Failed,
                        Outcome::Limited => Ending::OverItsLimit,
                    };
                    let why = self.said.take();
                    return Ok(App::Ended { how, why });
                }
            };
            let (id, ask, bytes) = match unpack(message).map_err(words)? {
                (FromWorker::Ask { id, ask }, bytes) => (id, ask, bytes),
                (FromWorker::EndedSaying { why }, _) => {
                    self.said = Some(why);
                    continue;
                }
                // How this version keeps its own books. No interface knows it.
                (FromWorker::GaveUp { .. } | FromWorker::SelectorRead {}, _) => continue,
                // An app says these only to a Home that lets apps rest. This one never does.
                (
                    FromWorker::Rested { .. }
                    | FromWorker::Works {}
                    | FromWorker::Idle {}
                    | FromWorker::Stirred {},
                    _,
                ) => return Err("the app answers a rest that nobody asked for".into()),
            };
            let call = self.calls.len() as u64 + 1;
            let screen = match &ask {
                elastos_common::worker_load::app::Ask::Present { blocks } => Some(blocks.clone()),
                _ => None,
            };
            let Some(asked) = wire::asked(call, ask, &bytes)? else {
                // "Would this call be let in?" The tape knows the call itself.
                let answer = elastos_common::worker_load::app::Answer::MayInvoke {};
                self.send(&FromHome::Answer { id, answer }, &[])?;
                continue;
            };
            self.calls.push(id);
            match screen {
                Some(blocks) => drop(self.screens.insert(call, blocks)),
                None => drop(self.asked.insert(call, asked.clone())),
            }
            return Ok(asked);
        }
    }

    fn send(&self, message: &FromHome, bytes: &[u8]) -> Result<(), String> {
        let message = pack(message, bytes).map_err(words)?;
        self.port
            .receive(message)
            .map_err(|_| "the app does not wait for this answer any more".into())
    }

    /// Home does this, as the tape says.
    fn home(&mut self, home: &Home) -> Result<(), String> {
        match home {
            Home::Start { .. } => Err("an app starts once".into()),
            Home::Event(event) => {
                match event {
                    Event::FilePicked(_, grant) => {
                        self.book
                            .hold(grant, "localhost://picker/selection", "read");
                    }
                    Event::GrantRevoked(grant) => self.book.revoke(grant),
                    _ => {}
                }
                let (input, bytes) = wire::event(event)?;
                self.send(&FromHome::Event { revision: 0, input }, &bytes)
            }
            Home::Answer { call, with } => {
                let place = call
                    .checked_sub(1)
                    .and_then(|at| self.calls.get(at as usize));
                let id = *place.ok_or_else(|| format!("the app made no call {call}"))?;
                self.keep_book(*call, with)?;
                let (answer, bytes) = wire::answer(with)?;
                self.send(&FromHome::Answer { id, answer }, &bytes)
            }
        }
    }

    /// Home's own rules for what an app shows: this version has to take every
    /// screen that the tape says was shown.
    fn keep_book(&mut self, call: u64, with: &Answer) -> Result<(), String> {
        let screen = self.screens.remove(&call);
        let asked = self.asked.remove(&call);
        match (with, screen, asked) {
            (Answer::Presented, Some(blocks), _) => present_blocks(blocks, &self.book, wall_ms())
                .map(drop)
                .map_err(|why| {
                    format!("this Home does not take the screen of call {call}: {why:?}")
                }),
            (
                Answer::Granted { id, .. },
                _,
                Some(App::Request {
                    resource, actions, ..
                }),
            ) => {
                let action = actions.first().map(String::as_str).unwrap_or_default();
                self.book.hold(id, &resource, action);
                Ok(())
            }
            (
                Answer::Invoked { bytes, .. },
                _,
                Some(App::Invoke {
                    grant, operation, ..
                }),
            ) => {
                if let Some(grant) = grant.filter(|_| operation == "read") {
                    self.book.note_bytes(&grant, &bytes.bytes()?);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Closes the app as Home does. What it still had said is an error.
    fn close(mut self) -> Result<(), String> {
        self.stop.request_stop().map_err(words)?;
        match self.listen()? {
            App::Ended {
                how: Ending::Returned,
                ..
            } => Ok(()),
            App::Ended { how, why } => Err(format!(
                "the app did not end well when it was closed: {how:?}, {}",
                why.unwrap_or_default()
            )),
            more => Err(format!(
                "the app says more than the tape: {}",
                Line::App(more).text()
            )),
        }
    }
}

/// Plays the tape. The error names the first line that is not alike.
pub fn play(good: &Good, tape: &[Line]) -> Result<(), String> {
    let mut lines = tape.iter().enumerate();
    let Some((_, Line::Home(start))) = lines.next() else {
        return Err("a tape begins with who starts the app".into());
    };
    let mut stage = Stage::open(good, start)?;
    let mut ended = false;
    for (number, line) in lines {
        let named = |error: String| format!("line {}: {error}", number + 1);
        match line {
            Line::Home(home) => stage.home(home).map_err(named)?,
            Line::App(_) => {
                let said = Line::App(stage.listen().map_err(named)?);
                if said.text() != line.text() {
                    return Err(named(not_alike(&line.text(), &said.text())));
                }
                ended = matches!(said, Line::App(App::Ended { .. }));
            }
        }
    }
    match ended {
        true => Ok(()),
        false => stage.close(),
    }
}

/// Both lines from a little before the first byte that differs.
fn not_alike(tape: &str, now: &str) -> String {
    let same = tape
        .bytes()
        .zip(now.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let part = |text: &str| {
        let mut from = same.saturating_sub(60).min(text.len());
        while !text.is_char_boundary(from) {
            from -= 1;
        }
        text[from..].chars().take(200).collect::<String>()
    };
    format!(
        "not alike from byte {same} on.\n  on the tape: …{}\n  now:         …{}",
        part(tape),
        part(now)
    )
}

/// Runs the app through a story and writes down what it says.
pub fn record(good: &Good, story: &[Step]) -> Result<Vec<Line>, String> {
    let Some(Step::Start {
        person,
        app,
        session,
        device,
    }) = story.first()
    else {
        return Err("a story begins with who starts the app".into());
    };
    let start = Home::Start {
        person: person.clone(),
        app: app.clone(),
        session: session.clone(),
        device: device.clone(),
    };
    let mut stage = Stage::open(good, &start)?;
    let mut tape = vec![Line::Home(start)];
    for (number, step) in story.iter().enumerate().skip(1) {
        let named = |error: String| format!("step {}: {error}", number + 1);
        let home = match step {
            Step::Start { .. } => return Err(named("an app starts once".into())),
            Step::Event(event) => Home::Event(event.clone()),
            Step::Answer(answer) => Home::Answer {
                call: stage.calls.len() as u64,
                with: answer.clone(),
            },
            Step::Screen | Step::Call | Step::End => {
                let said = stage.listen().map_err(named)?;
                let fits = match (&said, step) {
                    (App::Ended { .. }, step) => matches!(step, Step::End),
                    (App::Present { .. }, step) => !matches!(step, Step::End),
                    (_, step) => matches!(step, Step::Call),
                };
                let line = Line::App(said);
                if !fits {
                    let expected = format!("the story expects {step:?}, and the app says ");
                    return Err(named(expected + &line.text()));
                }
                tape.push(line);
                match step {
                    Step::End => return Ok(tape),
                    Step::Call => continue,
                    _ => Home::Answer {
                        call: stage.calls.len() as u64,
                        with: Answer::Presented,
                    },
                }
            }
        };
        stage.home(&home).map_err(named)?;
        tape.push(Line::Home(home));
    }
    stage.close()?;
    Ok(tape)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_first_byte_that_differs_is_named() {
        let said = super::not_alike("aaaä", "aaab");
        assert!(said.contains("from byte 3 on"), "{said}");
        assert!(
            said.contains("…aaaä\n") && said.ends_with("…aaab"),
            "{said}"
        );
        let shorter = super::not_alike("ab", "abc");
        assert!(shorter.contains("from byte 2 on"), "{shorter}");
    }
}
