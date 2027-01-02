//! The inside of the closed box: a part's program in a memory of its own. Only
//! the worker process is built to use this module (feature `engine`), and Home
//! never runs a part itself. The program starts fresh for every call. For
//! everything beyond its own memory it asks Home, which knows the doors that
//! the owner opened. Whatever it does wrong ends this one call and nothing else.

use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline};

use crate::sandbox::{Answer, Ask, Done, Door, Trouble, Work, MAX_PROGRAM};
use crate::sheet::{self, Ability, Entry, Portrait, Value, MAX_CARRIED};

mod wit {
    wasmtime::component::bindgen!({
        path: "../../wit-abilities",
        world: "elastos:abilities/program",
    });
}
use wit::elastos::abilities::{clock, folder, others, types};

const MEMORY: usize = 64 * 1024 * 1024;
/// Steps of one call. A part that never ends uses them up.
const FUEL: u64 = 2_000_000_000;
/// The longest one call may compute. Waiting for Home does not count.
const TIME: Duration = Duration::from_secs(10);

/// The way to Home for the one call that runs. It gives nothing when Home is
/// gone or did not answer what was asked.
pub type Home = Box<dyn FnMut(Ask) -> Option<Answer>>;

struct State {
    home: Home,
    limits: StoreLimits,
    ends: Instant,
    /// Home will answer this call no more.
    stopped: bool,
}

impl State {
    /// The time that Home takes is not this part's.
    fn ask(&mut self, ask: Ask) -> Option<Answer> {
        if self.stopped {
            return None;
        }
        let began = Instant::now();
        let answer = (self.home)(ask);
        self.ends += began.elapsed();
        if answer.is_none() {
            self.stopped = true;
            self.ends = Instant::now();
        }
        answer
    }
}

impl folder::Host for State {
    fn names(&mut self) -> Vec<String> {
        match self.ask(Ask::Names) {
            Some(Answer::Names(names)) => names,
            _ => vec![],
        }
    }

    fn read(&mut self, name: String) -> Option<Vec<u8>> {
        match self.ask(Ask::Read { name }) {
            Some(Answer::File(file)) => file,
            _ => None,
        }
    }
}

impl clock::Host for State {
    fn now(&mut self) -> u64 {
        match self.ask(Ask::Now) {
            Some(Answer::Now(now)) => now,
            _ => 0,
        }
    }
}

impl types::Host for State {}

impl others::Host for State {
    fn known(&mut self) -> Vec<types::Ability> {
        match self.ask(Ask::Known) {
            Some(Answer::Known(known)) => known.into_iter().map(to_wit::ability).collect(),
            _ => vec![],
        }
    }

    fn find(&mut self, wanted: types::Ability) -> Vec<others::Offer> {
        let wanted = from_wit::ability(wanted);
        let found = match self.ask(Ask::Find { wanted }) {
            Some(Answer::Found(found)) => found,
            _ => vec![],
        };
        let offers = found.into_iter();
        offers
            .map(|(handle, label)| others::Offer { handle, label })
            .collect()
    }

    fn act(
        &mut self,
        handle: String,
        action: String,
        input: Vec<types::Entry>,
    ) -> Result<Vec<types::Entry>, types::Trouble> {
        let input = input.into_iter().map(from_wit::entry).collect();
        let ask = Ask::Act {
            handle,
            action,
            input,
        };
        let answer = match self.ask(ask) {
            Some(Answer::Acted(answer)) => answer,
            _ => Err(Trouble::NoAnswer),
        };
        match answer {
            Ok(entries) => Ok(entries.into_iter().map(to_wit::entry).collect()),
            Err(Trouble::NotAllowed) => Err(types::Trouble::NotAllowed),
            Err(Trouble::Unknown) => Err(types::Trouble::Unknown),
            Err(Trouble::WrongInput) => Err(types::Trouble::WrongInput),
            Err(Trouble::NoAnswer) => Err(types::Trouble::NoAnswer),
        }
    }
}

mod from_wit {
    use super::*;
    use sheet::{Action, Effect, Field, Kind, Source};

