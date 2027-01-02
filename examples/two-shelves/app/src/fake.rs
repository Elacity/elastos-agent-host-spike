//! A stand-in for Home: one person's files, rights and messages in memory. It
//! keeps the rules that the app leans on, so a test sees when the app forgets one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;

use elastos_capsule_os::{Block, Document, HostError};

use crate::app::{Desk, File, Happening, Right, Sent, Shelves};
use crate::maker::Checked;

/// What the module's program does with its input.
pub type Program = fn(&[u8]) -> Vec<u8>;

pub struct FakeDesk {
    pub files: BTreeMap<String, File>,
    /// What the person refuses in Inbox.
    pub refuses: BTreeSet<Right>,
    pub held: BTreeSet<Right>,
    /// Each question that the person got.
    pub asked: Vec<Right>,
    pub sent: Vec<(String, String)>,
    /// How the next messages leave; they arrive when nothing is said here.
    pub ways: VecDeque<Sent>,
    pub module: Vec<u8>,
    pub program: Program,
    /// The input of each run.
    pub runs: Vec<Vec<u8>>,
    pub shown: Vec<Document>,
    versions: u32,
}

/// Run a future that never waits.
pub fn drive<T>(future: impl Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the app waits for something that this stand-in does not give"),
    }
}

impl FakeDesk {
    pub fn new(module: &[u8], program: Program) -> Self {
        Self {
            files: BTreeMap::new(),
            refuses: BTreeSet::new(),
            held: BTreeSet::new(),
            asked: Vec::new(),
            sent: Vec::new(),
            ways: VecDeque::new(),
            module: module.into(),
            program,
            runs: Vec::new(),
            shown: Vec::new(),
            versions: 0,
        }
    }

    pub fn put(&mut self, file: &str, text: &str) {
        self.versions += 1;
        let version = format!("v{}", self.versions);
        self.files.insert(
            file.into(),
            File {
                bytes: text.into(),
                version,
            },
        );
    }

    pub fn text(&self, file: &str) -> Option<String> {
        self.files
            .get(file)
            .map(|file| String::from_utf8_lossy(&file.bytes).into_owned())
    }

    /// One thing the person does or gets. The screen must be one that Home
    /// takes. Gives the words on it.
    pub fn does(&mut self, app: &mut Shelves, happening: Happening) -> String {
        drive(app.on_happening(happening, self));
        words(&app.screen().expect("a screen that fits"))
    }

    pub fn presses(&mut self, app: &mut Shelves, action: &str) -> String {
        self.offered(app, action);
        self.does(app, Happening::Pressed(action.into()))
    }

    pub fn types(&mut self, app: &mut Shelves, action: &str, text: &str) -> String {
        self.offered(app, action);
        self.does(
            app,
            Happening::Typed {
                action: action.into(),
                text: text.into(),
            },
        )
    }

    pub fn switches(&mut self, app: &mut Shelves, action: &str, on: bool) -> String {
        self.offered(app, action);
        self.does(
            app,
            Happening::Switched {
                action: action.into(),
                on,
            },
        )
    }

    /// Home takes an action only from a screen that has it.
    fn offered(&self, app: &Shelves, action: &str) {
        let there = actions(&app.screen().expect("a screen that fits"));
        assert!(
            there.iter().any(|it| it == action),
            "{action} is not on the screen: {there:?}"
        );
    }

    fn need(&self, right: Right) -> Result<(), HostError> {
        let held = self.held.contains(&right);
        held.then_some(())
            .ok_or_else(|| HostError::Denied(format!("no right to {right:?}")))
    }
}

impl Desk for FakeDesk {
    fn holds(&self, right: Right) -> bool {
        self.held.contains(&right)
    }

    async fn ask(&mut self, right: Right) -> Result<(), HostError> {
        self.asked.push(right);
        if self.refuses.contains(&right) {
            return Err(HostError::Denied("you said no in Inbox".into()));
        }
        self.held.insert(right);
        Ok(())
    }

    async fn show(&mut self, page: &Document) -> Result<(), HostError> {
        self.shown.push(page.clone());
        Ok(())
    }

    async fn read(&mut self, file: &str) -> Result<File, HostError> {
        self.need(Right::Read)?;
        // Home does not tell a missing file from one that it cannot open.
        let file = self.files.get(file).cloned();
        file.ok_or_else(|| HostError::Internal("the file cannot be read".into()))
    }

    async fn write(
        &mut self,
        file: &str,
        text: &str,
        over: Option<&str>,
    ) -> Result<String, HostError> {
        self.need(Right::Write)?;
        if self.files.get(file).map(|file| file.version.as_str()) != over {
            return Err(HostError::Conflict("the file is another one by now".into()));
        }
        self.put(file, text);
        Ok(self.files[file].version.clone())
    }

    async fn send(&mut self, to: &str, text: &str) -> Sent {
        if let Err(why) = self.need(Right::Send) {
            return Sent::Not(why.to_string());
        }
        let way = self.ways.pop_front().unwrap_or(Sent::Arrived);
        if !matches!(way, Sent::Not(_)) {
            self.sent.push((to.into(), text.into()));
        }
        way
    }

    fn module(&mut self, _name: &str) -> Result<Vec<u8>, HostError> {
        Ok(self.module.clone())
    }

    async fn run(
        &mut self,
        _name: &str,
        module: &Checked,
        input: &[u8],
    ) -> Result<Vec<u8>, HostError> {
        if module.bytes() != self.module {
            return Err(HostError::Denied("dependency hash mismatch".into()));
        }
        self.runs.push(input.into());
        Ok((self.program)(input))
    }
}

/// Every word a person reads on a screen.
pub fn words(page: &Document) -> String {
    use elastos_capsule_os::Span::*;
    let mut said: Vec<String> = Vec::new();
    let spans = |list: &[elastos_capsule_os::Span]| {
        list.iter()
            .map(|(Plain(text) | Strong(text) | Emphasis(text) | Code(text))| text.as_str())
            .collect::<String>()
    };
    for block in page.blocks() {
        said.push(match block {
            Block::Heading { spans: text, .. } | Block::Paragraph { spans: text } => spans(text),
            Block::Button(control) | Block::Composer(control) => format!("[{}]", spans(&control.1)),
            Block::Choice { control, state } => format!("[{} {state:?}]", spans(&control.1)),
            Block::Table(table) => {
                let rows = std::iter::once(&table.0).chain(&table.1);
                rows.map(|row| row.join(" | "))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Block::Card(card) => format!("{}: {}", card.0, card.1),
            other => panic!("the app has no such block: {other:?}"),
        });
    }
    said.join("\n")
}

fn actions(page: &Document) -> Vec<String> {
    let control = |block: &Block| match block {
        Block::Button(control) | Block::Composer(control) | Block::Choice { control, .. } => {
            Some(control.0.clone())
        }
        _ => None,
    };
    page.blocks().iter().filter_map(control).collect()
}
