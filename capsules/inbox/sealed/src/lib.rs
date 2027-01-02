//! Inbox, one of Home's own apps: what waits for a person's answer.
//!
//! It runs apart from Home and gets no address, no key and no passkey. Home's
//! service `inbox` tells it what is asked and does what the person answers.

#[macro_use]
mod words_en;

mod app;
mod page;
mod requests;

#[cfg(test)]
mod screens;
#[cfg(test)]
mod tests;

wit_bindgen::generate!({
    path: ["../../../elastos/wit/packages/core-0.1", "../../../elastos/wit/packages/ui-0.3"],
    inline: "package elastos:inbox-app; world app { include elastos:core/core@0.1.0; import elastos:ui/screen@0.3.0; import elastos:ui/tasks@0.3.0; import elastos:ui/home@0.3.0; import elastos:ui/desk@0.3.0; }",
    world: "elastos:inbox-app/app",
    generate_all,
    // What owns a handle has no copy.
    additional_derives: [Clone, PartialEq],
    additional_derives_ignore: ["event", "input", "deed", "file", "dropped", "happening"],
});

use std::future::Future;
use std::pin::{pin, Pin};
use std::task::Poll;

use elastos::core::clock;
use elastos::core::handles::{self, Grant};
use elastos::core::types::BusError;
use elastos::ui;
use exports::elastos::core::lifecycle::Event as CoreEvent;
use serde_json::Value;
use ui::home::{Call, Service};
use ui::screen::Happening;
use ui::{desk, screen, tasks};

// Nothing on these screens shows a file, so they borrow no right.
type Element = ui::elements::Element<'static>;
type Row = screen::Row<'static>;
type RowsPart = screen::RowsPart<'static>;

/// Two handles are the same when they are for the same right.
impl PartialEq for Grant {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

/// The window an app starts with.
const WINDOW: u32 = 0;
const RIGHT: &str = "elastos://home/inbox";
const WAIT_MS: u32 = 30_000;
/// The message after an answer is short; this is far more than any.
const TOLD: u32 = 64 * 1024;

#[derive(Default)]
struct Home {
    /// The rights of this window, for as long as it needs them.
    rights: Vec<Grant>,
}

fn unreadable(error: impl std::fmt::Display) -> BusError {
    BusError::Internal(format!(
        say!("inbox.homes_answer_could_not_be_read_error"),
        error = error
    ))
}

fn call(operation: &str, params: &Value) -> Call {
    Call {
        service: Service::Inbox,
        operation: operation.into(),
        params: params.to_string().into_bytes(),
    }
}

impl app::Home for Home {
    async fn allow(&mut self) -> Result<(), BusError> {
        let ask = |action: &str, reason: &str| {
            handles::request(RIGHT.into(), vec![action.into()], reason.into())
        };
        self.rights = vec![ask("read", "show what waits for your answer").await?];
        // Without it the person still reads their Inbox, and Home says why an
        // answer does not go through.
        let write = ask("write", "clear and answer what waits for you").await;
        self.rights.extend(write);
        Ok(())
    }

    async fn show(&mut self, elements: Vec<Element>) -> Result<(), BusError> {
        screen::present(WINDOW, elements).await.map(|_| ())
    }

    async fn rows(&mut self, part: RowsPart) -> Result<(), BusError> {
        screen::put_rows(WINDOW, part).await
    }

    async fn inbox(&mut self, operation: &str, params: Value) -> Result<Value, BusError> {
        let answer = ui::home::ask(call(operation, &params)).await?;
        serde_json::from_slice(&answer).map_err(unreadable)
    }

    async fn ask_person(&mut self, params: Value) -> Result<u64, BusError> {
        tasks::start(tasks::Work::Service(call("answer", &params))).await
    }

    async fn take_back(&mut self, task: u64) {
        // An answer that is there already is told, whatever this says.
        let _ = tasks::cancel(task).await;
    }

    async fn told(&mut self, task: u64) -> Result<Value, BusError> {
        let mut told = Vec::new();
        loop {
            let from = told.len() as u64;
            let part = tasks::read(task, from, TOLD).await?;
            if part.is_empty() {
                return serde_json::from_slice(&told).map_err(unreadable);
            }
            told.extend(part);
            if told.len() > TOLD as usize {
                return Err(unreadable("it is too long"));
            }
        }
    }

    async fn open(&mut self, press: Option<u64>, app: &str, start: &Value) -> Result<(), BusError> {
        let press =
            press.ok_or_else(|| BusError::Denied(say!("inbox.this_needs_a_press").into()))?;
        desk::open_app(press, app.into(), start.to_string().into_bytes()).await
    }

    async fn badge(&mut self, count: u32) -> Result<(), BusError> {
        desk::badge(count).await
    }
}

/// What came first. The others go on waiting and are not lost.
enum First<A, B> {
    Seen,
    Core(A),
    Screen(B),
}

/// The wait after which what moved takes a press again.
type Wait = Option<Pin<Box<dyn Future<Output = ()>>>>;

async fn first<A, B>(
    wait: &mut Wait,
    mut core: Pin<&mut impl Future<Output = A>>,
    mut screen: Pin<&mut impl Future<Output = B>>,
) -> First<A, B> {
    std::future::poll_fn(|context| {
        // Before the press: one that comes after the wait counts.
        let over = wait.as_mut().map(|wait| wait.as_mut().poll(context));
        if over.is_some_and(|over| over.is_ready()) {
            *wait = None;
            return Poll::Ready(First::Seen);
        }
        if let Poll::Ready(event) = core.as_mut().poll(context) {
            return Poll::Ready(First::Core(event));
        }
        screen.as_mut().poll(context).map(First::Screen)
    })
    .await
}

struct Program;

impl exports::elastos::core::lifecycle::Guest for Program {
    async fn run(mut events: wit_bindgen::StreamReader<CoreEvent>) -> Result<(), BusError> {
        let (mut inbox, mut home) = (app::Inbox::default(), Home::default());
        let mut wait: Wait = None;
        inbox.start(&mut home).await?;
        let mut on_screen = pin!(screen::next_events(WAIT_MS));
        loop {
            let core = {
                let mut core = pin!(events.next());
                loop {
                    if inbox.begins_a_wait() {
                        let until = clock::now_ms() + app::HAND_WAIT_MS;
                        wait = Some(Box::pin(clock::sleep_until_ms(until)));
                    }
                    let happened = match first(&mut wait, core.as_mut(), on_screen.as_mut()).await {
                        First::Seen => {
                            inbox.seen_by_now();
                            continue;
                        }
                        First::Core(event) => break event,
                        First::Screen(happened) => happened?,
                    };
                    if happened.is_empty() {
                        inbox.nothing_happened(&mut home).await?;
                    }
                    for event in happened {
                        if event.window == WINDOW && matches!(event.what, Happening::WindowClosed) {
                            return Ok(());
                        }
                        inbox.event(&mut home, event).await?;
                        if std::mem::take(&mut inbox.over) {
                            // Its end comes as an event, like a press on Close.
                            let _ = screen::close_window(WINDOW).await;
                        }
                    }
                    on_screen.set(screen::next_events(WAIT_MS));
                }
            };
            match core {
                None | Some(CoreEvent::StopRequested) => return Ok(()),
                Some(CoreEvent::Message(bytes)) => inbox.message(&mut home, &bytes).await?,
                Some(CoreEvent::GrantRevoked(_)) => inbox.right_ended(&mut home).await?,
                Some(_) => {}
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
export!(Program);
