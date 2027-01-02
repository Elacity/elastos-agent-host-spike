//! Search in all places. What lies in the open folder answers at once; Home's
//! list of files adds the rest, by name and by the words of text files. Trash
//! and Spaces are looked through where they are open.

use elastos_capsule_os::v3::{Ending, Home, Refused, Why};
use serde_json::{json, Value};

use crate::app::App;
use crate::home::{ask, let_go, result, start};
use crate::names::{last_part, quoted};
use crate::object::Object;
use crate::work::Work;

const MOST: usize = 50;

/// What Home found for the words of a window.
#[derive(Debug, Default)]
pub struct Found {
    /// The words that this is the answer for.
    pub words: String,
    pub objects: Vec<Object>,
    /// An answer is on its way.
    pub looks: bool,
    /// Some texts were not read yet. They may have the words too.
    pub reads: bool,
    pub failed: bool,
    /// When Home found more matches than it sent: `(sent, total)`.
    pub more: Option<(usize, usize)>,
}

/// A question about the words that stand in the field when it begins. While
/// somebody types, one question follows the other and never two at once.
#[derive(Debug, Default)]
pub struct Find {
    pub words: String,
    pub task: Option<u64>,
    /// The folders are looked at as they are now, not as a moment ago.
    pub fresh: bool,
    pub waits: bool,
}

/// What a question leads to.
pub enum Next {
    For(u64),
    Again,
    Done,
}

/// Search tells only a little of what it found: no revision, and nothing of
/// what a person may do with it. This asks for the rest.
#[derive(Debug)]
pub struct Whole {
    pub ids: Vec<String>,
    pub at: usize,
    pub then: Option<Taken>,
}

/// The item of the menu that a person took, with everything it goes for, as it
/// stood there. What the search finds meanwhile changes nothing of that.
#[derive(Debug)]
pub struct Taken {
    pub item: String,
    pub objects: Vec<Object>,
    pub press: Option<u64>,
}

impl Taken {
    /// Whether it changes and fetches nothing: it only shows something.
    pub fn only_opens(&self) -> bool {
        const OPENS: [&str; 8] = [
            "i-open",
            "i-window",
            "i-properties",
            "i-status",
            "i-rename",
            "i-protect",
            "i-one",
            "i-archive",
        ];
        OPENS.contains(&&*self.item) || self.item.starts_with("w-")
    }
}

impl Whole {
    pub fn of(ids: Vec<String>, then: Option<Taken>) -> Self {
        Self { ids, at: 0, then }
    }
}

impl App {
    /// The words changed, or the files did.
    pub fn look_everywhere(&mut self, number: u32, fresh: bool) {
        let Some(window) = self.windows.get_mut(&number) else {
            return;
        };
        let words = window.view.search.trim();
        if words.is_empty() || window.photos() || self.lacks.contains("find") {
            return;
        }
        window.found.looks = true;
        window.found.failed = false;
        let mut jobs = self.jobs.iter_mut().filter(|job| job.window == number);
        let asks = jobs.find_map(|job| match &mut job.work {
            Work::Find(find) => Some(find),
            _ => None,
        });
        match asks {
            Some(find) => find.fresh |= fresh,
            None => {
                let find = Find {
                    fresh,
                    ..Find::default()
                };
                self.work(number, Work::Find(find));
            }
        }
    }

