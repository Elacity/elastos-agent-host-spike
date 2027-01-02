//! Marketplace in its worker: brings what happens to [`Market`], carries its
//! questions to Home as tasks, and keeps the rows on the screen up to date.

use std::cell::RefCell;
use std::collections::BTreeMap;

use elastos_capsule_os::v3::{
    Answer, App, Ending, Event, Happening, Home, Refused, Row, Screen, Service, Why, Work,
};
use serde_json::Value;

use crate::market::{Ask, Market, Want};
use crate::view;

const RIGHT: &str = "elastos://home/catalog";
/// Home does eight tasks of an app at once. Two of them are kept for what the
/// person asks for.
const TASKS: usize = 8;
const TASKS_BY_ITSELF: usize = 6;
/// Rows on both sides of the view that are kept up to date as well.
const AROUND: u32 = 200;
/// How long the app asks nothing after Home said that it is too much.
const REST: u64 = 2_000;

/// The rows of one list that Home has got.
#[derive(Default)]
struct Sent {
    version: u64,
    rows: BTreeMap<u32, Row>,
}

/// What Home asked for while the app only answered.
#[derive(Default)]
struct Seen {
    lists: BTreeMap<String, Sent>,
    /// The view of each list, new since the app looked last.
    new: BTreeMap<String, (u64, u32, u32)>,
}

pub struct Program {
    market: Market,
    seen: RefCell<Seen>,
    tasks: BTreeMap<u64, (Want, Option<u64>)>,
    grants: Vec<String>,
    /// Home had no place for another question. Nothing new until then.
    rests_until: u64,
}

impl Default for Program {
    fn default() -> Self {
        let market = Market::new(0);
        let (seen, tasks, grants) = Default::default();
        Self {
            market,
            seen,
            tasks,
            grants,
            rests_until: 0,
        }
    }
}