    fn field(field: types::Field) -> Field {
        let kind = match field.kind {
            types::Kind::Truth => Kind::Truth,
            types::Kind::Whole => Kind::Whole,
            types::Kind::Decimal => Kind::Decimal,
            types::Kind::Text => Kind::Text,
            types::Kind::Picture => Kind::Picture,
            types::Kind::Data => Kind::Data,
        };
        let types::Field {
            name,
            about,
            optional,
            least,
            most,
            choices,
            ..
        } = field;
        Field {
            name,
            about,
            kind,
            optional,
            least,
            most,
            choices,
        }
    }

    fn action(action: types::Action) -> Action {
        Action {
            name: action.name,
            about: action.about,
            effect: match action.effect {
                types::Effect::Looks => Effect::Looks,
                types::Effect::Changes => Effect::Changes,
            },
            takes: action.takes.into_iter().map(field).collect(),
            gives: action.gives.into_iter().map(field).collect(),
        }
    }

    pub(super) fn ability(ability: types::Ability) -> Ability {
        Ability {
            name: ability.name,
            version: ability.version,
            about: ability.about,
            actions: ability.actions.into_iter().map(action).collect(),
        }
    }

    pub(super) fn portrait(portrait: types::Portrait) -> Portrait {
        Portrait {
            name: portrait.name,
            about: portrait.about,
            source: match portrait.source {
                types::Source::MadeUp => Source::MadeUp,
                types::Source::ThisComputer => Source::ThisComputer,
                types::Source::OtherParts => Source::OtherParts,
            },
            abilities: portrait.abilities.into_iter().map(ability).collect(),
        }
    }

    pub(super) fn entry(entry: types::Entry) -> Entry {
        let value = match entry.value {
            types::Value::Truth(truth) => Value::Truth(truth),
            types::Value::Whole(number) => Value::Whole(number),
            types::Value::Decimal(number) => Value::Decimal(number),
            types::Value::Text(text) => Value::Text(text),
            types::Value::Picture(bytes) => Value::Picture(bytes),
            types::Value::Data(bytes) => Value::Data(bytes),
        };
        Entry {
            name: entry.name,
            value,
        }
    }
}

mod to_wit {
    use super::*;
    use sheet::{Action, Effect, Field, Kind};

    fn field(field: Field) -> types::Field {
        let kind = match field.kind {
            Kind::Truth => types::Kind::Truth,
            Kind::Whole => types::Kind::Whole,
            Kind::Decimal => types::Kind::Decimal,
            Kind::Text => types::Kind::Text,
            Kind::Picture => types::Kind::Picture,
            Kind::Data => types::Kind::Data,
        };
        let Field {
            name,
            about,
            optional,
            least,
            most,
            choices,
            ..
        } = field;
        types::Field {
            name,
            about,
            kind,
            optional,
            least,
            most,
            choices,
        }
    }

    fn action(action: Action) -> types::Action {
        types::Action {
            name: action.name,
            about: action.about,
            effect: match action.effect {
                Effect::Looks => types::Effect::Looks,
                Effect::Changes => types::Effect::Changes,
            },
            takes: action.takes.into_iter().map(field).collect(),
            gives: action.gives.into_iter().map(field).collect(),
        }
    }

    pub(super) fn ability(ability: Ability) -> types::Ability {
        types::Ability {
            name: ability.name,
            version: ability.version,
            about: ability.about,
            actions: ability.actions.into_iter().map(action).collect(),
        }
    }

    pub(super) fn entry(entry: Entry) -> types::Entry {
        let value = match entry.value {
            Value::Truth(truth) => types::Value::Truth(truth),
            Value::Whole(number) => types::Value::Whole(number),
            Value::Decimal(number) => types::Value::Decimal(number),
            Value::Text(text) => types::Value::Text(text),
            Value::Picture(bytes) => types::Value::Picture(bytes),
            Value::Data(bytes) => types::Value::Data(bytes),
        };
        types::Entry {
            name: entry.name,
            value,
        }
    }
}

fn engine() -> Result<Engine, String> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    let make = || {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.consume_fuel(true).epoch_interruption(true);
        config.max_wasm_stack(512 * 1024);
        // The fence of the worker on Linux lets it make no memory file, so the
        // data of a program is copied into its memory instead.
        config.memory_init_cow(false);
        // The same choice as elastos-compute: engines of one process must agree.
        config.macos_use_mach_ports(false);
        Engine::new(&config).map_err(|error| format!("Home cannot run parts here: {error}"))
    };
    ENGINE.get_or_init(make).clone()
}

