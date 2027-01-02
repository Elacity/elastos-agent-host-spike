//! Parts that say themselves what they can do.
//!
//! A part describes its abilities at run time: names, words, actions, and what
//! each action takes and gives. An app or an AI's helper that knows only the
//! ability finds every part that has it, also one that was added long after the
//! app was built. Home stands between them. It passes on nothing that the owner
//! has not allowed, runs each part in a memory of its own, tells the programs
//! nothing about where a result comes from, tells the owner exactly that, and
//! keeps a record of every use.
//!
//! This crate knows no particular ability, opens no connection and decides no
//! signature: the caller brings the two last ones as [`Trust`] and [`Far`].

mod book;
mod files;
mod owner;
mod png;
#[cfg(feature = "engine")]
pub mod program;
mod record;
pub mod sandbox;
pub mod sheet;
mod tools;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Map, Value as Json};

pub use book::{Book, Comes, Part, Permission, Place, Who, Wish};
pub use owner::{sentence, Origin};
pub use record::{Line, Note, What};
pub use sandbox::{fingerprint, Boxes, Door, Seen, Trouble, MAX_PROGRAM};
use sandbox::{Behind, Folder, Others};
use sheet::{Ability, Effect, Entry, Portrait, Source};
pub use tools::Tools;

/// Programs that may stand in a row: a helper asks an app, the app asks a part.
const MOST_IN_A_ROW: usize = 4;
/// Parts that one other Home may offer to this one.
const MAX_FROM_A_HOME: usize = 64;
const MAX_ADDRESS: usize = 8 * 1024;

/// Whether the publisher of a part is still accepted here, asked before each
/// use: the id of the part and who signed it.
pub type Trust = Box<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

/// Whether the owner has parts on, asked for each question and once more before
/// a result is given. The words of a no are for the owner.
pub type Switch = Box<dyn Fn() -> Result<(), String> + Send + Sync>;

/// The way to another Home. It proves to that Home who is asking, and to this
/// one who answers. `address` is only a hint where to look.
pub trait Far: Send + Sync {
    fn ask(&self, home: &str, address: Option<&str>, question: &Json) -> Result<Json, String>;
}

/// No way to any other Home.
pub struct NoWay;

impl Far for NoWay {
    fn ask(&self, _: &str, _: Option<&str>, _: &Json) -> Result<Json, String> {
        Err("this program has no way to another Home".into())
    }
}

pub struct Abilities {
    folder: PathBuf,
    boxes: Box<dyn Boxes>,
    record: record::Record,
    on: Switch,
    trust: Trust,
    far: Box<dyn Far>,
}

/// The programs that led to a call, the first one first, and how many stood
/// before them on another Home.
#[derive(Clone, Default)]
struct Chain {
    who: Vec<Who>,
    before: usize,
}

impl Chain {
    fn with(&self, who: Who) -> Self {
        let mut chain = self.clone();
        chain.who.push(who);
        chain
    }
}

/// Why a use did not happen: the few words for the program, and the reason for
/// the owner.
type Refused = (Trouble, String);

fn no_record(error: io::Error) -> String {
    format!("Home could not write its record: {error}")
}

fn no_answer(why: impl ToString) -> Refused {
    (Trouble::NoAnswer, why.to_string())
}

/// The other parts as the last program of a chain sees them.
struct Seat {
    home: Arc<Abilities>,
    chain: Chain,
}

impl Others for Seat {
    fn known(&self) -> Vec<Ability> {
        let who = self.chain.who.last().expect("a program asks");
        self.home.known(who).unwrap_or_default()
    }

    fn find(&self, wanted: Ability) -> Vec<(String, String)> {
        let who = self.chain.who.last().expect("a program asks");
        self.home.find(who, wanted).unwrap_or_default()
    }

    fn act(&self, handle: &str, action: &str, input: Vec<Entry>) -> Result<Vec<Entry>, Trouble> {
        self.home.act(&self.chain, handle, action, input)
    }
}

