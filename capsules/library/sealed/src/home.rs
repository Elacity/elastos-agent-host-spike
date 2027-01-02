//! Home's service `library`, asked in JSON.

use elastos_capsule_os::v3::{Answer, Call, Ending, Home, Refused, Service, Why, Work};
use serde_json::Value;

/// The right that Library is made of.
pub const FILES: &str = "elastos://home/library";

fn unreadable() -> Refused {
    Refused::new(Why::Internal, "")
}

/// One operation. Home answers it within half a minute.
pub async fn ask(home: &impl Home, operation: &str, params: Value) -> Answer<Value> {
    let answer = home
        .ask(Service::Library, operation, &params.to_string())
        .await?;
    serde_json::from_str(&answer).map_err(|_| unreadable())
}

/// The same as a task, which may go on for minutes and wait for the person's
/// answer to a question of Home. `moved` and `ended` follow.
pub async fn start(home: &impl Home, operation: &str, params: Value) -> Answer<u64> {
    let work = Work::Service {
        service: Service::Library,
        operation: operation.into(),
    };
    home.start(work, params.to_string().into_bytes()).await
}

/// What a task brought.
pub async fn result(home: &impl Home, task: u64) -> Answer<Value> {
    let bytes = home.task_result(task).await?;
    serde_json::from_slice(&bytes).map_err(|_| unreadable())
}

/// Whether a task has ended, for somebody who cannot wait for the event. The
/// first byte of its result leaves the rest there.
pub async fn ended(home: &impl Home, task: u64) -> Option<Ending> {
    let (from, max) = (0, 1);
    let first = Call::ReadTask { task, from, max };
    match home.call(first, Vec::new()).await {
        Ok((_, part)) if part.is_empty() => None,
        Ok(_) => Some(Ending::Done(0)),
        Err(refused) => Some(Ending::Failed(refused)),
    }
}

/// Gives back the place of a task that nobody waits for any more. A task that
/// has ended is given back by reading its result to the end.
pub async fn let_go(home: &impl Home, task: Option<u64>, ended: Option<Ending>) {
    let Some(task) = task else {
        return;
    };
    let read = match ended {
        Some(Ending::Done(_)) => true,
        Some(_) => false,
        // It may have ended before Library heard of it.
        None => home.cancel_task(task).await.is_err(),
    };
    if read {
        let _ = home.task_result(task).await;
    }
}