    pub async fn find_step(
        &mut self,
        home: &impl Home,
        number: u32,
        find: &mut Find,
        ended: Option<Ending>,
    ) -> Result<Next, Refused> {
        let words = self.windows.get(&number).map(|window| {
            let words = window.view.search.trim();
            words.to_string()
        });
        let words = words.filter(|words| !words.is_empty());
        let Some(words) = words else {
            let_go(home, find.task.take(), ended).await;
            return Ok(Next::Done);
        };
        if let Some(task) = find.task.take() {
            // They went on typing. This is the answer to another question.
            if find.words != words {
                if matches!(ended, Some(Ending::Done(_))) {
                    // Reading to the end releases Home's task slot.
                    let _ = home.task_result(task).await;
                }
                find.waits = false;
                return Ok(Next::Again);
            }
            let answer = match ended {
                Some(Ending::Done(_)) => result(home, task).await?,
                Some(Ending::Failed(refused)) => return Err(refused),
                Some(Ending::Cancelled) | None => return Ok(Next::Done),
            };
            let reads = answer.get("unread").and_then(Value::as_u64) > Some(0);
            let total = answer
                .get("total")
                .and_then(Value::as_u64)
                .map(|total| total as usize);
            let objects = answer.get("objects").and_then(Value::as_array);
            let objects = objects.into_iter().flatten().filter_map(Object::hint);
            if let Some(window) = self.windows.get_mut(&number) {
                let objects: Vec<_> = objects.map(|hint| window.found.as_learned(hint)).collect();
                let more = total
                    .filter(|&all| all > objects.len())
                    .map(|all| (objects.len(), all));
                window.found = Found {
                    words,
                    objects,
                    looks: false,
                    reads,
                    failed: false,
                    more,
                };
                window.arrange();
            }
            find.waits = reads;
            return Ok(match reads || find.fresh {
                true => Next::Again,
                false => Next::Done,
            });
        }
        let fresh = std::mem::take(&mut find.fresh);
        let params = json!({"find": words, "max": MOST, "fresh": fresh, "wait": find.waits});
        find.words = words;
        let task = start(home, "list", params).await?;
        find.task = Some(task);
        Ok(Next::For(task))
    }

    /// Home could not look. What the folder itself has stays.
    pub fn find_failed(&mut self, number: u32, refused: &Refused) {
        // A Home that knows only folders does not take the words at all.
        if refused.why == Why::Invalid {
            self.lacks.insert("find");
        }
        if let Some(window) = self.windows.get_mut(&number) {
            window.found.looks = false;
            window.found.reads = false;
            window.found.failed = true;
        }
    }

    /// One object after the other. Says whether all are here.
    pub async fn whole_step(
        &mut self,
        home: &impl Home,
        number: u32,
        whole: &mut Whole,
        late: bool,
    ) -> Result<bool, Refused> {
        if let Some(id) = whole.ids.get(whole.at) {
            let answer = ask(home, "look", json!({ "id": id })).await;
            whole.at += 1;
            let object = match answer {
                Ok(answer) => {
                    let window = self.windows.get(&number);
                    let known = window.and_then(|window| window.folder.known_as(id));
                    Object::looked_at(&answer, known)
                }
                // The list says it as soon as it is read again.
                Err(refused) if refused.why == Why::NotFound && whole.then.is_none() => None,
                Err(refused) if refused.why == Why::NotFound => {
                    let name = quoted(last_part(id));
                    let gone = format!("{name} is no longer there, so nothing was done.");
                    return Err(Refused::not_found(gone));
                }
                Err(refused) => return Err(refused),
            };
            let Some(object) = object else {
                return Ok(false);
            };
            if let Some(taken) = &mut whole.then {
                learn(&mut taken.objects, &object);
            }
            if let Some(window) = self.windows.get_mut(&number) {
                learn(&mut window.found.objects, &object);
                window.arrange();
            }
            return Ok(false);
        }
        let then = whole.then.take();
        // They have turned to something else, so nothing opens in front of it.
        // What was to happen to the files happens.
        if let Some(taken) = then.filter(|taken| !late || !taken.only_opens()) {
            self.act(number, &taken.item, taken.objects, taken.press);
        }
        Ok(true)
    }
}

/// Home told the rest about this one.
fn learn(objects: &mut [Object], object: &Object) {
    if let Some(known) = objects.iter_mut().find(|known| known.id == object.id) {
        *known = object.clone();
    }
}

impl Found {
    /// Home finds the same file again with every answer. What Library learned of
    /// it since stays, unless the file is another one now.
    fn as_learned(&self, hint: Object) -> Object {
        let same = |known: &&Object| {
            let state = |object: &Object| (object.size, object.modified_ms);
            known.id == hint.id && !known.is_hint() && state(known) == state(&hint)
        };
        let known = self.objects.iter().find(same).cloned();
        known.unwrap_or(hint)
    }
}