/// The compiled program of one part.
pub struct Program(Component);

impl Program {
    pub fn new(program: &[u8]) -> Result<Self, String> {
        if program.len() > MAX_PROGRAM {
            return Err(format!("the program is larger than {MAX_PROGRAM} bytes"));
        }
        Component::from_binary(&engine()?, program)
            .map(Self)
            .map_err(|error| format!("this is no program that Home can run: {error}"))
    }

    /// The doors that a program asks for. Any other wish is refused.
    fn doors(&self) -> Result<Vec<Door>, String> {
        let mut doors = Vec::new();
        for (name, _) in self.0.component_type().imports(self.0.engine()) {
            match name {
                "elastos:abilities/types@0.1.0" => {}
                "elastos:abilities/folder@0.1.0" => doors.push(Door::Folder),
                "elastos:abilities/clock@0.1.0" => doors.push(Door::Clock),
                "elastos:abilities/others@0.1.0" => doors.push(Door::Others),
                _ => return Err(format!("the program asks for {name:?}, which no part gets")),
            }
        }
        doors.sort();
        Ok(doors)
    }

    /// Do one thing. An error says what the program did wrong.
    pub fn run(&self, work: Work, home: Home) -> Result<Done, String> {
        match work {
            Work::Describe => {
                let doors = self.doors()?;
                let portrait = self.call(home, |program, store| {
                    program.elastos_abilities_part().call_describe(store)
                })?;
                let portrait = from_wit::portrait(portrait);
                Ok(Done::Described { portrait, doors })
            }
            Work::Act {
                ability,
                action,
                input,
            } => {
                let input: Vec<_> = input.into_iter().map(to_wit::entry).collect();
                let answer = self.call(home, |program, store| {
                    let part = program.elastos_abilities_part();
                    part.call_act(store, &ability, &action, &input)
                })?;
                Ok(Done::Acted(answer.map(|given| {
                    given.into_iter().map(from_wit::entry).collect()
                })))
            }
        }
    }

    fn call<T>(
        &self,
        home: Home,
        call: impl FnOnce(&wit::Program, &mut Store<State>) -> wasmtime::Result<T>,
    ) -> Result<T, String> {
        let engine = self.0.engine();
        let limits = StoreLimitsBuilder::new()
            .memory_size(MEMORY)
            .table_elements(100_000)
            .instances(16)
            .memories(2)
            .tables(16)
            .build();
        let ends = Instant::now() + TIME;
        let mut store = Store::new(
            engine,
            State {
                home,
                limits,
                ends,
                stopped: false,
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_hostcall_fuel(2 * MAX_CARRIED);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|store| {
            Ok(match Instant::now() < store.data().ends {
                true => UpdateDeadline::Continue(1),
                false => UpdateDeadline::Interrupt,
            })
        });
        let say = |error: wasmtime::Error| match error.downcast_ref::<Trap>() {
            Some(Trap::OutOfFuel | Trap::Interrupt) => "it did not come to an end".into(),
            Some(trap) => format!("it stopped by a fault: {trap}"),
            None => format!("it could not run: {}", error.root_cause()),
        };
        store.set_fuel(FUEL).map_err(say)?;
        let mut linker = Linker::new(engine);
        wit::Program::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).map_err(say)?;

        // Looks at the time while this call runs, and only then.
        let (running, over) = mpsc::channel::<()>();
        let watched = engine.clone();
        std::thread::Builder::new()
            .spawn(move || {
                let tick = Duration::from_millis(250);
                while over.recv_timeout(tick) == Err(mpsc::RecvTimeoutError::Timeout) {
                    watched.increment_epoch();
                }
            })
            .map_err(|error| format!("Home cannot watch the time: {error}"))?;
        let program = wit::Program::instantiate(&mut store, &self.0, &linker).map_err(say)?;
        let answer = call(&program, &mut store).map_err(say);
        drop(running);
        answer
    }
}
