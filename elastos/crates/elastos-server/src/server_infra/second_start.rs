//! The one other start of an AI helper that did not start with Home.

use std::time::Duration;

/// The pause before it.
const MODEL_PROVIDER_SECOND_START: Duration = Duration::from_secs(2);

/// One that hung has taken its whole time already, and the person waits for Home.
/// How long a start took says nothing: a busy computer is slow with its checks too.
pub(super) fn did_not_hang(why: &str) -> bool {
    !why.contains("timed out")
}

/// A start can fail once, as on a computer that is very busy, and Home would stay
/// without its AI helper until it stops. So there is one more start, and no third.
/// It is a part of Home's own start: nobody can ask for it, and nothing is started
/// for a Home that is to stop.
pub(super) async fn start_or_once_more<F, Fut>(start: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    if !start().await {
        return;
    }
    tokio::select! {
        biased;
        () = elastos_server::stop_request::asked() => {}
        () = tokio::time::sleep(MODEL_PROVIDER_SECOND_START) => {
            tracing::warn!("Starting model-provider once more");
            start().await;
        }
    }
}