impl Program {
    #[cfg(test)]
    pub fn with_market(market: Market) -> Self {
        Self {
            market,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn market(&self) -> &Market {
        &self.market
    }

    fn version(&self, list: &str) -> Option<u64> {
        match list {
            "places" => Some(0),
            list => self.market.lists.get(list).map(|list| list.version),
        }
    }

    /// Everything that is due: what came into view, what has waited long
    /// enough, the questions, and the rows that say something else now.
    async fn go_on<H: Home>(&mut self, home: &mut H) -> Answer {
        for (list, (version, first, count)) in std::mem::take(&mut self.seen.get_mut().new) {
            if list != "places" {
                let wanted = Happening::RowsWanted(list, version, first, count);
                self.market.happened(None, wanted);
            }
        }
        self.market.tick(home.now());
        self.carry(home).await?;
        self.freshen(home).await
    }

    async fn carry<H: Home>(&mut self, home: &mut H) -> Answer {
        // Stop waiting for a silent purchase. Only Home knows whether it took
        // effect. If the task already ended, its queued answer still counts.
        let mut expired = Vec::new();
        for (&task, (_, until)) in &mut self.tasks {
            if until.is_some_and(|end| end <= self.market.now) {
                *until = None;
                expired.push(task);
            }
        }
        for task in expired {
            if home.cancel_task(task).await.is_ok() {
                self.ended(home, task, Ending::Cancelled).await;
            }
        }
        let mut later = Vec::new();
        while let Some(ask) = self.market.asks.pop_front() {
            match ask {
                Ask::Right => {
                    let read = "Shows the apps, the models and the items of this Home.";
                    let write = "Installs and removes them when you ask for it.";
                    let given = home.allow(RIGHT, "read", read).await;
                    if given.is_ok() {
                        // Without it everything can still be looked at.
                        self.grants.extend(
                            home.allow(RIGHT, "write", write)
                                .await
                                .map(|grant| grant.id),
                        );
                    }
                    let right = given.is_ok();
                    self.grants.extend(given.map(|grant| grant.id));
                    self.market.now = home.now();
                    self.market.right_answered(right);
                }
                Ask::OpenApp { press, app, start } => {
                    if let Err(refused) = home.open_app(press, &app, &start.to_string()).await {
                        self.market.not_opened(&refused);
                    }
                }
                Ask::Catalog {
                    want,
                    operation,
                    params,
                } => {
                    let until = self.market.purchase_until(&want);
                    if until.is_some_and(|end| end <= home.now()) {
                        let lost = Refused::unavailable(crate::market::NOT_FROM_HOME);
                        self.market.answered(want, Err(lost));
                        continue;
                    }
                    let most = if want.is_pressed() {
                        TASKS
                    } else {
                        TASKS_BY_ITSELF
                    };
                    if self.tasks.len() >= most || home.now() < self.rests_until {
                        later.push(Ask::Catalog {
                            want,
                            operation,
                            params,
                        });
                        continue;
                    }
                    let service = Service::Catalog;
                    let work = Work::Service {
                        service,
                        operation: operation.into(),
                    };
                    match home.start(work, params.to_string().into_bytes()).await {
                        Ok(task) => {
                            self.tasks.insert(task, (want, until));
                        }
                        // Home is busy with this app: the question waits for a
                        // place, unless nothing else is under way.
                        Err(busy) if busy.why == Why::Unavailable && !self.tasks.is_empty() => {
                            self.rests_until = home.now() + REST;
                            later.push(Ask::Catalog {
                                want,
                                operation,
                                params,
                            });
                        }
                        Err(refused) => self.market.answered(want, Err(refused)),
                    }
                }
            }
        }
        self.market.asks.extend(later);
        Ok(())
    }

    /// Sends the rows that Home has and that changed since.
    async fn freshen<H: Home>(&mut self, home: &mut H) -> Answer {
        let mut lists = std::mem::take(&mut self.seen.get_mut().lists);
        lists.retain(|list, sent| self.version(list) == Some(sent.version));
        for (list, sent) in &mut lists {
            let Some((&first, _)) = sent.rows.first_key_value() else {
                continue;
            };
            let last = sent.rows.keys().next_back().map_or(first, |last| *last);
            let now = view::rows(&self.market, list, first, last - first + 1);
            for (index, row) in (first..).zip(now) {
                if sent.rows.get(&index).is_none_or(|old| *old == row) {
                    continue;
                }
                let shown = self.shown_version(list);
                match home
                    .put_rows(0, list, shown, index, vec![row.clone()])
                    .await
                {
                    // It left the screen just now.
                    Err(gone) if gone.why == Why::NotFound => break,
                    answer => answer?,
                }
                sent.rows.insert(index, row);
            }
        }
        self.seen.get_mut().lists = lists;
        Ok(())
    }

    /// The version that the screen names for this list.
    fn shown_version(&self, list: &str) -> u64 {
        match list {
            "places" => view::places_version(&self.market),
            list => self.version(list).unwrap_or_default(),
        }
    }

    async fn ended<H: Home>(&mut self, home: &mut H, task: u64, ending: Ending) {
        let Some((want, _)) = self.tasks.remove(&task) else {
            return;
        };
        let answer = match ending {
            Ending::Done(_) => home.task_result(task).await.and_then(|bytes| {
                let read = serde_json::from_slice::<Value>(&bytes);
                read.map_err(|_| Refused::unavailable(crate::market::NOT_FROM_HOME))
            }),
            Ending::Failed(refused) => Err(refused),
            Ending::Cancelled => Err(Refused::unavailable(crate::market::NOT_FROM_HOME)),
        };
        self.market.answered(want, answer);
    }
}

impl App for Program {
    fn screen(&self, _window: u32, page: &mut Screen) {
        view::screen(&self.market, page);
    }

    fn rows(&self, _window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        let rows = view::rows(&self.market, list, first, count);
        let Some(version) = self.version(list) else {
            return rows;
        };
        let mut seen = self.seen.borrow_mut();
        let sent = seen.lists.entry(list.into()).or_default();
        if sent.version != version {
            *sent = Sent {
                version,
                rows: BTreeMap::new(),
            };
        }
        let near = first.saturating_sub(AROUND)..first.saturating_add(count + AROUND);
        sent.rows.retain(|index, _| near.contains(index));
        // A gap would be read as rows that Home has.
        let joined = sent
            .rows
            .keys()
            .next_back()
            .is_none_or(|last| *last + 1 >= first)
            && sent
                .rows
                .keys()
                .next()
                .is_none_or(|start| first + count >= *start);
        if !joined {
            sent.rows.clear();
        }
        sent.rows.extend((first..).zip(rows.iter().cloned()));
        seen.new.insert(list.into(), (version, first, count));
        rows
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        self.market.now = home.now();
        match event {
            Event::Started(start) => self.market.started(&start),
            Event::GrantEnded(id) => {
                if self.grants.contains(&id) {
                    self.grants.clear();
                    self.market.right_answered(false);
                }
            }
            Event::Did(did) => match did.what {
                Happening::Ended(task, ending) => self.ended(home, task, ending).await,
                what => self.market.happened(did.press, what),
            },
        }
        self.go_on(home).await
    }

    fn wakes_in(&self) -> Option<u64> {
        let seen = self.seen.borrow();
        // The view of a list is not news twice.
        if seen.new.iter().any(|(list, _)| list != "places") {
            return Some(0);
        }
        // A question that waits for a place goes on when a task ends, or when
        // Home's minute has room again.
        let rests = self.rests_until > self.market.now && !self.market.asks.is_empty();
        let running = self.tasks.values().filter_map(|(_, until)| *until);
        let waiting = self.market.asks.iter().filter_map(|ask| match ask {
            Ask::Catalog { want, .. } => self.market.purchase_until(want),
            _ => None,
        });
        let due = self
            .market
            .next_due()
            .into_iter()
            .chain(running)
            .chain(waiting)
            .chain(rests.then_some(self.rests_until));
        due.min().map(|due| due.saturating_sub(self.market.now))
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        self.go_on(home).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::future::Future;

    use elastos_capsule_os::v3::fake::{drive, FakeHome};
    use elastos_capsule_os::v3::{words, Call, Grant, Reply};
    use elastos_capsule_os::{IdentityContext, RuntimeInfo};
    use serde_json::json;

    use super::*;

    /// A Home that can say that it is busy, and counts the rows it gets.
    struct Desk {
        home: FakeHome,
        busy: bool,
        most: RefCell<usize>,
        sent: RefCell<Vec<(String, u32)>>,
    }

    impl Home for Desk {
        fn call(
            &self,
            call: Call,
            bytes: Vec<u8>,
        ) -> impl Future<Output = Answer<(Reply, Vec<u8>)>> {
            let refused = matches!(call, Call::StartTask { .. }) && self.busy;
            if let Call::PutRows { part, .. } = &call {
                self.sent.borrow_mut().push((part.id.clone(), part.first));
            }
            let answer = self.home.call(call, bytes);
            async move {
                match refused {
                    true => Err(Refused::unavailable("too many calls in a minute")),
                    false => answer.await,
                }
            }
        }

        fn allow(&self, name: &str, act: &str, why: &str) -> impl Future<Output = Answer<Grant>> {
            self.home.allow(name, act, why)
        }

        fn invoke(
            &self,
            name: &str,
            operation: &str,
            grant: &str,
            params: Vec<u8>,
        ) -> impl Future<Output = Answer<Vec<u8>>> {
            self.home.invoke(name, operation, grant, params)
        }

        fn run_part(&self, name: &str, input: Vec<u8>) -> impl Future<Output = Answer<Vec<u8>>> {
            self.home.run_part(name, input)
        }

        fn sleep(&self, ms: u64) -> impl Future<Output = ()> {
            self.home.sleep(ms)
        }

        fn now(&self) -> u64 {
            self.home.now()
        }

        fn random(&self, bytes: u32) -> Vec<u8> {
            self.home.random(bytes)
        }

        fn identity(&self) -> IdentityContext {
            self.home.identity()
        }

        fn info(&self) -> RuntimeInfo {
            self.home.info()
        }
    }

    /// The app and its Home, moved on by hand.
    struct Window {
        desk: Desk,
        program: Program,
        answered: usize,
        drawn: BTreeSet<(String, u64)>,
        installed: Value,
    }

    fn app(name: &str) -> Value {
        json!({"id": name, "name": name, "kind": "app", "installed": true,
            "opens": {"app": name, "start": {}}, "maker": {"home": true}})
    }

    impl Window {
        fn new() -> Self {
            let apps: Vec<_> = (0..300)
                .map(|number| app(&format!("app {number:03}")))
                .collect();
            let desk = Desk {
                home: FakeHome::new(),
                busy: false,
                most: RefCell::default(),
                sent: RefCell::default(),
            };
            let installed = json!({"apps": apps, "protected_items": false, "owner": true});
            let (answered, drawn) = Default::default();
            Self {
                desk,
                program: Program::default(),
                answered,
                drawn,
                installed,
            }
        }

        fn does(&mut self, event: Event) {
            drive(self.program.on_event(event, &mut self.desk)).unwrap();
        }

        fn press(&mut self, what: Happening) {
            self.does(Event::Did(words::Event {
                window: 0,
                press: Some(9),
                what,
            }));
            self.settle();
        }

        fn answer(&self, operation: &str) -> Value {
            match operation {
                "installed" => self.installed.clone(),
                "offers" => json!({"items": []}),
                "models" => json!({"state": "unconfigured", "models": []}),
                "access" => json!({"needs": [], "can_allow": true}),
                other => panic!("nobody said what {other} answers"),
            }
        }

        /// Draws, brings rows and answers tasks until nothing is left to do.
        fn settle(&mut self) {
            loop {
                let mut page = Screen::default();
                self.program.screen(0, &mut page);
                let mut idle = true;
                for element in page.elements() {
                    let words::Body::Rows(rows) = &element.body else {
                        continue;
                    };
                    let new = self.drawn.insert((element.id.clone(), rows.version));
                    if new && rows.total > 0 {
                        let brought = self.program.rows(0, &element.id, 0, 50);
                        assert_eq!(brought.len(), rows.total.min(50) as usize);
                        idle = false;
                    }
                }
                let asked = self.desk.home.asked();
                let open = asked.len() - self.answered;
                let most = *self.desk.most.borrow();
                self.desk.most.replace(most.max(open));
                if open > 0 {
                    self.answered += 1;
                    let answer = self.answer(&asked[self.answered - 1].1).to_string();
                    let task = self.answered as u64;
                    let ended = self.desk.home.finish_task(task, answer.as_bytes());
                    self.does(ended);
                    idle = false;
                }
                if self.program.wakes_in() == Some(0) {
                    drive(self.program.beat(&mut self.desk)).unwrap();
                    idle = false;
                }
                if idle {
                    return;
                }
            }
        }
    }

    #[test]
    fn the_app_asks_for_its_right_and_shows_what_home_answers() {
        let mut window = Window::new();
        window.does(Event::Started(b"{}".to_vec()));
        window.settle();
        let asked: Vec<_> = window.desk.home.asked();
        let names: Vec<_> = asked
            .iter()
            .map(|(_, operation, _)| operation.as_str())
            .collect();
        assert_eq!(names, ["installed", "offers", "models", "access"]);
        assert!(asked
            .iter()
            .all(|(service, ..)| *service == Service::Catalog));
        assert_eq!(window.program.grants.len(), 2);
        assert_eq!(
            window.program.market().apps.here.as_ref().unwrap().len(),
            300
        );
        assert!(*window.desk.most.borrow() <= TASKS_BY_ITSELF);
        // It looks for new apps of others now and then, and rests in between.
        assert_eq!(window.program.wakes_in(), Some(20_000));
    }

    #[test]
    fn a_row_that_changed_goes_to_home_and_the_others_stay() {
        let mut window = Window::new();
        window.does(Event::Started(b"{}".to_vec()));
        window.settle();
        window.press(Happening::Pressed("all-installed".into()));
        window.desk.sent.borrow_mut().clear();
        window.installed["apps"][7]["trust"] = json!("revoked");
        window.press(Happening::Pressed("refresh".into()));
        assert_eq!(*window.desk.sent.borrow(), [("installed".to_string(), 7)]);
        // A row far from the view is not sent.
        window.desk.sent.borrow_mut().clear();
        window.installed["apps"][299]["trust"] = json!("revoked");
        window.press(Happening::Pressed("refresh".into()));
        assert!(window.desk.sent.borrow().is_empty());
    }

    #[test]
    fn a_busy_home_is_asked_again_and_loses_nothing() {
        let mut window = Window::new();
        window.does(Event::Started(b"{}".to_vec()));
        window.settle();
        let before = window.desk.home.asked().len();
        // One question is under way when Home says that it is too much.
        window.does(Event::of(Happening::ServiceChanged("catalog".into())));
        window.desk.busy = true;
        window.does(Event::of(Happening::Pressed("refresh".into())));
        let waiting = window.program.market.asks.len();
        assert!(waiting > 0);
        assert_eq!(window.program.wakes_in(), Some(REST));
        window.desk.busy = false;
        window.desk.home.set_clock(REST);
        drive(window.program.beat(&mut window.desk)).unwrap();
        window.settle();
        assert!(window.program.market.asks.is_empty());
        assert!(window.desk.home.asked().len() >= before + 2 + waiting);
    }

    #[test]
    fn a_refused_or_ended_right_shows_the_way_back() {
        let mut window = Window::new();
        window.desk.home.deny();
        window.does(Event::Started(b"{}".to_vec()));
        window.settle();
        assert!(window.desk.home.asked().is_empty());
        assert_eq!(window.program.wakes_in(), None);
        let mut window = Window::new();
        window.does(Event::Started(b"{}".to_vec()));
        window.settle();
        window.does(Event::GrantEnded("somebody-elses".into()));
        assert_eq!(window.program.market().right, crate::market::Right::Yes);
        let own = window.program.grants[0].clone();
        window.does(Event::GrantEnded(own));
        assert_eq!(window.program.market().right, crate::market::Right::No);
    }

    #[test]
    fn a_press_opens_an_app_with_its_own_number() {
        let mut window = Window::new();
        window.does(Event::Started(b"{}".to_vec()));
        window.settle();
        let row = ("installed".into(), "app 003".into(), "open".into());
        window.press(Happening::RowPressed(row.0, row.1, row.2));
        assert_eq!(
            window.desk.home.opened(),
            [("app 003".to_string(), "{}".to_string())]
        );
    }
}
