//! Where the program of a guest runs: in the closed process that every app
//! has (`elastos-component-worker`), one for each guest. Home sends it the
//! signed bytes and then questions, and never compiles or runs them itself.
//! A computer without that process opens no guest.

#[cfg(unix)]
pub(super) use crate::worker_load_home::{
    answering_workers, AnswerKind, Answered, Answers, Workers,
};

#[cfg(not(unix))]
pub(super) use none::{answering_workers, AnswerKind, Answers, Workers};

#[cfg(not(unix))]
mod none {
    use std::path::Path;
    use std::sync::Arc;

    pub(crate) enum AnswerKind {
        Space,
    }

    pub(crate) struct Workers;
    pub(crate) struct Answers;

    pub(crate) fn answering_workers(_: &Path, _: bool) -> Arc<Workers> {
        Arc::new(Workers)
    }

    impl Workers {
        pub(crate) async fn answers(
            self: Arc<Self>,
            _: AnswerKind,
            _: Vec<u8>,
        ) -> anyhow::Result<Answers> {
            anyhow::bail!("this kind of computer has no closed process for it")
        }
    }

    impl Answers {
        pub(crate) async fn ask(&self, _: &[u8]) -> anyhow::Result<Result<Vec<u8>, String>> {
            Ok(Err(String::new()))
        }
    }
}