impl Abilities {
    /// `boxes` are the closed processes that the parts run in, never this one.
    pub fn open(
        folder: &Path,
        on: Switch,
        trust: Trust,
        far: Box<dyn Far>,
        boxes: Box<dyn Boxes>,
    ) -> io::Result<Self> {
        files::private_folder(&folder.join("programs"))?;
        Ok(Self {
            folder: folder.into(),
            boxes,
            record: record::Record::new(folder),
            on,
            trust,
            far,
        })
    }

    /// Every question and every change begins here, so nothing happens while
    /// the owner has parts off.
    pub fn book(&self) -> Result<Book, String> {
        (self.on)()?;
        Book::read(&self.folder).map_err(|error| error.to_string())
    }

    /// Changes the list and records it. The new list counts only once its lines
    /// are in the record, so a refused change leaves the list as it was.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Book) -> Result<(T, Vec<(What, Note)>), String>,
    ) -> Result<T, String> {
        let say = |error: io::Error| error.to_string();
        let _turn = files::turn(&self.folder, ".book.lock").map_err(say)?;
        let mut book = self.book()?;
        let before = book.clone();
        let (answer, notes) = change(&mut book)?;
        if book != before {
            book.prepare(&self.folder).map_err(say)?;
            if !notes.is_empty() {
                self.record.write_all(notes).map_err(no_record)?;
            }
            Book::put(&self.folder).map_err(say)?;
        }
        Ok(answer)
    }

    fn note(&self, what: What, note: Note) -> Result<u64, String> {
        self.record.write(what, note).map_err(no_record)
    }

    pub fn latest(&self, most: usize) -> Result<Vec<Line>, String> {
        self.record.latest(most).map_err(|error| error.to_string())
    }

    /// How many lines the record has, and what is wrong with it.
    pub fn check_record(&self) -> Result<(u64, Vec<String>), String> {
        self.record.check().map_err(|error| error.to_string())
    }

    // What the owner does.

    /// Takes in a part whose files and signature the caller has checked. `id`
    /// is the name of those files. Nobody may use it yet but the owner.
    pub fn add(
        &self,
        id: &str,
        program: &[u8],
        signer: &str,
        folder: Option<PathBuf>,
    ) -> Result<Part, String> {
        Who::App(id.into()).to_string().parse::<Who>()?;
        (self.trust)(id, signer)?;
        let Seen { portrait, doors } = sandbox::look_at(&*self.boxes, program)?;
        if folder.is_some() != doors.contains(&Door::Folder) {
            return Err(match folder {
                Some(_) => "this part reads no folder, so it gets none".into(),
                None => format!(
                    "{} reads files. Choose the one folder it may read.",
                    portrait.name
                ),
            });
        }
        let folder = folder
            .map(|at| {
                at.canonicalize()
                    .ok()
                    .filter(|at| at.is_dir())
                    .ok_or("that folder is not there")
            })
            .transpose()?;
        let key = fingerprint(program);
        let programs = self.folder.join("programs");
        files::replace(&programs, &format!("{key}.wasm"), program)
            .map_err(|error| error.to_string())?;
        let place = Place::Here {
            program: key,
            doors,
            signer: signer.into(),
            folder,
        };
        self.change(|book| {
            if let Some(part) = book.part(id) {
                return Err(format!("{} is already here", part.name));
            }
            let part = Part {
                id: id.into(),
                name: portrait.name.clone(),
                added: record::now(),
                portrait,
                place,
            };
            let part = take_in(book, part)?;
            let notes = vec![(What::Added, about(&part))];
            Ok((part, notes))
        })
    }

    /// Takes a part out, with every permission it had and gave.
    pub fn remove(&self, part: &str) -> Result<Part, String> {
        let (part, unused) = self.change(|book| {
            let part = book.named(part)?.clone();
            let gone = Who::App(part.id.clone());
            book.parts.retain(|other| other.id != part.id);
            book.permissions.retain(|it| it.part != part.id && it.who != gone);
            book.wishes.retain(|wish| wish.who != gone);
            let same = |other: &Part, key: &str| matches!(&other.place, Place::Here { program, .. } if program == key);
            let unused = match &part.place {
                Place::Here { program, .. } if !book.parts.iter().any(|other| same(other, program)) => Some(program.clone()),
                _ => None,
            };
            let notes = vec![(What::Removed, about(&part))];
            Ok(((part, unused), notes))
        })?;
        if let Some(key) = unused {
            let _ = std::fs::remove_file(self.folder.join("programs").join(format!("{key}.wasm")));
        }
        Ok(part)
    }

    /// Lets `who` use an ability of a part. Without `actions` it gets those
    /// that only look; one that changes something has to be named.
    pub fn allow(
        &self,
        who: &Who,
        part: &str,
        ability: Option<&str>,
        actions: Option<&[String]>,
        label: Option<&str>,
    ) -> Result<Vec<Permission>, String> {
        if let Some(label) = label {
            sheet::plain_words("the label", label, 60)?;
        }
        let who = who.to_string().parse::<Who>()?;
        self.change(|book| {
            let part = book.named(part)?.clone();
            if let Who::App(id) = &who {
                let app = book.part(id).ok_or("that app is not here")?;
                if app.id == part.id {
                    return Err(format!("{} cannot use itself", part.name));
                }
                if !matches!(&app.place, Place::Here { doors, .. } if doors.contains(&Door::Others))
                {
                    return Err(format!("{} uses no other parts", app.name));
                }
            }
            let chosen: Vec<&Ability> = part
                .portrait
                .abilities
                .iter()
                .filter(|it| ability.is_none_or(|name| it.name == name))
                .collect();
            if chosen.is_empty() || (label.is_some() && chosen.len() > 1) {
                return Err(format!("name one ability of {}", part.name));
            }
            let (mut given, mut notes) = (Vec::new(), Vec::new());
            for ability in chosen {
                let actions: Vec<String> = match actions {
                    Some(named) => named.to_vec(),
                    None => {
                        let looks = ability
                            .actions
                            .iter()
                            .filter(|action| action.effect == Effect::Looks);
                        looks.map(|action| action.name.clone()).collect()
                    }
                };
                if let Some(other) = actions.iter().find(|name| ability.action(name).is_none()) {
                    return Err(format!("{} has no action {other:?}", ability.name));
                }
                if actions.is_empty() {
                    return Err(format!(
                        "every action of {} changes something. Name the ones to allow.",
                        ability.name
                    ));
                }
                let print = ability.fingerprint();
                let old = book
                    .permissions
                    .iter()
                    .position(|it| (&it.who, &it.part, &it.ability) == (&who, &part.id, &print));
                let old = old.map(|at| book.permissions.remove(at));
                let label = match (label, old) {
                    (Some(label), _) => label.to_string(),
                    (None, Some(old)) => old.label,
                    (None, None) => book.free_label(&who, ability),
                };
                let permission = Permission {
                    handle: book.handle(&who, &part.id, &print),
                    who: who.clone(),
                    part: part.id.clone(),
                    ability: print,
                    actions,
                    label,
                    since: record::now(),
                };
                let note = Note {
                    who: vec![who.to_string()],
                    ability: ability.name.clone(),
                    action: permission.actions.join(", "),
                    ..about(&part)
                };
                notes.push((What::Allowed, note));
                book.permissions.push(permission.clone());
                given.push(permission);
            }
            Ok((given, notes))
        })
    }

    /// Ends every permission of `who` for a part, at once: a use that is
    /// running gives its result to nobody.
    pub fn take_back(&self, who: &Who, part: &str) -> Result<usize, String> {
        self.change(|book| {
            let part = book.named(part)?.clone();
            let before = book.permissions.len();
            book.permissions
                .retain(|it| it.who != *who || it.part != part.id);
            let note = Note {
                who: vec![who.to_string()],
                ..about(&part)
            };
            Ok((
                before - book.permissions.len(),
                vec![(What::TakenBack, note)],
            ))
        })
    }

    /// Asks another Home what it lets this one use, and adds all that is new or
    /// nothing. A new `address` is kept for every part of that Home once it has
    /// answered there.
    pub fn connect(
        &self,
        home: &str,
        home_name: &str,
        address: Option<&str>,
    ) -> Result<Vec<Part>, String> {
        let Who::Home(home) = format!("home:{home}").parse()? else {
            return Err("that is no identity of a Home".into());
        };
        let home = home.as_str();
        sheet::plain_words("the name of the Home", home_name, 60)?;
        let plain = |at: &str| at.len() <= MAX_ADDRESS && at.bytes().all(|b| b.is_ascii_graphic());
        if address.is_some_and(|at| at.is_empty() || !plain(at)) {
            return Err("that is no address of a Home".into());
        }
        let book = self.book()?;
        let address = address.or_else(|| book.address_of(home));
        let answer = self.far.ask(home, address, &json!({"op": "describe"}))?;
        let offers = answer["offers"]
            .as_array()
            .ok_or("that Home gave no list")?;
        if offers.len() > MAX_FROM_A_HOME {
            return Err("that Home offers too much at once".into());
        }
        let mut offered = Vec::new();
        for offer in offers {
            let text = |key: &str| offer[key].as_str().unwrap_or_default().to_string();
            let read = |what: &str| format!("that Home described a part wrongly: {what}");
            let ability: Ability = serde_json::from_value(offer["ability"].clone())
                .map_err(|error| read(&error.to_string()))?;
            ability.check().map_err(|why| read(&why))?;
            let comes: Comes = serde_json::from_value(offer["comes"].clone())
                .map_err(|error| read(&error.to_string()))?;
            let (handle, label) = (text("handle"), text("label"));
            sheet::plain_words("its label", &label, 60).map_err(|why| read(&why))?;
            if handle.len() > 64 || !handle.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(read("its handle"));
            }
            let id = format!(
                "far-{}",
                &fingerprint(format!("{home}\n{handle}").as_bytes())[..32]
            );
            let portrait = Portrait {
                name: label.clone(),
                about: ability.about.clone(),
                // Nobody on this Home made it. `comes` says what that Home says.
                source: Source::MadeUp,
                abilities: vec![ability],
            };
            let place = Place::There {
                home: home.into(),
                home_name: home_name.into(),
                handle,
                comes,
                address: address.map(Into::into),
            };
            offered.push(Part {
                id,
                name: format!("{label} at {home_name}"),
                added: record::now(),
                portrait,
                place,
            });
        }
        self.change(|book| {
            for part in &mut book.parts {
                match &mut part.place {
                    Place::There {
                        home: of,
                        address: at,
                        ..
                    } if of == home => {
                        *at = address.map(Into::into);
                    }
                    _ => {}
                }
            }
            let mut new = Vec::new();
            for part in offered {
                if book.part(&part.id).is_none() {
                    new.push(take_in(book, part)?);
                }
            }
            let notes = new.iter().map(|part| (What::Added, about(part)));
            let notes = notes.collect();
            Ok((new, notes))
        })
    }

    /// The owner uses a part. No permission is needed, and it is recorded like
    /// any other use.
    pub fn try_it(
        self: &Arc<Self>,
        part: &str,
        ability: &str,
        action: &str,
        input: &Map<String, Json>,
    ) -> Result<Vec<Entry>, String> {
        let part = self.book()?.named(part)?.clone();
        let ability = part.portrait.abilities.iter().find(|it| it.name == ability);
        let ability = ability.ok_or_else(|| format!("{} has no such ability", part.name))?;
        let takes = &ability
            .action(action)
            .ok_or("there is no such action")?
            .takes;
        let input = sheet::from_json(takes, input)?;
        let here = |book: &Book| book.part(&part.id).is_some();
        self.perform(&Chain::default(), &part, ability, action, input, &here)
            .map_err(|(_, why)| why)
    }

    // What programs do.

    /// Every different ability that `who` may use now.
    pub fn known(&self, who: &Who) -> Result<Vec<Ability>, String> {
        let book = self.book()?;
        let mut known: Vec<Ability> = Vec::new();
        for (_, ability) in allowed(&book, who) {
            if !known.contains(ability) {
                known.push(ability.clone());
            }
        }
        Ok(known)
    }

    /// The handle and the label of each part with exactly this ability that
    /// `who` may use. Home remembers what a program looks for, so that the owner
    /// sees which other parts it could use, also ones that come later.
    pub fn find(&self, who: &Who, wanted: Ability) -> Result<Vec<(String, String)>, String> {
        let print = wanted.fingerprint();
        let book = self.book()?;
        let found: Vec<_> = allowed(&book, who)
            .filter(|(permission, _)| permission.ability == print)
            .map(|(permission, _)| (permission.handle.clone(), permission.label.clone()))
            .collect();
        let wished = book
            .wishes
            .iter()
            .any(|wish| wish.who == *who && wish.ability == wanted);
        if !wished && wanted.check().is_ok() {
            self.change(|book| {
                if book.wishes.len() < book::MAX_WISHES {
                    book.wishes.push(Wish {
                        who: who.clone(),
                        ability: wanted,
                        since: record::now(),
                    });
                }
                Ok(((), vec![]))
            })?;
        }
        Ok(found)
    }

    /// One use by a program that asks for itself.
    pub fn use_it(
        self: &Arc<Self>,
        who: &Who,
        handle: &str,
        action: &str,
        input: Vec<Entry>,
    ) -> Result<Vec<Entry>, Trouble> {
        self.act(&Chain::default().with(who.clone()), handle, action, input)
    }

    fn act(
        self: &Arc<Self>,
        chain: &Chain,
        handle: &str,
        action: &str,
        input: Vec<Entry>,
    ) -> Result<Vec<Entry>, Trouble> {
        let who = chain.who.last().expect("a program asks");
        let refuse = |part: Option<&Part>, why: &str| {
            let (part, part_name) = part
                .map(|part| (part.id.clone(), part.name.clone()))
                .unwrap_or_default();
            // Without a record the answer is the same: no.
            let _ = self.note(
                What::Refused,
                Note {
                    who: chain.who.iter().map(Who::to_string).collect(),
                    part,
                    part_name,
                    action: action
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(40)
                        .collect(),
                    outcome: Some(why.into()),
                    ..Note::default()
                },
            );
        };
        let book = self.book().map_err(|_| Trouble::NoAnswer)?;
        let found = allowed(&book, who).find(|(permission, _)| permission.handle == handle);
        let Some((permission, ability)) = found else {
            refuse(None, "the owner has not allowed it");
            return Err(Trouble::NotAllowed);
        };
        let part = book
            .part(&permission.part)
            .expect("a permission names a part");
        if ability.action(action).is_none() {
            refuse(Some(part), "there is no such action");
            return Err(Trouble::Unknown);
        }
        if !permission.actions.iter().any(|allowed| allowed == action) {
            refuse(Some(part), "the owner has not allowed this action");
            return Err(Trouble::NotAllowed);
        }
        let still = |book: &Book| {
            let same = |it: &Permission| {
                it.handle == handle && it.who == *who && it.actions.iter().any(|it| it == action)
            };
            book.permissions.iter().any(same)
        };
        self.perform(chain, part, ability, action, input, &still)
            .map_err(|(trouble, _)| trouble)
    }

    fn perform(
        self: &Arc<Self>,
        chain: &Chain,
        part: &Part,
        ability: &Ability,
        action: &str,
        input: Vec<Entry>,
        still: &dyn Fn(&Book) -> bool,
    ) -> Result<Vec<Entry>, Refused> {
        let note = Note {
            who: chain.who.iter().map(Who::to_string).collect(),
            part: part.id.clone(),
            part_name: part.name.clone(),
            ability: format!("{}@{}", ability.name, ability.version),
            action: action.into(),
            ..Note::default()
        };
        let ready = ability
            .action(action)
            .ok_or_else(|| (Trouble::Unknown, "there is no such action".to_string()))
            .and_then(|it| sheet::fit(&it.takes, input).map_err(|why| (Trouble::WrongInput, why)))
            .and_then(|input| {
                let own = Who::App(part.id.clone());
                if chain.who.contains(&own) || chain.before + chain.who.len() >= MOST_IN_A_ROW {
                    return Err(no_answer("too many programs asked each other in a row"));
                }
                Ok(input)
            });
        let input = match ready {
            Ok(input) => input,
            Err((trouble, why)) => {
                let outcome = Some(why.clone());
                self.note(What::Refused, Note { outcome, ..note })
                    .map_err(no_answer)?;
                return Err((trouble, why));
            }
        };
        // The line is on the disk before the part starts. Without it there is
        // no use.
        let began = self.note(What::Began, note.clone()).map_err(no_answer)?;
        let clock = Instant::now();
        let answer = match &part.place {
            Place::Here { .. } => self.run_here(chain, part, ability, action, input),
            Place::There { .. } => self.ask_there(chain, part, ability, action, &input),
        };
        let answer = answer.and_then(|given| match self.book() {
            Ok(book) if still(&book) => Ok(given),
            Ok(_) => Err((
                Trouble::NotAllowed,
                "the owner took the permission back while it worked".into(),
            )),
            Err(why) => Err(no_answer(why)),
        });
        let (outcome, bytes) = match &answer {
            Ok(given) => {
                let size = |entry: &Entry| match &entry.value {
                    sheet::Value::Picture(bytes) | sheet::Value::Data(bytes) => bytes.len() as u64,
                    sheet::Value::Text(text) => text.len() as u64,
                    _ => 8,
                };
                ("answered".to_string(), Some(given.iter().map(size).sum()))
            }
            Err((_, why)) => (why.clone(), None),
        };
        self.note(
            What::Ended,
            Note {
                began: Some(began),
                outcome: Some(outcome),
                took_ms: Some(clock.elapsed().as_millis() as u64),
                bytes,
                ..note
            },
        )
        .map_err(no_answer)?;
        answer
    }

    fn run_here(
        self: &Arc<Self>,
        chain: &Chain,
        part: &Part,
        ability: &Ability,
        action: &str,
        input: Vec<Entry>,
    ) -> Result<Vec<Entry>, Refused> {
        let Place::Here {
            program,
            doors,
            signer,
            folder,
        } = &part.place
        else {
            return Err(no_answer("this part is not here"));
        };
        (self.trust)(&part.id, signer).map_err(no_answer)?;
        let path = self.folder.join("programs").join(format!("{program}.wasm"));
        let bytes =
            std::fs::read(path).map_err(|_| no_answer("the program of this part is gone"))?;
        if fingerprint(&bytes) != *program {
            return Err(no_answer(
                "the program of this part was changed on the disk",
            ));
        }
        let folder = folder.as_deref().map(Folder::open).transpose();
        let folder = folder.map_err(|_| no_answer("the folder of this part is not there now"))?;
        let mut behind = Behind {
            folder,
            clock: doors.contains(&Door::Clock),
            others: None,
        };
        if doors.contains(&Door::Others) {
            let chain = chain.with(Who::App(part.id.clone()));
            behind.others = Some(Arc::new(Seat {
                home: self.clone(),
                chain,
            }));
        }
        sandbox::act(&*self.boxes, &bytes, behind, ability, action, input).map_err(no_answer)
    }

    fn ask_there(
        &self,
        chain: &Chain,
        part: &Part,
        ability: &Ability,
        action: &str,
        input: &[Entry],
    ) -> Result<Vec<Entry>, Refused> {
        let Place::There {
            home,
            handle,
            address,
            ..
        } = &part.place
        else {
            return Err(no_answer("this part is not on another Home"));
        };
        let question = json!({
            "op": "act",
            "handle": handle,
            "action": action,
            "input": sheet::to_json(input),
            "in_a_row": chain.before + chain.who.len(),
        });
        let answer = self.far.ask(home, address.as_deref(), &question);
        let answer = answer.map_err(no_answer)?;
        if let Some(gives) = answer["gives"].as_object() {
            let fields = &ability.action(action).expect("it was looked up").gives;
            let given = sheet::from_json(fields, gives).and_then(|given| sheet::fit(fields, given));
            return given
                .map_err(|why| no_answer(format!("its answer is not what it promised: {why}")));
        }
        Err(no_answer(match answer["trouble"].as_str() {
            Some("not-allowed") => "the other Home does not allow it now",
            Some("unknown" | "wrong-input") => "the other Home does not know this action",
            _ => "the other Home gave no answer",
        }))
    }

    /// The answer to a question of another Home. `home` is the identity that
    /// the connection has proved, never what the question says.
    pub fn answer_home(self: &Arc<Self>, home: &str, question: &Json) -> Json {
        let trouble = |trouble: Trouble| json!({"trouble": trouble});
        let Ok(who) = format!("home:{home}").parse::<Who>() else {
            return trouble(Trouble::NotAllowed);
        };
        let book = match self.book() {
            Ok(book) => book,
            Err(_) => return trouble(Trouble::NoAnswer),
        };
        match question["op"].as_str() {
            Some("describe") => {
                let offers = allowed(&book, &who).map(|(permission, ability)| {
                    let part = book
                        .part(&permission.part)
                        .expect("a permission names a part");
                    json!({
                        "handle": permission.handle,
                        "label": permission.label,
                        "ability": ability,
                        "comes": owner::comes(part),
                    })
                });
                json!({"offers": offers.collect::<Vec<_>>()})
            }
            Some("act") => {
                let (Some(handle), Some(action), Some(input)) = (
                    question["handle"].as_str(),
                    question["action"].as_str(),
                    question["input"].as_object(),
                ) else {
                    return trouble(Trouble::WrongInput);
                };
                let found =
                    allowed(&book, &who).find(|(permission, _)| permission.handle == handle);
                let takes = found
                    .and_then(|(_, ability)| ability.action(action))
                    .map(|it| &it.takes);
                // Without a permission `act` says no by itself, and records it.
                let input = match takes.map_or(Ok(vec![]), |takes| sheet::from_json(takes, input)) {
                    Ok(input) => input,
                    Err(_) => return trouble(Trouble::WrongInput),
                };
                let before = question["in_a_row"]
                    .as_u64()
                    .unwrap_or(0)
                    .min(MOST_IN_A_ROW as u64) as usize;
                match self.act(
                    &Chain {
                        who: vec![who],
                        before,
                    },
                    handle,
                    action,
                    input,
                ) {
                    Ok(given) => json!({"gives": sheet::to_json(&given)}),
                    Err(why) => trouble(why),
                }
            }
            _ => trouble(Trouble::Unknown),
        }
    }
}

/// A line about this part.
fn about(part: &Part) -> Note {
    Note {
        part: part.id.clone(),
        part_name: part.name.clone(),
        ..Note::default()
    }
}

/// Puts a new part into the list, under a name that no other one has.
fn take_in(book: &mut Book, mut part: Part) -> Result<Part, String> {
    if book.parts.len() >= book::MAX_PARTS {
        return Err("there is no room for another part".into());
    }
    part.name = book.free_name(&part.name);
    book.parts.push(part.clone());
    Ok(part)
}

/// What `who` may use now, with the description that the owner saw.
fn allowed<'a>(
    book: &'a Book,
    who: &'a Who,
) -> impl Iterator<Item = (&'a Permission, &'a Ability)> {
    let own = book
        .permissions
        .iter()
        .filter(move |permission| permission.who == *who);
    own.filter_map(|permission| {
        let part = book.part(&permission.part)?;
        let mut abilities = part.portrait.abilities.iter();
        abilities
            .find(|it| it.fingerprint() == permission.ability)
            .map(|ability| (permission, ability))
    })
}
